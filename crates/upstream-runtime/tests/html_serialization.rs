//! The native DOM must round-trip HTML raw-text and RCDATA differently.
//! In particular, entity-escaping inline CSS breaks background image URLs.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cyberdog_upstream_runtime::Runtime;
use serde_json::{json, Value};

static NEXT: AtomicU64 = AtomicU64::new(1);
struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cyberdog-html-serialization-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(path.join("scripts/fixtures")).unwrap();
        std::fs::write(
            path.join("scripts/fixtures/noop.fix"),
            "use \"classes\";\nimport \"util/common\";\nfunction adjust_document(request: Request, document: Element) {}\n",
        )
        .unwrap();
        Self(path)
    }
    fn runtime(&self) -> Runtime {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut runtime = Runtime::new(
            &root.join("assets/upstream/fixbrowser-0.4"),
            &root.join("assets/scripts"),
            &self.0,
        )
        .unwrap();
        runtime
            .register_callback("cyberdog_network_check#0", |_| Ok(String::new()))
            .unwrap();
        runtime
            .register_callback("cyberdog_approve_host#1", |host| {
                Err(format!("serialization fixture cannot fetch {host}"))
            })
            .unwrap();
        runtime
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(runtime: &mut Runtime, function: &str, html: &str) -> String {
    let input = json!({
        "url": "https://serialization.example/article",
        "module": "fixtures/noop", "hook": "adjust_document", "html": html,
    });
    let result = runtime
        .run_json("cyberdog/runner", function, &input.to_string())
        .unwrap_or_else(|error| panic!("{error}\n{}", runtime.take_logs()));
    let output: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(output["errors"], json!([]), "{output:#}");
    output["html"].as_str().unwrap().to_owned()
}

#[test]
fn inline_css_and_javascript_keep_literal_raw_text_after_dispatch() {
    let profile = Profile::new();
    let mut runtime = profile.runtime();
    let css =
        r#".hero > picture { background-image: url("/images/hero.jpg?width=2&quality=90"); }"#;
    let js = r#"if (1 < 2 && 3 > 2) { window.label = "A&B"; }"#;
    let input = format!(
        "<!doctype html><html><head><style>{css}</style><script>{js}</script></head><body><p>Text</p></body></html>"
    );
    // Cover both automatic dispatch and explicitly executed community hooks.
    for function in ["document#1", "execute#1"] {
        let html = run(&mut runtime, function, &input);
        assert!(html.contains(&format!("<style>{css}</style>")), "{html}");
        assert!(html.contains(&format!("<script>{js}</script>")), "{html}");
        assert!(!html.contains("&quot;/images/hero"), "{html}");
    }
}

#[test]
fn ordinary_text_attributes_and_rcdata_remain_escaped_once() {
    let profile = Profile::new();
    let mut runtime = profile.runtime();
    let input = r#"<!doctype html><html><head><title>A &lt; B &amp; C</title></head><body><p title="A &amp; B &quot;quoted&quot;">&lt;img src=x&gt; &amp; literal</p><textarea>&lt;picture&gt;A &amp; B&lt;/picture&gt;</textarea></body></html>"#;
    for function in ["document#1", "execute#1"] {
        let html = run(&mut runtime, function, input);
        assert!(html.contains("<title>A &lt; B &amp; C</title>"), "{html}");
        assert!(html.contains("&lt;img src=x&gt; &amp; literal"), "{html}");
        assert!(
            html.contains("<textarea>&lt;picture&gt;A &amp; B&lt;/picture&gt;</textarea>"),
            "{html}"
        );
        assert!(
            html.contains(r#"title="A &amp; B &quot;quoted&quot;""#),
            "{html}"
        );
        assert!(!html.contains("&amp;lt;"), "{html}");
        assert!(!html.contains("<img src=x>"), "{html}");
    }
}

#[test]
fn legacy_raw_text_elements_preserve_their_contents() {
    let profile = Profile::new();
    let mut runtime = profile.runtime();
    for tag in ["xmp", "iframe", "noembed", "noframes", "plaintext"] {
        let content = r#"A < B && value > 1 "quoted""#;
        let input = if tag == "plaintext" {
            format!("<!doctype html><html><body><{tag}>{content}")
        } else {
            format!("<!doctype html><html><body><{tag}>{content}</{tag}></body></html>")
        };
        let html = run(&mut runtime, "execute#1", &input);
        assert!(html.contains(&format!("<{tag}>{content}")), "{html}");
    }
}
