use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use url::Url;

use crate::dom::{DomHost, Phase};
use crate::error::Error;
use crate::net::{
    redirect_headers, should_run_scripts, FetchRequest, FetchStep, Fetched, Loader, OfflineLoader,
    NAV_LIMIT,
};
use crate::page::{escape_html, Page};
use crate::policy::Policy;
use crate::scripts::{is_home, ScriptPack};

const MAX_REDIRECTS: u32 = 5;
const MAX_HTTP_REDIRECTS: u32 = 10;
const NAV_TIMEOUT: Duration = Duration::from_secs(20);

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
    let mut out = run_adjust(html, url, scripts, policy, loader, stop, &[])?;
    if let Some(next) = out.redirect.take() {
        out.errors.push(format!("redirect {next}"));
        out.touched = true;
    }
    Ok(page_from(
        url,
        url.as_str(),
        status,
        out.content_type.as_deref().unwrap_or(content_type),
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
    let started = Instant::now();
    let mut url = start;
    let mut seen = HashSet::new();
    let mut script_redirects = 0u32;
    let mut http_redirects = 0u32;
    let mut carry_headers = Vec::new();
    let mut caused = false;
    let mut ran = Vec::new();
    let mut errors = Vec::new();

    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(Error::msg("stopped"));
        }
        NAV_TIMEOUT
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| Error::msg("request timed out"))?;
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
        host.headers = std::mem::take(&mut carry_headers);
        let (request_ran, request_errors) = scripts.run(&mut host, Phase::Request);
        ran.extend(request_ran);
        errors.extend(request_errors);
        if host.redirect.is_some() || host.replacement.is_some() {
            caused = true;
        }
        if let Some(next) = host.redirect.clone() {
            script_redirects += 1;
            if script_redirects > MAX_REDIRECTS {
                return Err(Error::msg("too many redirects"));
            }
            carry_headers = redirect_headers(&url, &next, &host.headers);
            url = next;
            continue;
        }

        let (document_url, status, content_type, body, response_headers) = if let Some(body) =
            host.replacement.clone()
        {
            (
                url.clone(),
                200,
                host.replacement_type
                    .clone()
                    .unwrap_or_else(|| "text/html".into()),
                body,
                Vec::new(),
            )
        } else {
            let headers = std::mem::take(&mut host.headers);
            let timeout = NAV_TIMEOUT
                .checked_sub(started.elapsed())
                .filter(|remaining| !remaining.is_zero())
                .ok_or_else(|| Error::msg("request timed out"))?;
            let request = FetchRequest {
                url: &url,
                stop: stop.as_ref(),
                headers: &headers,
                max_bytes: NAV_LIMIT,
                timeout,
            };
            match loader.load_step(&request, policy)? {
                FetchStep::Complete(fetched) => {
                    if stop.load(Ordering::SeqCst) {
                        return Err(Error::msg("stopped"));
                    }
                    if !fetched.textual || !should_run_scripts(&fetched.content_type, &fetched.body)
                    {
                        return Ok(raw_page(&requested, fetched, ran, errors));
                    }
                    (
                        fetched.url,
                        fetched.status,
                        fetched.content_type,
                        fetched.body,
                        fetched.headers,
                    )
                }
                FetchStep::Redirect {
                    url: next,
                    headers,
                    response_headers,
                    status,
                } => {
                    debug_assert!((300..400).contains(&status));
                    http_redirects += 1;
                    if http_redirects > MAX_HTTP_REDIRECTS {
                        return Err(Error::msg("too many redirects"));
                    }
                    host.headers = headers;
                    host.set_response_headers(&response_headers);
                    let (redirect_ran, redirect_errors) = scripts.run_redirect(&mut host, &next);
                    ran.extend(redirect_ran);
                    errors.extend(redirect_errors);
                    if stop.load(Ordering::SeqCst) {
                        return Err(Error::msg("stopped"));
                    }
                    if let Some(body) = host.replacement.clone() {
                        caused = true;
                        (
                            url.clone(),
                            200,
                            host.replacement_type
                                .clone()
                                .unwrap_or_else(|| "text/html".into()),
                            body,
                            response_headers,
                        )
                    } else {
                        let target = if let Some(target) = host.redirect.clone() {
                            script_redirects += 1;
                            if script_redirects > MAX_REDIRECTS {
                                return Err(Error::msg("too many redirects"));
                            }
                            caused = true;
                            target
                        } else {
                            next
                        };
                        carry_headers = redirect_headers(&url, &target, &host.headers);
                        url = target;
                        continue;
                    }
                }
            }
        };
        if !should_run_scripts(&content_type, &body) {
            return Ok(raw_page(
                &requested,
                Fetched {
                    headers: response_headers,
                    url: document_url,
                    status,
                    content_type,
                    body,
                    textual: true,
                },
                ran,
                errors,
            ));
        }
        let mut adjusted = run_adjust(
            &body,
            &document_url,
            scripts,
            policy,
            loader,
            stop,
            &response_headers,
        )?;
        if stop.load(Ordering::SeqCst) {
            return Err(Error::msg("stopped"));
        }
        if started.elapsed() >= NAV_TIMEOUT {
            return Err(Error::msg("request timed out"));
        }
        ran.append(&mut adjusted.ran);
        errors.append(&mut adjusted.errors);
        caused |= adjusted.touched;
        if let Some(next) = adjusted.redirect.take() {
            script_redirects += 1;
            if script_redirects > MAX_REDIRECTS {
                return Err(Error::msg("too many redirects"));
            }
            carry_headers.clear();
            url = next;
            caused = true;
            continue;
        }
        return Ok(page_from(
            &document_url,
            &requested,
            status,
            adjusted.content_type.as_deref().unwrap_or(&content_type),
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
    content_type: Option<String>,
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
    response_headers: &[(String, String)],
) -> Result<Adjusted, Error> {
    let mut host = DomHost::from_html(
        url.clone(),
        html,
        loader.clone(),
        policy.clone(),
        stop.clone(),
    );
    host.set_response_headers(response_headers);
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
            again.set_response_headers(response_headers);
            again.replacement_type = host.replacement_type.clone();
            again.same_domains = host.same_domains.clone();
            let (ran_again, errors_again) = scripts.run(&mut again, Phase::Document);
            ran.extend(ran_again);
            errors.extend(errors_again);
            again.touched = true;
            if let Some(second) = again.replacement.clone() {
                let replacement_type = again.replacement_type.clone();
                let same_domains = again.same_domains.clone();
                again = DomHost::from_html(
                    url.clone(),
                    &second,
                    loader.clone(),
                    policy.clone(),
                    stop.clone(),
                );
                again.set_response_headers(response_headers);
                again.replacement_type = replacement_type;
                again.same_domains = same_domains;
                again.touched = true;
            }
            host = again;
        }
    }
    Ok(Adjusted {
        content_type: host.replacement_type.clone(),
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
    let mut page = Page::new(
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
    );
    explain_reddit_shell(&mut page);
    page
}

/// Old Reddit can redirect to the current, client-rendered sign-in shell.
/// Removing its scripts leaves an empty document, not a readable login form.
/// Keep real static forms and server access-denied messages intact.
fn explain_reddit_shell(page: &mut Page) {
    let Ok(url) = Url::parse(&page.url) else {
        return;
    };
    if !matches!(
        url.host_str(),
        Some("reddit.com" | "www.reddit.com" | "old.reddit.com" | "new.reddit.com")
    ) {
        return;
    }
    let document = scraper::Html::parse_document(&page.html);
    let shell = scraper::Selector::parse(
        "shreddit-app[pagetype='login'], shreddit-app[routename='login-standalone']",
    )
    .unwrap();
    let usable = scraper::Selector::parse(
        "input[type='password'], form input:not([type='hidden']), article, main p",
    )
    .unwrap();
    if document.select(&shell).next().is_none() || document.select(&usable).next().is_some() {
        return;
    }
    page.javascript_required = true;
    page.rewritten = true;
    page.html = "<!doctype html><html><head><title>Reddit needs JavaScript</title><style>body{font:16px system-ui,sans-serif;max-width:42rem;margin:4rem auto;padding:0 2rem;line-height:1.6;color:#202124;background:#fafafa}h1{font-size:1.7rem}</style></head><body><main><h1>Reddit returned a JavaScript-only sign-in page</h1><p>The readable Reddit address redirected to a sign-in screen with no usable HTML form. With website scripts off, that screen would be blank.</p><p>Choose <strong>Reload with JavaScript</strong> in the footer or the globe/lock panel to open the original Reddit address. Reddit may still require you to sign in or complete its access checks.</p></main></body></html>".into();
    page.title = "Reddit needs JavaScript".into();
    page.blocks = crate::render::render_document(&page.html, &url);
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

pub(crate) fn raw_page(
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
    let html = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>CyberDog</title>
<style>
* { box-sizing: border-box; }
body {
    margin: 0;
    min-height: 100vh;
    padding: 48px 28px;
    display: flex;
    align-items: center;
    justify-content: center;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    color: #1d1d1f;
    background: #f5f5f7;
    line-height: 1.5;
}
main { width: 100%; max-width: 560px; }
header { text-align: center; margin-bottom: 36px; }
.mark { display: block; width: 112px; height: 112px; margin: 0 auto; border-radius: 24px; overflow: hidden; }
.mark svg { display: block; width: 100%; height: 100%; }
h1 { margin: 14px 0 8px; font-size: 38px; font-weight: 600; letter-spacing: -1.2px; }
.intro { max-width: 390px; margin: 0 auto; color: #6e6e73; font-size: 15px; }
.features { border: 1px solid #dedee3; border-radius: 16px; background: #fff; padding: 4px 24px; }
section { padding: 17px 0; }
section + section { border-top: 1px solid #ececf0; }
h2 { margin: 0 0 3px; font-size: 14px; font-weight: 600; }
section p { margin: 0; color: #6e6e73; font-size: 13px; }
@media (prefers-color-scheme: dark) {
    body { background: #1c1c1e; color: #f5f5f7; }
    .intro, section p { color: #a1a1a6; }
    .mark { background: #23354f; border-color: #344d70; color: #8dbaff; }
    .features { background: #252527; border-color: #3a3a3c; }
    section + section { border-color: #38383a; }
}
@media (max-height: 560px) {
    body { padding-top: 28px; padding-bottom: 28px; }
    header { margin-bottom: 24px; }
}
</style>
</head>
<body>
<main>
<header>
<div class="mark">CYBERDOG_ICON</div>
<h1>CyberDog</h1>
<p class="intro">Enter a website in the address field, or open Bookmarks to choose a saved page.</p>
</header>
<div class="features">
<section><h2>Less clutter</h2><p>Pages are cleaned up for easier reading.</p></section>
<section><h2>Tracker blocking</h2><p>Known advertising and tracking domains are blocked by default.</p></section>
<section><h2>No background page scripts</h2><p>Website JavaScript starts off. Use the JS toolbar button to enable it for a tab.</p></section>
</div>
</main>
</body>
</html>"#;
    let html = html.replace(
        "CYBERDOG_ICON",
        include_str!("../../../assets/images/vector/app-icon.svg"),
    );
    Page::new(
        "cyberdog:home",
        "cyberdog:home",
        "CyberDog",
        &html,
        &html,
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

    struct RedirectFixture {
        visited: std::sync::Mutex<Vec<String>>,
        target: Url,
    }

    impl Loader for RedirectFixture {
        fn load(&self, _: &FetchRequest<'_>) -> Result<Fetched, Error> {
            panic!("browser navigation must expose each redirect hop")
        }

        fn load_step(
            &self,
            request: &FetchRequest<'_>,
            policy: &Policy,
        ) -> Result<FetchStep, Error> {
            assert!(!policy.blocks(request.url), "blocked hop must never fetch");
            self.visited.lock().unwrap().push(request.url.to_string());
            if request.url.path() == "/start" {
                Ok(FetchStep::Redirect {
                    url: self.target.clone(),
                    headers: redirect_headers(request.url, &self.target, request.headers),
                    response_headers: vec![("set-cookie".into(), "session=example; Path=/".into())],
                    status: 302,
                })
            } else {
                Ok(FetchStep::Complete(Fetched {
                    url: request.url.clone(),
                    headers: vec![("content-type".into(), "text/html".into())],
                    status: 200,
                    content_type: "text/html".into(),
                    body: "<!doctype html><title>Followed</title><p>Final page</p>".into(),
                    textual: true,
                }))
            }
        }
    }

    #[test]
    fn browser_follows_http_redirects_one_step_at_a_time() {
        let fixture = Arc::new(RedirectFixture {
            visited: Default::default(),
            target: Url::parse("https://example.invalid/final").unwrap(),
        });
        let loader: Arc<dyn Loader> = fixture.clone();
        let page = browse(
            Url::parse("https://example.invalid/start").unwrap(),
            &ScriptPack::bundled(),
            &Policy::disabled(),
            &loader,
            &Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(page.url, "https://example.invalid/final");
        assert_eq!(page.title, "Followed");
        assert_eq!(
            *fixture.visited.lock().unwrap(),
            [
                "https://example.invalid/start",
                "https://example.invalid/final"
            ]
        );
    }

    #[test]
    fn browser_checks_redirect_policy_before_next_request() {
        let fixture = Arc::new(RedirectFixture {
            visited: Default::default(),
            target: Url::parse("https://blocked.invalid/final").unwrap(),
        });
        let loader: Arc<dyn Loader> = fixture.clone();
        let mut policy = Policy::disabled();
        policy.enabled = true;
        policy.list = Arc::new(BlockList::from_domains(["blocked.invalid"]));
        let page = browse(
            Url::parse("https://example.invalid/start").unwrap(),
            &ScriptPack::bundled(),
            &policy,
            &loader,
            &Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(page.blocked);
        assert_eq!(
            *fixture.visited.lock().unwrap(),
            ["https://example.invalid/start"]
        );
    }

    #[test]
    fn apple_noscript_pictures_survive_the_complete_script_pipeline() {
        let html = r#"<!doctype html><html class="no-js"><head><title>Apple</title></head><body>
<figure class="overview-design-drawer-design-innovation-startframe">
<noscript><picture class="overview-design-drawer-design-innovation-startframe start-frame">
<source srcset="/v/apple-vision-pro/images/overview/design/drawer/design_innovation_startframe_small.jpg, /v/apple-vision-pro/images/overview/design/drawer/design_innovation_startframe_small_2x.jpg 2x" media="(max-width:734px)">
<img src="/v/apple-vision-pro/images/overview/design/drawer/design_innovation_startframe_large.jpg" alt="Vision Pro &amp; accessories">
</picture></noscript></figure><script>initializeImages()</script></body></html>"#;
        for url in [
            "https://www.apple.com/",
            "https://www.apple.com/apple-vision-pro/",
        ] {
            let page = rewrite_html(html, url).unwrap();
            assert!(page.errors.is_empty(), "{:?}", page.errors);
            let document = scraper::Html::parse_document(&page.html);
            let picture = document
                .select(&scraper::Selector::parse("figure > picture").unwrap())
                .next()
                .unwrap_or_else(|| panic!("Image markup became text at {url}: {}", page.html));
            let image = picture
                .select(&scraper::Selector::parse("img").unwrap())
                .next()
                .unwrap();
            assert_eq!(image.value().attr("alt"), Some("Vision Pro & accessories"));
            assert!(picture
                .select(&scraper::Selector::parse("source[srcset]").unwrap())
                .next()
                .is_some());
            assert!(!page.html.contains("&lt;picture"), "{}", page.html);
            assert!(!page.html.contains("<noscript"), "{}", page.html);
            assert!(!page.html.contains("<script"), "{}", page.html);
        }
    }

    #[test]
    fn noscript_fallback_keeps_literal_code_and_decodes_image_urls_once() {
        let html = r#"<!doctype html><html><head><title>Fallback</title></head><body>
<noscript><p>Use <code>&lt;picture&gt;</code> &amp; keep the image.</p>
<img src="/image.jpg?size=large&amp;scale=2" alt="A &quot;quoted&quot; image"></noscript>
</body></html>"#;
        let page = rewrite_html(html, "https://www.apple.com/").unwrap();
        assert!(page.errors.is_empty(), "{:?}", page.errors);
        let document = scraper::Html::parse_document(&page.html);
        let code = document
            .select(&scraper::Selector::parse("p > code").unwrap())
            .next()
            .unwrap();
        assert_eq!(code.text().collect::<String>(), "<picture>");
        assert!(code
            .select(&scraper::Selector::parse("picture").unwrap())
            .next()
            .is_none());
        let image = document
            .select(&scraper::Selector::parse("img").unwrap())
            .next()
            .unwrap();
        assert_eq!(
            image.value().attr("src"),
            Some("/image.jpg?size=large&scale=2")
        );
        assert_eq!(image.value().attr("alt"), Some("A \"quoted\" image"));
    }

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
            "https://old.reddit.com/r/rust",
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
        assert_eq!(page.url, "https://old.reddit.com/r/rust");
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
    fn reddit_client_rendered_login_gets_an_explanation_but_static_forms_are_preserved() {
        let shell = "<html><head><title>Welcome to Reddit</title></head><body><shreddit-app pagetype='login' routename='login-standalone'><faceplate-loader></faceplate-loader></shreddit-app><script src='https://www.redditstatic.com/login.js'></script></body></html>";
        let page = rewrite_html(shell, "https://old.reddit.com/login/?reason=lor2").unwrap();
        assert!(page.javascript_required);
        assert!(page
            .html
            .contains("Reddit returned a JavaScript-only sign-in page"));
        assert!(page.html.contains("Reload with JavaScript"));
        assert!(!page.html.contains("<script"));
        assert_eq!(page.source_html, shell);
        let form = shell.replace(
            "<faceplate-loader></faceplate-loader>",
            "<form><input name='username'><input type='password' name='password'></form>",
        );
        let page = rewrite_html(&form, "https://old.reddit.com/login/").unwrap();
        assert!(!page.javascript_required);
        assert!(page.html.contains("name=\"username\""));
        let denied = rewrite_html(
            "<main><p>Access denied. Sign in to continue.</p></main>",
            "https://www.reddit.com/",
        )
        .unwrap();
        assert!(!denied.javascript_required);
        assert!(denied.html.contains("Access denied"));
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
