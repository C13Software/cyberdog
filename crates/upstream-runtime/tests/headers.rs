//! Native HTTP header spelling must match the upstream typed Request API.
//! reqwest supplies lowercase names, whereas official handlers use Title-Case.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cyberdog_upstream_runtime::Runtime;
use serde_json::{json, Value};

static NEXT: AtomicU64 = AtomicU64::new(1);
struct Profile(PathBuf);
impl Profile {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "cyberdog-header-case-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir_all(path.join("scripts/fixtures")).unwrap();
        Self(path)
    }
}
impl Drop for Profile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn lowercase_http_headers_keep_typed_case_and_duplicate_cookie_values() {
    let profile = Profile::new();
    std::fs::write(
        profile.0.join("scripts/fixtures/headers.fix"),
        r#"
use "classes";
import "util/common";
function adjust_document(request: Request, document: Element)
{
    var headers = request.get_headers();
    var cookies = headers.get("Set-Cookie", null);
    if (!cookies || cookies.length != 2) throw error("duplicate Set-Cookie values were lost");
    if (cookies[0] != "first=1" || cookies[1] != "second=2") throw error("cookie order changed");
    var mitigated = headers.get("Cf-Mitigated", null);
    if (!mitigated || mitigated[0] != "challenge") throw error("Cf-Mitigated case was lost");
    var marker = Element::create("p", {"id": "header-result"});
    marker.set_text(cookies[0]+" | "+cookies[1]+" | "+mitigated[0]);
    document.query("body").append_child(marker);
}
"#,
    )
    .unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut runtime = Runtime::new(
        &root.join("assets/upstream/fixbrowser-0.4"),
        &root.join("assets/scripts"),
        &profile.0,
    )
    .unwrap();
    runtime
        .register_callback("cyberdog_network_check#0", |_| Ok(String::new()))
        .unwrap();
    runtime
        .register_callback("cyberdog_approve_host#1", |host| {
            Err(format!("unexpected network access to {host}"))
        })
        .unwrap();
    let input = json!({
        "module":"fixtures/headers", "hook":"adjust_document",
        "url":"https://headers.example/article", "html":"<html><body>Article</body></html>",
        "headers": {"set-cookie":["first=1","second=2"], "cf-mitigated":["challenge"]},
    });
    let output = runtime
        .run_json("cyberdog/runner", "execute#1", &input.to_string())
        .unwrap_or_else(|error| panic!("{error}\n{}", runtime.take_logs()));
    let output: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(
        output["errors"],
        json!([]),
        "{output:#}\n{}",
        runtime.take_logs()
    );
    assert!(
        output["html"]
            .as_str()
            .unwrap()
            .contains("first=1 | second=2 | challenge"),
        "{output:#}"
    );
}
