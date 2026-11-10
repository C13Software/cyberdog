use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use url::Url;

use crate::dom::{DomHost, Phase};
use crate::error::Error;
use crate::net::{should_run_scripts, FetchRequest, Loader, OfflineLoader, NAV_LIMIT};
use crate::page::{escape_html, Page};
use crate::policy::Policy;
use crate::scripts::{is_home, ScriptPack};

const MAX_REDIRECTS: u32 = 5;

pub fn rewrite_html(html: &str, url: &str) -> Result<Page, Error> {
    let url = Url::parse(url).unwrap_or_else(|_| Url::parse("https://example.invalid/").unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let loader: Arc<dyn Loader> = Arc::new(OfflineLoader);
    adjust_html(
        html,
        &url,
        &ScriptPack::bundled(),
        &Policy::disabled(),
        &loader,
        &stop,
        200,
        "text/html",
    )
}

pub fn adjust_html(
    html: &str,
    url: &Url,
    scripts: &ScriptPack,
    policy: &Policy,
    loader: &Arc<dyn Loader>,
    stop: &Arc<AtomicBool>,
    status: u16,
    content_type: &str,
) -> Result<Page, Error> {
    let mut out = run_adjust(html, url, scripts, policy, loader, stop)?;
    if let Some(next) = out.redirect.take() {
        out.errors.push(format!("redirect {next}"));
        out.touched = true;
    }
    Ok(page_from(
        url,
        url.as_str(),
        status,
        content_type,
        html,
        &out.html,
        out.title,
        out.touched,
        out.ran,
        out.errors,
        out.same_domains,
        false,
    ))
}

pub fn browse(
    start: Url,
    scripts: &ScriptPack,
    policy: &Policy,
    loader: &Arc<dyn Loader>,
    stop: &Arc<AtomicBool>,
) -> Result<Page, Error> {
    if is_home(&start) {
        return Ok(welcome_page());
    }
    let requested = start.to_string();
    let mut url = start;
    let mut seen = HashSet::new();
    let mut redirects = 0u32;
    let mut caused = false;
    let mut ran = Vec::new();
    let mut errors = Vec::new();

    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(Error::msg("stopped"));
        }
        if !seen.insert(url.to_string()) {
            return Err(Error::msg("redirect loop"));
        }
        if policy.blocks(&url) {
            return Ok(blocked_page(&requested, &url));
        }

        let mut host = DomHost::from_html(
            url.clone(),
            "",
            loader.clone(),
            policy.clone(),
            stop.clone(),
        );
        let (request_ran, request_errors) = scripts.run(&mut host, Phase::Request);
        ran.extend(request_ran);
        errors.extend(request_errors);
        let headers = std::mem::take(&mut host.headers);
        if host.redirect.is_some() || host.replacement.is_some() {
            caused = true;
        }
        if let Some(next) = host.redirect.clone() {
            redirects += 1;
            if redirects > MAX_REDIRECTS {
                return Err(Error::msg("too many redirects"));
            }
            url = next;
            continue;
        }

        let (document_url, status, content_type, body) =
            if let Some(html) = host.replacement.clone() {
                (url.clone(), 200, "text/html".to_string(), html)
            } else {
                let request = FetchRequest {
                    url: &url,
                    stop: stop.as_ref(),
                    headers: &headers,
                    max_bytes: NAV_LIMIT,
                    timeout: std::time::Duration::from_secs(20),
                };
                let fetched = loader.load(&request)?;
                if stop.load(Ordering::SeqCst) {
                    return Err(Error::msg("stopped"));
                }
                if !fetched.textual || !should_run_scripts(&fetched.content_type, &fetched.body) {
                    return Ok(raw_page(&requested, fetched, ran, errors));
                }
                (
                    fetched.url,
                    fetched.status,
                    fetched.content_type,
                    fetched.body,
                )
            };

        let mut adjusted = run_adjust(&body, &document_url, scripts, policy, loader, stop)?;
        ran.extend(adjusted.ran.drain(..));
        errors.extend(adjusted.errors.drain(..));
        if adjusted.touched {
            caused = true;
        }
        if let Some(next) = adjusted.redirect.take() {
            redirects += 1;
            if redirects > MAX_REDIRECTS {
                return Err(Error::msg("too many redirects"));
            }
            url = next;
            caused = true;
            continue;
        }
        return Ok(page_from(
            &document_url,
            &requested,
            status,
            &content_type,
            &body,
            &adjusted.html,
            adjusted.title,
            caused,
            ran,
            errors,
            adjusted.same_domains,
            false,
        ));
    }
}

