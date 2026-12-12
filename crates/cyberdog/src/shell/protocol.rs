//! `cdpage:` serves the cleaned document to Servo. The real page URL stays in
//! the `<base>` tag so images and style sheets still resolve.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use cyberdog_core::{Browser, Page};
use http::header::CONTENT_TYPE;
use http::HeaderValue;
use scraper::{Html, Selector};
use servo::protocol_handler::{
    DoneChannel, FetchContext, HttpStatus, ProtocolHandler, Request, ResourceFetchTiming, Response,
    ResponseBody,
};

/// Apply the same policy to Servo's images, CSS, fonts, and redirect targets as
/// to the top-level page. Dropping an unhandled load permits the normal fetch.
pub(crate) fn enforce_resource_policy(browser: &Browser, load: servo::WebResourceLoad) {
    let url = load.request().url.as_url();
    if browser.is_url_blocked(url) {
        let response = servo::WebResourceResponse::new(url.clone());
        load.intercept(response).cancel();
    }
}

/// Recheck automatic JavaScript permission before main-document requests,
/// including HTTP redirects. Subframes must not change the tab's mode.
pub(crate) fn script_free_destination(
    browser: &Browser,
    tab_id: u64,
    load: &servo::WebResourceLoad,
) -> Option<(String, bool)> {
    let request = load.request();
    let url = request.url.as_url();
    (request.is_for_main_frame
        && matches!(url.scheme(), "http" | "https")
        && !browser.javascript_allowed_in_tab(tab_id, url)
        && !browser.is_url_blocked(url))
    .then(|| {
        (
            url.to_string(),
            matches!(request.method, http::Method::GET | http::Method::HEAD),
        )
    })
}

/// Finish the pending native navigation with an inert document. CancelLoad in
/// this Servo revision can leave a top-level pipeline pending indefinitely.
/// The host switches to the cleaned destination after this document completes.
pub(crate) fn finish_script_free_transition(load: servo::WebResourceLoad) {
    let mut response = servo::WebResourceResponse::new(load.request().url.as_url().clone());
    response.headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response.headers.insert(
        http::header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("script-src 'none'; object-src 'none'"),
    );
    let mut response = load.intercept(response);
    response.send_body_data(
        b"<!doctype html><title>CyberDog</title><p>JavaScript permission ended at this domain.</p>"
            .to_vec(),
    );
    response.finish();
}

pub(crate) fn register(
    pages: Arc<Mutex<HashMap<String, Vec<u8>>>>,
) -> servo::protocol_handler::ProtocolRegistry {
    let mut registry = servo::protocol_handler::ProtocolRegistry::default();
    registry
        .register("cdpage", PageProtocol { pages })
        .expect("cdpage is a free scheme");
    registry
}

pub(crate) fn remember(pages: &Mutex<HashMap<String, Vec<u8>>>, url: &str, body: Vec<u8>) {
    let mut map = pages.lock().expect("page map");
    if let Ok(mut parsed) = url::Url::parse(url) {
        parsed.set_fragment(None);
        map.insert(parsed.to_string(), body);
    } else {
        map.insert(url.to_string(), body);
    }
}

pub(crate) fn present_document(page: &Page, presentation_url: &str) -> Vec<u8> {
    // Parse first rather than searching arbitrary source for `<head>`. A comment,
    // script, or malformed document must not put the policy after page content.
    let annotated = cyberdog_core::interaction_js::annotate_interaction_controls(page);
    let mut document = Html::parse_document(&annotated);
    let page_url = url::Url::parse(&page.url).ok();
    let base_selector = Selector::parse("base").expect("static selector");
    let document_base = document
        .select(&base_selector)
        .filter_map(|element| element.value().attr("href"))
        .find_map(|href| page_url.as_ref()?.join(href).ok())
        .or_else(|| page_url.clone());
    let base_nodes: Vec<_> = document
        .select(&base_selector)
        .map(|node| node.id())
        .collect();
    for id in base_nodes {
        if let Some(mut node) = document.tree.get_mut(id) {
            node.detach();
        }
    }
    // The real base is needed for CSS and images. Fragment links, however, must
    // target the document Servo is actually painting rather than refetching it.
    let links = Selector::parse("a[href], area[href]").expect("static selector");
    let changes: Vec<_> = document
        .select(&links)
        .filter_map(|element| {
            let href = element.value().attr("href")?;
            let target = document_base.as_ref()?.join(href).ok()?;
            let mut without_fragment = target.clone();
            without_fragment.set_fragment(None);
            let mut current = page_url.clone()?;
            current.set_fragment(None);
            if without_fragment != current || target.fragment().is_none() {
                return None;
            }
            let mut presentation = url::Url::parse(presentation_url).ok()?;
            presentation.set_fragment(target.fragment());
            Some((element.id(), presentation.to_string()))
        })
        .collect();
    for (id, href) in changes {
        if let Some(mut node) = document.tree.get_mut(id) {
            if let scraper::node::Node::Element(element) = node.value() {
                if let Some((_, value)) = element
                    .attrs
                    .iter_mut()
                    .find(|(name, _)| &*name.local == "href")
                {
                    *value = href.into();
                }
            }
        }
    }
    let base = escape_attr(
        document_base
            .as_ref()
            .map_or(page.url.as_str(), |url| url.as_str()),
    );
    let tags = format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'; object-src 'none'; frame-src 'none'; worker-src 'none'; connect-src 'none'\"><base href=\"{base}\">"
    );
    let trusted = Html::parse_document(&format!("<!doctype html><head>{tags}</head>"));
    let metadata = Selector::parse("head > meta, head > base").expect("static selector");
    let nodes: Vec<_> = trusted
        .select(&metadata)
        .map(|node| node.value().clone())
        .collect();
    let head_id = document
        .select(&Selector::parse("head").expect("static selector"))
        .next()
        .expect("HTML parser creates a head")
        .id();
    if let Some(mut head) = document.tree.get_mut(head_id) {
        for node in nodes.into_iter().rev() {
            head.prepend(scraper::node::Node::Element(node));
        }
    }
    document.html().into_bytes()
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "")
        .replace('>', "")
}

