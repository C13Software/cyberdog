//! The original FixBrowser/FixProxy script environment, hosted by CyberDog.
//! Official modules are never translated into the legacy Rust interpreter.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use cyberdog_upstream_runtime::Runtime;
use serde_json::{json, Value};
use url::Url;

use crate::dom::{DomHost, Phase};
use crate::policy::Policy;

#[derive(Clone)]
struct Context {
    policy: Policy,
    stop: Arc<AtomicBool>,
    network: bool,
    thread: std::thread::ThreadId,
}

pub(crate) struct Upstream {
    profile: PathBuf,
    runtime: Option<Result<Runtime, String>>,
    context: Arc<Mutex<Option<Context>>>,
}

impl Upstream {
    pub(crate) fn new(profile: &Path) -> Self {
        Self {
            profile: profile.to_owned(),
            runtime: None,
            context: Arc::new(Mutex::new(None)),
        }
    }

    fn runtime(&mut self) -> Result<&mut Runtime, String> {
        if self.runtime.is_none() {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
            let result = Runtime::new(
                &root.join("upstream/fixbrowser-0.4"),
                &root.join("scripts"),
                &self.profile,
            )
            .and_then(|mut runtime| {
                let context = self.context.clone();
                runtime.register_callback("cyberdog_network_check#0", move |_| {
                    check(&context, None)
                })?;
                let context = self.context.clone();
                runtime.register_callback("cyberdog_approve_host#1", move |host| {
                    check(&context, Some(host))
                })?;
                Ok(runtime)
            });
            self.runtime = Some(result);
        }
        self.runtime
            .as_mut()
            .unwrap()
            .as_mut()
            .map_err(|error| error.clone())
    }

    pub(crate) fn run(
        &mut self,
        host: &mut DomHost,
        phase: Phase,
        redirect: Option<&Url>,
    ) -> (Vec<String>, Vec<String>) {
        if !matches!(host.page_url().scheme(), "http" | "https") {
            return (Vec::new(), Vec::new());
        }
        let mut headers = serde_json::Map::new();
        for (name, value) in host.response_headers() {
            headers
                .entry(name.clone())
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap()
                .push(json!(value));
        }
        let input = json!({ "url": host.page_url().as_str(), "html": host.serialize(), "headers": headers, "new_url": redirect.map(Url::as_str) });
        *self.context.lock().unwrap() = Some(Context {
            policy: host.policy().clone(),
            stop: host.stop_flag().clone(),
            network: host.allows_upstream_network(),
            thread: std::thread::current().id(),
        });
        let hook = if redirect.is_some() {
            "redirect"
        } else if phase == Phase::Request {
            "request"
        } else {
            "document"
        };
        let result = self.runtime().and_then(|runtime| {
            let _ = runtime.take_logs();
            let output =
                runtime.run_json("cyberdog/runner", &format!("{hook}#1"), &input.to_string());
            let logs = runtime.take_logs();
            output.map(|output| (output, logs))
        });
        *self.context.lock().unwrap() = None;
        let (source, logs) = match result {
            Ok(value) => value,
            Err(error) => return (Vec::new(), vec![format!("FixProxy {hook}: {error}")]),
        };
        let mut output: Value = match serde_json::from_str(&source) {
            Ok(value) => value,
            Err(error) => {
                return (
                    Vec::new(),
                    vec![format!("FixProxy returned invalid state: {error}")],
                )
            }
        };
        if phase == Phase::Request && redirect.is_none() {
            preserve_google_browser_identity(host, &mut output);
        }
        let mut errors: Vec<_> = output["errors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        // The original dispatcher reports some handler failures through log/dump
        // instead of its second return value. Preserve those diagnostics.
        if logs.contains("site script error") {
            errors.push(logs.trim().to_owned());
        }
        let mut ran = Vec::new();
        if !output["headers"].as_array().is_none_or(Vec::is_empty)
            || output.get("redirect").is_some()
            || output.get("replacement").is_some()
            || output
                .get("html")
                .and_then(Value::as_str)
                .is_some_and(|html| html != host.serialize())
            || !output["same_domains"].as_array().is_none_or(Vec::is_empty)
        {
            ran.push(format!("fixproxy/{hook}"));
        }
        if let Err(error) = host.apply_upstream_state(&output) {
            errors.push(format!("FixProxy state: {error}"));
        }
        (ran, errors)
    }
}

const LEGACY_GOOGLE_USER_AGENT: &str = "Lynx/2.9.2 libwww-FM/2.14 SSL-MM/1.4.1 OpenSSL/3.4.0";

/// The imported Google workaround impersonates an old Lynx browser, changing
/// CyberDog's otherwise unchanged identity. Retain the browser's prior identity
/// instead of adopting that legacy identity with the new script bundle, while
/// keeping the upstream consent and document fixes.
/// Other script-selected identities are deliberately left alone.
fn preserve_google_browser_identity(host: &DomHost, output: &mut Value) {
    let Some(domain) = host.page_url().host_str() else {
        return;
    };
    static GOOGLE_DOMAINS: OnceLock<Vec<String>> = OnceLock::new();
    let domains = GOOGLE_DOMAINS.get_or_init(|| {
        inventory()
            .into_iter()
            .filter(|(name, _)| name.ends_with("/entry.fix"))
            .flat_map(|(_, domains)| domains)
            .filter(|domain| domain.starts_with("google."))
            .collect()
    });
    let domain = domain.trim_end_matches('.');
    if !domains
        .iter()
        .any(|google| domain == google || domain.ends_with(&format!(".{google}")))
    {
        return;
    }
    let identity = host
        .headers
        .iter()
        .rev()
        .find(|(name, value)| {
            name.eq_ignore_ascii_case("user-agent") && value != LEGACY_GOOGLE_USER_AGENT
        })
        .map_or(crate::net::DEFAULT_USER_AGENT, |(_, value)| value.as_str());
    for pair in output["headers"].as_array_mut().into_iter().flatten() {
        if pair[0]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case("user-agent"))
            && pair[1].as_str() == Some(LEGACY_GOOGLE_USER_AGENT)
        {
            pair[1] = Value::String(identity.to_owned());
        }
    }
}

