//! Real DOM/JavaScript integration checks. Run explicitly on machines with an
//! OpenGL software adapter:
//! cargo test -p cyberdog --test interaction_worker -- --ignored --test-threads=1

use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cyberdog_core::interaction_js::{
    InteractionPolicy, InteractionWorkerInput, InteractionWorkerOutput,
};

const BINARY: &str = env!("CARGO_BIN_EXE_cyberdog");
const HOST_SOURCE: &str = include_str!("../src/shell/interaction.rs");

fn monitor() -> &'static str {
    let prefix = "const MONITOR_JS: &str = r#\"";
    HOST_SOURCE
        .split_once(prefix)
        .expect("production action monitor")
        .1
        .split_once("\"#;")
        .unwrap()
        .0
}
struct Workspace(PathBuf);
impl Workspace {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let path = std::env::temp_dir().join(format!(
            "cyberdog-js-e2e-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Worker {
    child: Child,
    lease: Option<ChildStdin>,
    result: PathBuf,
}
impl Worker {
    fn start(workspace: &Workspace, body: &str, script: &str, timeout_ms: u64) -> Self {
        let result = workspace.0.join("result.json");
        let document=format!("<!doctype html><html><head><script>{}</script></head><body>{body}{script}</body></html>",monitor());
        let input = InteractionWorkerInput {
            url: url::Url::from_file_path(workspace.0.join("fixture.html"))
                .unwrap()
                .to_string(),
            html: document,
            target_selector: "#go".into(),
            viewport_width: 900,
            viewport_height: 600,
            timeout_ms,
            policy: InteractionPolicy {
                enabled: false,
                allow: Vec::new(),
                deny: Vec::new(),
            },
        };
        let mut child = Command::new(BINARY)
            .arg("--interaction-worker")
            .env("CYBERDOG_INTERACTION_OUTPUT", &result)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lease = child.stdin.take().unwrap();
        lease
            .write_all(input.to_json().unwrap().as_bytes())
            .unwrap();
        lease.write_all(b"\n").unwrap();
        lease.flush().unwrap();
        Self {
            child,
            lease: Some(lease),
            result,
        }
    }
    fn wait(&mut self, timeout: Duration) -> Result<std::process::ExitStatus, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().map_err(|e| e.to_string())? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err("Renderer did not stop before its test deadline".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn result(&mut self) -> InteractionWorkerOutput {
        let status = self.wait(Duration::from_secs(5)).unwrap();
        let mut stderr = String::new();
        self.child
            .stderr
            .as_mut()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(status.success(), "worker failed: {stderr}");
        InteractionWorkerOutput::from_json(
            &fs::read_to_string(&self.result).expect("worker result"),
        )
        .unwrap()
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.lease.take();
    }
}
fn action(body: &str, script: &str, external: Option<&str>) -> InteractionWorkerOutput {
    let workspace = Workspace::new();
    let script = if let Some(source) = external {
        let file = workspace.0.join("listener.js");
        fs::write(&file, source).unwrap();
        format!(
            "{script}<script src=\"{}\"></script>",
            url::Url::from_file_path(file).unwrap()
        )
    } else {
        script.to_owned()
    };
    Worker::start(&workspace, body, &script, 2500).result()
}
fn static_result(output: &InteractionWorkerOutput, text: &str) {
    assert!(output.error.is_none(), "{:?}", output.error);
    let html = output.html.as_deref().expect("static HTML result");
    assert!(html.contains(text), "{html}");
    assert!(!html.to_ascii_lowercase().contains("<script"));
    assert!(!html.to_ascii_lowercase().contains("onclick="));
}

#[test]
#[ignore = "requires an OpenGL software adapter"]
fn cleaned_apple_fallback_images_load_and_inline_css_still_applies_in_servo() {
    let workspace = Workspace::new();
    let image = workspace.0.join("image.png");
    fs::write(
        &image,
        include_bytes!("../../../assets/images/windows/icon-24.png"),
    )
    .unwrap();
    let image_url = url::Url::from_file_path(image).unwrap();
    let source = format!(
        r#"<!doctype html><html><head><title>Apple image fixture</title>
<style>#image-holder > picture > img {{ width:23px; height:19px; background-image:url("{image_url}?size=large&scale=2"); }}</style>
</head><body><figure id="image-holder"><noscript><picture>
<source srcset="{image_url}" media="(min-width:0px)"><img id="hero" src="{image_url}" alt="Test &amp; image">
</picture></noscript></figure><button id="go">Inspect image</button><p id="result">before</p></body></html>"#
    );
    let page =
        cyberdog_core::rewrite_html(&source, "https://www.apple.com/apple-vision-pro/").unwrap();
    assert!(page.errors.is_empty(), "{:?}", page.errors);
    let inspect = r#"<script>document.getElementById('go').onclick=()=>{
const image=document.getElementById('hero'),style=getComputedStyle(image);
document.getElementById('result').textContent=JSON.stringify({loaded:image.complete&&image.naturalWidth>0,width:style.width,height:style.height,url:style.backgroundImage.includes('?size=large&scale=2'),alt:image.alt});
};</script>"#;
    let output = Worker::start(&workspace, &page.html, inspect, 2500).result();
    static_result(&output, "loaded");
    let document = scraper::Html::parse_document(output.html.as_deref().unwrap());
    let result = document
        .select(&scraper::Selector::parse("#result").unwrap())
        .next()
        .unwrap()
        .text()
        .collect::<String>();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["loaded"], true, "{result}");
    assert_eq!(result["width"], "23px", "{result}");
    assert_eq!(result["height"], "19px", "{result}");
    assert_eq!(result["url"], true, "{result}");
    assert_eq!(result["alt"], "Test & image", "{result}");
}

#[test]
#[ignore = "requires an OpenGL software adapter"]
fn scrollbar_probe_reads_actual_servo_document_extents_and_scroll_offsets() {
    let query = include_str!("../src/shell/scrollbars.rs")
        .split_once("const METRICS_SCRIPT: &str = r#\"")
        .unwrap()
        .1
        .split_once("\"#;")
        .unwrap()
        .0;
    for (direction, x) in [("ltr", 200.0), ("rtl", 200.0)] {
        let script = format!(
            r#"<script>document.getElementById('go').onclick=()=>{{
window.scrollTo({x},900);setTimeout(()=>{{const metrics={query};
document.getElementById('result').textContent=JSON.stringify(metrics);}},80);}};</script>"#
        );
        let body = format!("<style>html{{direction:{direction}}}</style><button id='go' style='position:fixed;top:4px;left:4px'>Inspect scroll</button><p id='result'>before</p><div style='width:1800px;height:3600px'>Long wide page</div>");
        let output = action(&body, &script, None);
        assert!(output.error.is_none(), "{:?}", output.error);
        let document = scraper::Html::parse_document(output.html.as_deref().unwrap());
        let result = document
            .select(&scraper::Selector::parse("#result").unwrap())
            .next()
            .unwrap()
            .text()
            .collect::<String>();
        let metrics: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(metrics["x"], x, "{metrics}");
        assert_eq!(metrics["y"], 900.0, "{metrics}");
        assert_eq!(metrics["width"], 900.0, "{metrics}");
        assert_eq!(metrics["height"], 600.0, "{metrics}");
        assert!(
            metrics["scrollWidth"].as_f64().unwrap() >= 1800.0,
            "{metrics}"
        );
        assert!(
            metrics["scrollHeight"].as_f64().unwrap() >= 3600.0,
            "{metrics}"
        );
    }
}