struct Adjusted {
    html: String,
    title: String,
    redirect: Option<Url>,
    touched: bool,
    ran: Vec<String>,
    errors: Vec<String>,
    same_domains: Vec<String>,
}

fn run_adjust(
    html: &str,
    url: &Url,
    scripts: &ScriptPack,
    policy: &Policy,
    loader: &Arc<dyn Loader>,
    stop: &Arc<AtomicBool>,
) -> Result<Adjusted, Error> {
    let mut host = DomHost::from_html(
        url.clone(),
        html,
        loader.clone(),
        policy.clone(),
        stop.clone(),
    );
    let (mut ran, mut errors) = scripts.run(&mut host, Phase::Document);
    if host.redirect.is_none() {
        if let Some(replacement) = host.replacement.clone() {
            let mut again = DomHost::from_html(
                url.clone(),
                &replacement,
                loader.clone(),
                policy.clone(),
                stop.clone(),
            );
            again.same_domains = host.same_domains.clone();
            let (ran_again, errors_again) = scripts.run(&mut again, Phase::Document);
            ran.extend(ran_again);
            errors.extend(errors_again);
            again.touched = true;
            if let Some(second) = again.replacement.clone() {
                again = DomHost::from_html(
                    url.clone(),
                    &second,
                    loader.clone(),
                    policy.clone(),
                    stop.clone(),
                );
                again.touched = true;
            }
            host = again;
        }
    }
    Ok(Adjusted {
        html: host.serialize(),
        title: host.document_title(),
        redirect: host.redirect,
        touched: host.touched,
        ran,
        errors,
        same_domains: host.same_domains,
    })
}

fn page_from(
    url: &Url,
    requested: &str,
    status: u16,
    content_type: &str,
    source: &str,
    html: &str,
    title: String,
    rewritten: bool,
    ran: Vec<String>,
    errors: Vec<String>,
    same_domains: Vec<String>,
    blocked: bool,
) -> Page {
    let title = if title.is_empty() {
        url.to_string()
    } else {
        title
    };
    Page::new(
        url.as_str(),
        requested,
        title,
        html,
        source,
        status,
        content_type,
        rewritten,
        ran,
        blocked,
        errors,
        same_domains,
    )
}

fn blocked_page(requested: &str, url: &Url) -> Page {
    let host = url.host_str().unwrap_or(url.as_str()).to_string();
    let html = format!(
        "<h1>Blocked</h1><p>{} is on the block list. Allow the domain if you need this page.</p>",
        escape_html(&host)
    );
    Page::new(
        url.as_str(),
        requested,
        "Blocked",
        html,
        "",
        0,
        "text/html",
        false,
        Vec::new(),
        true,
        vec![format!("blocked {host}")],
        Vec::new(),
    )
}

fn raw_page(
    requested: &str,
    fetched: crate::net::Fetched,
    ran: Vec<String>,
    errors: Vec<String>,
) -> Page {
    let html = if fetched.textual {
        format!("<pre>{}</pre>", escape_html(&fetched.body))
    } else {
        format!(
            "<h1>Binary response</h1><p>CyberDog left this {} response alone.</p>",
            escape_html(&fetched.content_type)
        )
    };
    let source = if fetched.textual {
        fetched.body.clone()
    } else {
        String::new()
    };
    Page::new(
        fetched.url.as_str(),
        requested,
        fetched.content_type.clone(),
        html,
        source,
        fetched.status,
        &fetched.content_type,
        false,
        ran,
        false,
        errors,
        Vec::new(),
    )
}

