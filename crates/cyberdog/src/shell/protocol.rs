//! `cdpage:` serves the cleaned document to Servo. The real page URL stays in
//! the `<base>` tag so images and style sheets still resolve.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use cyberdog_core::Page;
use http::header::CONTENT_TYPE;
use http::HeaderValue;
use servo::protocol_handler::{
    DoneChannel, FetchContext, HttpStatus, ProtocolHandler, Request, ResourceFetchTiming, Response,
    ResponseBody,
};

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
    if let Ok(parsed) = url::Url::parse(url) {
        map.insert(parsed.path().to_string(), body.clone());
        map.insert(parsed.to_string(), body);
    } else {
        map.insert(url.to_string(), body);
    }
}

pub(crate) fn is_document(page: &Page) -> bool {
    let kind = page.content_type.to_ascii_lowercase();
    kind.contains("html")
        || kind.contains("xml")
        || page.html.trim_start().starts_with('<')
        || page.url.starts_with("cyberdog:")
}

pub(crate) fn present_document(page: &Page) -> Vec<u8> {
    let base = escape_attr(&page.url);
    let tags = format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'; object-src 'none'\"><base href=\"{base}\">"
    );
    inject_head(&page.html, &tags).into_bytes()
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "")
        .replace('>', "")
}

fn inject_head(html: &str, tags: &str) -> String {
    let lower = html.to_ascii_lowercase();
    if let Some(index) = lower.find("<head>") {
        let at = index + "<head>".len();
        return format!("{}{tags}{}", &html[..at], &html[at..]);
    }
    if let Some(index) = lower.find("<head ") {
        if let Some(end) = html[index..].find('>') {
            let at = index + end + 1;
            return format!("{}{tags}{}", &html[..at], &html[at..]);
        }
    }
    format!("<!DOCTYPE html><html><head>{tags}</head><body>{html}</body></html>")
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
        let key_path = url.as_url().path().to_string();
        let key_full = url.as_url().to_string();
        let bytes = {
            let map = self.pages.lock().expect("page map");
            map.get(&key_full)
                .or_else(|| map.get(&key_path))
                .cloned()
                .unwrap_or_else(|| {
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