#[test]
#[ignore = "requires an OpenGL software adapter"]
fn inline_click_updates_real_dom_and_discards_scripts() {
    let result=action("<button id=\"go\" onclick=\"document.getElementById('result').textContent='next part'\">Next</button><p id=\"result\">before</p>","",None);
    static_result(&result, ">next part</p>");
}
#[test]
#[ignore = "requires an OpenGL software adapter"]
fn external_script_listener_loads_in_the_disposable_worker() {
    let result=action("<button id=\"go\">Next</button><p id=\"result\">before</p>","",Some("document.getElementById('go').addEventListener('click',()=>{document.getElementById('result').textContent='external listener';});"));
    static_result(&result, ">external listener</p>");
}
#[test]
#[ignore = "requires an OpenGL software adapter"]
fn asynchronous_click_waits_for_dom_settlement() {
    let result=action("<button id=\"go\">Next</button><p id=\"result\">before</p>","<script>document.getElementById('go').addEventListener('click',()=>setTimeout(()=>{document.getElementById('result').textContent='async finished';},80));</script>",None);
    static_result(&result, ">async finished</p>");
}
#[test]
#[ignore = "requires an OpenGL software adapter"]
fn click_navigation_returns_an_address_without_fetching_next_page() {
    let result = action(
        "<button id=\"go\" onclick=\"location.href='https://example.invalid/next'\">Next</button>",
        "",
        None,
    );
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(
        result.navigation.as_deref(),
        Some("https://example.invalid/next")
    );
    assert!(result.html.is_none());
}
#[test]
#[ignore = "requires an OpenGL software adapter"]
fn an_exception_does_not_leave_a_context_for_the_next_action() {
    let failed = action(
        "<button id=\"go\" onclick=\"throw new Error('gesture boom')\">Next</button>",
        "",
        None,
    );
    assert!(failed.error.unwrap().contains("gesture boom"));
    assert!(failed.html.is_none());
    let fresh=action("<button id=\"go\">Next</button><p id=\"result\">before</p>","<script>if(globalThis.priorAction)throw new Error('leaked realm');globalThis.priorAction=true;document.getElementById('go').onclick=()=>{document.getElementById('result').textContent='fresh realm';};</script>",None);
    static_result(&fresh, ">fresh realm</p>");
}
#[test]
#[ignore = "requires an OpenGL software adapter"]
fn parent_disappearance_terminates_even_an_infinite_script() {
    let workspace = Workspace::new();
    let mut worker = Worker::start(
        &workspace,
        "<button id=\"go\">Next</button>",
        "<script>while(true){}</script>",
        2500,
    );
    std::thread::sleep(Duration::from_millis(200));
    let started = Instant::now();
    drop(worker.lease.take());
    let status = worker.wait(Duration::from_secs(2)).unwrap();
    assert!(!status.success());
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
#[ignore = "requires an OpenGL software adapter"]
fn a_scripted_link_can_prevent_its_native_navigation() {
    let output = action(
        "<a id=\"go\" href=\"https://example.invalid/wrong\" onclick=\"event.preventDefault();document.getElementById('result').textContent='handled link'\">Next</a><p id=\"result\">before</p>",
        "", None,
    );
    static_result(&output, ">handled link</p>");
    assert!(output.navigation.is_none());
}
#[test]
#[ignore = "requires an OpenGL software adapter"]
fn hidden_disabled_and_covered_targets_are_not_replayed() {
    for script in [
        "<script>document.getElementById('go').style.display='none';</script>",
        "<script>document.getElementById('go').disabled=true;</script>",
        "<script>const overlay=document.createElement('button');overlay.style.cssText='position:fixed;inset:0;z-index:99999';overlay.onclick=()=>location.href='https://example.invalid/wrong';document.body.appendChild(overlay);</script>",
    ] {
        let output = action("<button id=\"go\" onclick=\"document.body.textContent='wrong click'\">Next</button>", script, None);
        assert!(output.error.is_some(), "unavailable target was replayed");
        assert!(output.html.is_none());
        assert!(output.navigation.is_none());
    }
}