pub fn welcome_page() -> Page {
    let html = "\
<h1>CyberDog</h1>
<p>Pages are cleaned with FixScript. JavaScript does not stay running.</p>
<p>Type an address or open a bookmark. The agent API listens on 127.0.0.1 port 8731.</p>
<ul><li>Block lists start on.</li><li>Fix scripts are the way a page becomes readable.</li><li>JavaScript is a one-shot last resort.</li></ul>";
    Page::new(
        "cyberdog:home",
        "cyberdog:home",
        "CyberDog",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::MapLoader;
    use crate::policy::Policy;
    use cyberdog_blocklist::BlockList;
    use std::collections::HashSet;

    const SAMPLE: &str = r#"<!DOCTYPE html>
<html><head><title>Sample</title>
<meta name="generator" content="WordPress 6.4">
</head><body>
<div id="wpadminbar">admin</div>
<div id="onetrust-banner-sdk">cookies</div>
<div class="cookie-banner">more cookies</div>
<div id="sp_message_container_1">sourcepoint</div>
<noscript><p>Hello from noscript</p></noscript>
<script>bad()</script>
<iframe src="https://ads.example/frame"></iframe>
<img data-src="pic.png">
<p><a href="https://news.example/story?id=1&utm_source=x&fbclid=abc&ok=1">Story</a></p>
</body></html>"#;

    #[test]
    fn generic_fix_rewrites_without_network() {
        let pack = ScriptPack::bundled();
        let failures: Vec<_> = pack
            .info()
            .into_iter()
            .filter(|info| info.error.is_some())
            .collect();
        assert!(failures.is_empty(), "{failures:?}");
        let page = rewrite_html(SAMPLE, "https://news.example/a").unwrap();
        assert!(page.rewritten, "scripts should mark the page rewritten");
        let html = page.html.to_ascii_lowercase();
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("<iframe"), "{html}");
        assert!(page.html.contains("Hello from noscript"), "{}", page.html);
        assert!(page.html.contains("pic.png"), "{}", page.html);
        assert!(!page.html.contains("utm_source"), "{}", page.html);
        assert!(!page.html.contains("fbclid"), "{}", page.html);
        assert!(page.html.contains("ok=1"), "{}", page.html);
        assert!(!page.html.contains("onetrust"), "{}", page.html);
        assert!(!page.html.contains("cookie-banner"), "{}", page.html);
        assert!(!page.html.contains("sp_message_container"), "{}", page.html);
        assert!(!page.html.contains("wpadminbar"), "{}", page.html);
        assert!(page.scripts_run.iter().any(|name| name == "generic.fix"));
        assert!(page.errors.is_empty(), "{:?}", page.errors);
    }

    #[test]
    fn reddit_and_amp_redirect_through_the_loader() {
        let mut map = MapLoader::new();
        map.insert(
            "https://old.reddit.com/r/rust?x=1",
            "<html><head><title>Old</title></head><body><p>old reddit</p></body></html>",
        );
        map.insert(
            "https://example.com/plain",
            "<html><head><title>Plain</title></head><body><p>canonical</p></body></html>",
        );
        let loader: Arc<dyn Loader> = Arc::new(map);
        let stop = Arc::new(AtomicBool::new(false));
        let policy = Policy::disabled();
        let scripts = ScriptPack::bundled();

        let page = browse(
            Url::parse("https://www.reddit.com/r/rust?x=1").unwrap(),
            &scripts,
            &policy,
            &loader,
            &stop,
        )
        .unwrap();
        assert_eq!(page.url, "https://old.reddit.com/r/rust?x=1");
        assert!(page.html.contains("old reddit"), "{}", page.html);
        assert!(page.errors.is_empty(), "{:?}", page.errors);

        let amp = "<html amp><head><link rel=\"canonical\" href=\"https://example.com/plain\"></head><body><p>amp</p></body></html>";
        let mut amp_map = MapLoader::new();
        amp_map.insert("https://amp.example/p", amp);
        amp_map.insert(
            "https://example.com/plain",
            "<html><head><title>Plain</title></head><body><p>canonical</p></body></html>",
        );
        let loader: Arc<dyn Loader> = Arc::new(amp_map);
        let page = browse(
            Url::parse("https://amp.example/p").unwrap(),
            &scripts,
            &policy,
            &loader,
            &stop,
        )
        .unwrap();
        assert_eq!(page.url, "https://example.com/plain", "{:?}", page.errors);
        assert!(page.html.contains("canonical"), "{}", page.html);
    }

    #[test]
    fn blocklist_stops_navigation_unless_allowed() {
        let mut map = MapLoader::new();
        map.insert(
            "https://ads.example.com/",
            "<html><title>Ad</title><body>ad</body></html>",
        );
        let loader: Arc<dyn Loader> = Arc::new(map);
        let stop = Arc::new(AtomicBool::new(false));
        let policy = Policy {
            enabled: true,
            list: Arc::new(BlockList::from_domains(["example.com"])),
            extra: Arc::new(HashSet::new()),
            allow: Arc::new(Vec::new()),
        };
        let page = browse(
            Url::parse("https://ads.example.com/").unwrap(),
            &ScriptPack::bundled(),
            &policy,
            &loader,
            &stop,
        )
        .unwrap();
        assert!(page.blocked);
        assert!(page.errors.iter().any(|err| err.contains("blocked")));

        let policy = Policy {
            allow: Arc::new(vec!["example.com".into()]),
            ..policy
        };
        let page = browse(
            Url::parse("https://ads.example.com/").unwrap(),
            &ScriptPack::bundled(),
            &policy,
            &loader,
            &stop,
        )
        .unwrap();
        assert!(!page.blocked);
        assert!(page.html.contains("Ad") || page.title.contains("Ad") || page.html.contains("ad"));
    }
}