fn check(context: &Mutex<Option<Context>>, host: Option<&str>) -> Result<String, String> {
    let state = context.lock().map_err(|_| "script context lock failed")?;
    let state = state.as_ref().ok_or("no active script request")?;
    // Only the originating synchronous FixProxy handler may use this request's
    // authority. A background native task must never inherit a later request.
    if state.thread != std::thread::current().id() {
        return Err("script network access escaped its originating request".into());
    }
    if state.stop.load(Ordering::SeqCst) {
        return Err("stopped".into());
    }
    if let Some(host) = host {
        if !state.network {
            return Err("network access is unavailable in this script context".into());
        }
        let host = host.trim();
        let authority = if host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        let url = Url::parse(&format!("https://{authority}/"))
            .map_err(|_| "invalid script connection host")?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("invalid script connection host".into());
        }
        if state.policy.blocks(&url) {
            return Err(format!("blocked {host}"));
        }
    }
    Ok(String::new())
}

pub(crate) fn inventory() -> Vec<(String, Vec<String>)> {
    let manifest: Value =
        serde_json::from_str(include_str!("../../../assets/upstream/manifest.json"))
            .expect("bundled upstream manifest");
    manifest["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let path = entry["upstream_path"].as_str()?.strip_prefix("scripts/")?;
            if !path.ends_with(".fix") {
                return None;
            }
            let parts: Vec<_> = path.split('/').collect();
            let domains = if parts.first() == Some(&"site") && parts.len() >= 5 {
                vec![parts[3].to_owned()]
            } else {
                Vec::new()
            };
            Some((format!("fixproxy/{path}"), domains))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::OfflineLoader;
    use crate::scripts::ScriptPack;
    use cyberdog_blocklist::BlockList;
    use std::collections::HashSet;

    #[test]
    fn request_authority_cannot_escape_to_background_threads_or_ignore_stop() {
        let stop = Arc::new(AtomicBool::new(false));
        let context = Arc::new(Mutex::new(Some(Context {
            policy: Policy::disabled(),
            stop: stop.clone(),
            network: false,
            thread: std::thread::current().id(),
        })));
        assert!(check(&context, None).is_ok());
        assert!(check(&context, Some("example.com"))
            .unwrap_err()
            .contains("unavailable"));
        let other = context.clone();
        assert!(std::thread::spawn(move || check(&other, None))
            .join()
            .unwrap()
            .unwrap_err()
            .contains("originating"));
        stop.store(true, Ordering::SeqCst);
        assert_eq!(check(&context, None).unwrap_err(), "stopped");
    }

    #[test]
    fn native_socket_policy_handles_allow_overrides_and_ipv6() {
        let policy = Policy {
            enabled: true,
            list: Arc::new(BlockList::from_domains(["tracker.example", "::1"])),
            extra: Arc::new(HashSet::new()),
            allow: Arc::new(Vec::new()),
        };
        let context = Mutex::new(Some(Context {
            policy,
            stop: Arc::new(AtomicBool::new(false)),
            network: true,
            thread: std::thread::current().id(),
        }));
        assert!(check(&context, Some("cdn.tracker.example"))
            .unwrap_err()
            .contains("blocked"));
        assert!(check(&context, Some("::1"))
            .unwrap_err()
            .contains("blocked"));
        assert!(check(&context, Some("bad@example.com")).is_err());
        context.lock().unwrap().as_mut().unwrap().policy.allow =
            Arc::new(vec!["tracker.example".into()]);
        assert!(check(&context, Some("cdn.tracker.example")).is_ok());
    }

    #[test]
    fn replacement_bytes_respect_the_original_content_type_charset() {
        let mut host = DomHost::from_html(
            Url::parse("https://example.com/article").unwrap(),
            "",
            Arc::new(OfflineLoader),
            Policy::disabled(),
            Arc::new(AtomicBool::new(false)),
        );
        host.apply_upstream_state(&json!({"replacement_bytes": [60,112,62,99,97,102,233,60,47,112,62], "content_type": "text/html; charset=iso-8859-1"})).unwrap();
        assert_eq!(host.replacement.as_deref(), Some("<p>café</p>"));
        assert_eq!(
            host.replacement_type.as_deref(),
            Some("text/html; charset=iso-8859-1")
        );
    }

    #[test]
    fn google_request_identity_keeps_the_browser_default_and_consent_headers() {
        let pack = ScriptPack::bundled();
        for url in [
            "https://www.google.com/",
            "https://www.google.co.uk/search?q=cyberdog",
        ] {
            let mut host = DomHost::from_html(
                Url::parse(url).unwrap(),
                "",
                Arc::new(OfflineLoader),
                Policy::disabled(),
                Arc::new(AtomicBool::new(false)),
            );
            let (_, errors) = pack.run(&mut host, Phase::Request);
            assert!(errors.is_empty(), "{url}: {errors:?}");
            let agent = host
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
                .unwrap();
            assert_eq!(agent.1, crate::net::DEFAULT_USER_AGENT);
            let cookies = host
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                .unwrap();
            assert!(cookies.1.contains("CONSENT=PENDING+987"));
            assert!(cookies.1.contains("SOCS=CAESHAgBEhIaAB"));
        }
    }

    #[test]
    fn google_identity_exception_is_exact_and_preserves_custom_agents() {
        for (url, original, expected) in [
            (
                "https://www.google.com/",
                LEGACY_GOOGLE_USER_AGENT,
                crate::net::DEFAULT_USER_AGENT,
            ),
            (
                "https://www.google.com/",
                "CommunityBrowser/2.0",
                "CommunityBrowser/2.0",
            ),
            (
                "https://google.com.evil.invalid/",
                LEGACY_GOOGLE_USER_AGENT,
                LEGACY_GOOGLE_USER_AGENT,
            ),
            (
                "https://example.com/",
                LEGACY_GOOGLE_USER_AGENT,
                LEGACY_GOOGLE_USER_AGENT,
            ),
        ] {
            let host = DomHost::from_html(
                Url::parse(url).unwrap(),
                "",
                Arc::new(OfflineLoader),
                Policy::disabled(),
                Arc::new(AtomicBool::new(false)),
            );
            let mut output =
                json!({"headers":[["uSeR-aGeNt", original],["X-Community", "preserved"]]});
            preserve_google_browser_identity(&host, &mut output);
            assert_eq!(output["headers"][0][1], expected, "{url}");
            assert_eq!(output["headers"][1], json!(["X-Community", "preserved"]));
        }
        let mut host = DomHost::from_html(
            Url::parse("https://www.google.com/").unwrap(),
            "",
            Arc::new(OfflineLoader),
            Policy::disabled(),
            Arc::new(AtomicBool::new(false)),
        );
        host.headers
            .push(("User-Agent".into(), "ChosenBrowser/1".into()));
        let mut output = json!({"headers":[["User-Agent",LEGACY_GOOGLE_USER_AGENT]]});
        preserve_google_browser_identity(&host, &mut output);
        assert_eq!(output["headers"][0][1], "ChosenBrowser/1");
    }

    #[test]
    fn google_wire_headers_redirect_and_link_cleanup_work_together() {
        struct GoogleFixture {
            requests: Mutex<Vec<(String, Vec<(String, String)>)>>,
        }
        impl crate::net::Loader for GoogleFixture {
            fn load(
                &self,
                request: &crate::net::FetchRequest<'_>,
            ) -> Result<crate::net::Fetched, crate::Error> {
                self.requests
                    .lock()
                    .unwrap()
                    .push((request.url.to_string(), request.headers.to_vec()));
                let body = if request.url.path() == "/" {
                    "<html><head><meta http-equiv=refresh content='0;url=/search?q=cyberdog'></head><body>Redirecting</body></html>"
                } else {
                    "<html><head><title>Google results</title></head><body><a href='/url?q=https%3A%2F%2Fexample.com%2Fanswer&sa=U'>Answer</a></body></html>"
                };
                Ok(crate::net::Fetched {
                    url: request.url.clone(),
                    status: 200,
                    content_type: "text/html".into(),
                    headers: Vec::new(),
                    body: body.into(),
                    textual: true,
                })
            }
        }
        let fixture = Arc::new(GoogleFixture {
            requests: Mutex::new(Vec::new()),
        });
        let loader: Arc<dyn crate::net::Loader> = fixture.clone();
        let page = crate::engine::browse(
            Url::parse("http://www.google.com/").unwrap(),
            &ScriptPack::bundled(),
            &Policy::disabled(),
            &loader,
            &Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(page.url, "https://www.google.com/search?q=cyberdog");
        assert!(page.errors.is_empty(), "{:?}", page.errors);
        assert_eq!(page.title, "Google results");
        assert!(
            page.html.contains("href=\"https://example.com/answer\""),
            "{}",
            page.html
        );
        let requests = fixture.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for (url, headers) in requests.iter() {
            assert!(url.starts_with("https://www.google.com/"));
            assert!(
                headers
                    .iter()
                    .any(|(name, value)| name.eq_ignore_ascii_case("user-agent")
                        && value == crate::net::DEFAULT_USER_AGENT),
                "{headers:?}"
            );
            assert!(
                !headers.iter().any(|(_, value)| value.contains("Lynx/")),
                "{headers:?}"
            );
            assert!(
                headers
                    .iter()
                    .any(|(name, value)| name.eq_ignore_ascii_case("cookie")
                        && value.contains("CONSENT=PENDING+987")
                        && value.contains("SOCS=CAESHAgBEhIaAB")),
                "{headers:?}"
            );
        }
    }

    #[test]
    fn portable_profile_entry_runs_in_the_real_browsing_pipeline() {
        let profile =
            std::env::temp_dir().join(format!("cyberdog-portable-profile-{}", std::process::id()));
        let directory = profile.join("scripts/site/com/ex/example.com");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("entry.fix"),
            r#"
use "classes";
import "util/common";
function handle_request(request: Request) {
    request.set_header("X-Compatible", "FixProxy and CyberDog");
}
function adjust_document(request: Request, document: Element) {
    var headers = request.get_headers();
    var note = Element::create("p", {"id": "portable"});
    note.set_text(headers{"X-Fixture"}[0]);
    document.query("body").append_child(note);
}
"#,
        )
        .unwrap();
        let pack = ScriptPack::load(&profile);
        assert_eq!(pack.info().len(), 390);
        let mut host = DomHost::from_html(
            Url::parse("https://example.com/article").unwrap(),
            "<html><body>Article</body></html>",
            Arc::new(OfflineLoader),
            Policy::disabled(),
            Arc::new(AtomicBool::new(false)),
        );
        let (_, errors) = pack.run(&mut host, Phase::Request);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(
            host.headers,
            [("X-Compatible".into(), "FixProxy and CyberDog".into())]
        );
        host.set_response_headers(&[(
            "x-fixture".into(),
            "Header reached the portable script".into(),
        )]);
        let (_, errors) = pack.run(&mut host, Phase::Document);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(host
            .serialize()
            .contains("<p id=\"portable\">Header reached the portable script</p>"));
        drop(pack);
        let _ = std::fs::remove_dir_all(profile);
    }
}