struct PageProtocol {
    pages: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

impl ProtocolHandler for PageProtocol {
    fn load(
        &self,
        request: &mut Request,
        _done_chan: &mut DoneChannel,
        _context: &FetchContext,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + '_>> {
        let url = request.current_url();
        let timing = request.timing_type();
        let mut key = url.as_url().clone();
        key.set_fragment(None);
        let key_full = key.to_string();
        let bytes = {
            let map = self.pages.lock().expect("page map");
            map.get(&key_full).cloned().unwrap_or_else(|| {
                b"<!DOCTYPE html><title>CyberDog</title><p>No page.</p>".to_vec()
            })
        };
        let mut response = Response::new(url, ResourceFetchTiming::new(timing));
        *response.body.lock() = ResponseBody::Done(bytes);
        if let Ok(content_type) = HeaderValue::from_str("text/html; charset=utf-8") {
            response.headers.insert(CONTENT_TYPE, content_type);
        }
        response.status = HttpStatus::default();
        Box::pin(std::future::ready(response))
    }

    fn is_fetchable(&self) -> bool {
        true
    }

    fn is_secure(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(html: &str) -> Page {
        Page::new(
            "https://example.com/article",
            "https://example.com/article",
            "Test",
            html,
            html,
            200,
            "text/html",
            false,
            Vec::new(),
            false,
            Vec::new(),
            Vec::new(),
        )
    }

    #[test]
    fn policy_is_in_real_head_even_when_source_contains_fake_head() {
        let page = page("<!-- <head> --><HTML><HEAD data-value='>'><title>Title</title></HEAD><body><p>Hello</p></body></HTML>");
        let html = String::from_utf8(present_document(&page, "cdpage://view/7")).unwrap();
        let document = Html::parse_document(&html);
        let selector =
            Selector::parse("head > meta[http-equiv='Content-Security-Policy']").unwrap();
        let policy = document.select(&selector).next().unwrap();
        assert!(policy
            .value()
            .attr("content")
            .unwrap()
            .contains("script-src 'none'"));
        let head = document
            .select(&Selector::parse("head").unwrap())
            .next()
            .unwrap();
        assert_eq!(
            head.children()
                .filter_map(scraper::ElementRef::wrap)
                .next()
                .unwrap()
                .value()
                .name(),
            "meta"
        );
    }

    #[test]
    fn document_base_and_fragments_resolve_to_the_correct_destinations() {
        let page = page("<base href='/assets/'><h1 id='bottom'>Bottom</h1><a href='/article#bottom'>Jump</a><a href='other.html'>Other</a><img src='picture.png'>");
        let html = String::from_utf8(present_document(&page, "cdpage://view/7")).unwrap();
        let document = Html::parse_document(&html);
        let selector = Selector::parse("base").unwrap();
        let bases: Vec<_> = document.select(&selector).collect();
        assert_eq!(bases.len(), 1);
        assert_eq!(
            bases[0].value().attr("href"),
            Some("https://example.com/assets/")
        );
        let selector = Selector::parse("a").unwrap();
        let links: Vec<_> = document.select(&selector).collect();
        assert_eq!(
            links[0].value().attr("href"),
            Some("cdpage://view/7#bottom")
        );
        assert_eq!(links[1].value().attr("href"), Some("other.html"));
    }

    #[test]
    fn fragment_only_links_stay_in_the_painted_document() {
        let html = String::from_utf8(present_document(
            &page("<a href='#bottom'>Jump</a>"),
            "cdpage://view/8",
        ))
        .unwrap();
        assert!(html.contains("href=\"cdpage://view/8#bottom\""));
    }

    #[test]
    fn protocol_keys_keep_hosts_isolated_and_ignore_fragments() {
        let pages = Mutex::new(HashMap::new());
        remember(&pages, "cdpage://view/7#bottom", b"first".to_vec());
        remember(&pages, "cdpage://other/7", b"second".to_vec());
        let pages = pages.lock().unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages["cdpage://view/7"], b"first");
        assert_eq!(pages["cdpage://other/7"], b"second");
        assert!(!pages.contains_key("/7"));
    }

    #[test]
    fn presented_real_href_with_stripped_handler_keeps_only_an_inert_fallback_hint() {
        let mut page = page(
            "<a id='next' href='/next'>Next</a><a id='ordinary' href='/ordinary'>Ordinary</a>",
        );
        page.source_html = "<a id='next' href='/next' onclick='return showNext()'>Next</a><a id='ordinary' href='/ordinary'>Ordinary</a>".into();
        let html = String::from_utf8(present_document(&page, "cdpage://view/42")).unwrap();
        let document = Html::parse_document(&html);
        let next = document
            .select(&Selector::parse("#next").unwrap())
            .next()
            .unwrap();
        let ordinary = document
            .select(&Selector::parse("#ordinary").unwrap())
            .next()
            .unwrap();
        assert!(next.value().attr("data-cyberdog-js-control").is_some());
        assert!(next.value().attr("onclick").is_none());
        assert_eq!(next.value().attr("href"), Some("/next"));
        assert!(ordinary.value().attr("data-cyberdog-js-control").is_none());
        assert!(html.contains("script-src 'none'"));
    }
}
