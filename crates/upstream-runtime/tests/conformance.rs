//! Behavioral fixtures for the actual upstream interpreter and FixProxy host.
//! No fixture below fetches a remote page.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cyberdog_upstream_runtime::Runtime;
use serde_json::{json, Value};

static NEXT: AtomicU64 = AtomicU64::new(1);

struct Profile(PathBuf);
impl Profile {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "cyberdog-upstream-conformance-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(path.join("scripts/fixtures")).unwrap();
        Self(path)
    }
    fn fixture(&self, name: &str, source: &str) {
        std::fs::write(
            self.0.join("scripts/fixtures").join(format!("{name}.fix")),
            source,
        )
        .unwrap();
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
        // These fixtures are intentionally offline. Any unexpected network request
        // must fail before DNS or a connection, rather than mask an accidental fetch.
        runtime
            .register_callback("cyberdog_approve_host#1", |host| {
                Err(format!("offline conformance fixture cannot fetch {host}"))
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

fn call(runtime: &mut Runtime, function: &str, input: Value) -> Value {
    let result = runtime
        .run_json("cyberdog/runner", function, &input.to_string())
        .unwrap_or_else(|error| panic!("{function}: {error}\n{}", runtime.take_logs()));
    serde_json::from_str(&result)
        .unwrap_or_else(|error| panic!("invalid runner JSON: {error}\n{result}"))
}
fn no_errors(output: &Value, runtime: &mut Runtime) {
    assert_eq!(
        output["errors"],
        json!([]),
        "{output:#}\n{}",
        runtime.take_logs()
    );
    let logs = runtime.take_logs();
    assert!(!logs.contains("site script error"), "{logs}");
}

#[test]
fn all_385_unmodified_official_fixscript_modules_compile() {
    let profile = Profile::new("corpus");
    let mut runtime = profile.runtime();
    runtime.set_time_limit_ms(120_000);
    let manifest: Value =
        serde_json::from_str(include_str!("../../../assets/upstream/manifest.json")).unwrap();
    let modules: Vec<_> = manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|file| {
            file["destination"]
                .as_str()?
                .strip_prefix("assets/scripts/")?
                .strip_suffix(".fix")
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(modules.len(), 385);
    let output = call(&mut runtime, "check#1", json!({"modules":modules}));
    assert_eq!(
        output["errors"],
        json!([]),
        "{output:#}\n{}",
        runtime.take_logs()
    );
    assert_eq!(output["checked"].as_array().unwrap().len(), 385);
}

#[test]
fn individual_missing_modules_are_not_counted_as_compiled() {
    let profile = Profile::new("missing-module");
    let mut runtime = profile.runtime();
    let output = call(
        &mut runtime,
        "check#1",
        json!({
            "modules": ["dispatch", "missing/not_there"]
        }),
    );
    assert_eq!(output["checked"], json!(["dispatch"]));
    assert_eq!(output["errors"].as_array().unwrap().len(), 1);
    assert_eq!(output["errors"][0]["module"], "missing/not_there");
    assert!(output["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("not found"));
}

#[test]
fn unmodified_reddit_request_and_document_dispatch_match_fixproxy() {
    let profile = Profile::new("dispatch");
    let mut runtime = profile.runtime();
    let output = call(
        &mut runtime,
        "request#1",
        json!({"url":"https://www.reddit.com/r/rust/"}),
    );
    no_errors(&output, &mut runtime);
    assert_eq!(output["redirect"], "https://old.reddit.com/r/rust/");

    let output = call(
        &mut runtime,
        "document#1",
        json!({
            "url":"https://article.example/news/amp",
            "html":"<!doctype html><html amp><head><link rel='canonical' href='/news/article'></head><body><h1>Article</h1></body></html>"
        }),
    );
    no_errors(&output, &mut runtime);
    assert_eq!(output["redirect"], "https://article.example/news/article");

    let output = call(
        &mut runtime,
        "document#1",
        json!({
            "url":"https://article.example/news/article",
            "html":"<!doctype html><html><head><title>Article</title></head><body class='ng-cloak'><h1>Article</h1></body></html>"
        }),
    );
    no_errors(&output, &mut runtime);
    assert!(!output["html"].as_str().unwrap().contains("ng-cloak"));

    let output = call(
        &mut runtime,
        "document#1",
        json!({
            "url":"https://blog.example/article",
            "html":"<!doctype html><html><head><link rel='stylesheet' href='https://static.wp.com/style.css'></head><body>Article</body></html>"
        }),
    );
    no_errors(&output, &mut runtime);
    assert_eq!(output["same_domains"], json!(["wp.com", "wordpress.com"]));
}

const COMMUNITY: &str = r#"
use "classes";
import "util/common";
import "util/crypto";
import "util/string";
import "util/json";

function handle_request(request: Request)
{
    var address = URL::create(request.get_url());
    address.set_param("interop", "yes");
    request.set_header("X-Fixture-URL", address.to_string());
    var digest = sha256("abc".to_utf8());
    if (digest.length != 32 || digest[0] != 0xBA || digest[31] != 0xAD) throw error("SHA256 mismatch");
    request.set_header("X-Fixture-Hash", "verified");
    if (Time::get().to_string().length == 0) throw error("clock failure");
    var monotonic = Time::get_monotonic();
    var template = resource_get_string("dispatch/peertube/videos.tpl");
    if (!template.contains("${title}")) throw error("resource template missing");
    request.set_header("X-Fixture-Resource", "verified");
    DataStore::set("interop.example", ["fixture"], {"value": "persisted"}, 3600);
    var stored = DataStore::get("interop.example", ["fixture"]);
    request.set_header("X-Fixture-Store", stored.get("value").as_string());
}

function adjust_document(request: Request, document: Element)
{
    var body = document.query("body");
    var item = Element::create("p", {"id": "result", "class": "before"});
    item.set_text("Interoperable");
    body.append_child(item);
    item.remove_class("before");
    var span = Element::create("span");
    span.set_text(" insertion");
    item.append_child(span);
    if (span.get_parent() != item || item.get_children_count() != 2) throw error("DOM relation mismatch");
    document.query("div.remove").remove();
    if (document.query_all("p#result").length != 1) throw error("query mismatch");
    if (document.query_all("p[id/* a comma, within a CSS comment */='result']").length != 1) throw error("CSS comment selector changed");
    var target = URL::create("https://example.com/base/").merge(URL::create("../next?p=1"));
    item.set_attr("data-target", target.to_string());
    item.set_attr("data-list", "a,b");
    if (document.query_all("p[data-list='a,b',id]").length != 1) throw error("legacy attribute selector mismatch");
    if (document.query_all("h1, p#result").length != 2) throw error("selector group mismatch");
    var multiquery = ElementMultiquery::create();
    multiquery.add("p[id='result',data-list]", "marker");
    var matched = multiquery.match_all(document);
    if (matched.length != 1 || matched[0] != "marker") throw error("multiquery mismatch");
    request.add_same_domain("assets.interop.example");
}
"#;

#[test]
fn community_classes_dom_url_crypto_resources_time_and_datastore_work_unchanged() {
    let profile = Profile::new("community");
    profile.fixture("community", COMMUNITY);
    {
        let mut runtime = profile.runtime();
        let output = call(
            &mut runtime,
            "execute#1",
            json!({
                "module":"fixtures/community", "hook":"handle_request",
                "url":"https://interop.example/page?a=1"
            }),
        );
        no_errors(&output, &mut runtime);
        let headers = output["headers"].as_array().unwrap();
        assert!(headers
            .iter()
            .any(|pair| pair == &json!(["X-Fixture-Hash", "verified"])));
        assert!(headers
            .iter()
            .any(|pair| pair == &json!(["X-Fixture-Resource", "verified"])));
        assert!(headers
            .iter()
            .any(|pair| pair == &json!(["X-Fixture-Store", "persisted"])));
        let changed_url = headers
            .iter()
            .find(|pair| pair[0] == "X-Fixture-URL")
            .unwrap()[1]
            .as_str()
            .unwrap();
        assert!(changed_url.contains("interop=yes"), "{changed_url}");

        let output = call(
            &mut runtime,
            "execute#1",
            json!({
                "module":"fixtures/community", "hook":"adjust_document",
                "url":"https://interop.example/page", "html":"<html><body><div class='remove'>Gone</div><h1>Original</h1></body></html>"
            }),
        );
        no_errors(&output, &mut runtime);
        let html = output["html"].as_str().unwrap();
        assert!(
            html.contains("Interoperable<span> insertion</span>"),
            "{html}"
        );
        assert!(
            html.contains("data-target=\"https://example.com/next?p=1\""),
            "{html}"
        );
        assert!(!html.contains("Gone"), "{html}");
        assert_eq!(output["same_domains"], json!(["assets.interop.example"]));
    }
    assert!(profile.0.join("upstream/store.json").exists());
    // A fresh heap must observe the persisted upstream store, not just an in-memory cache.
    profile.fixture(
        "read_store",
        r#"
use "classes";
import "util/common";
import "util/json";
function handle_request(request: Request) {
    var value = DataStore::get("interop.example", ["fixture"]);
    request.set_header("X-Persisted", value.get("value").as_string());
}
"#,
    );
    let mut runtime = profile.runtime();
    let output = call(
        &mut runtime,
        "execute#1",
        json!({"module":"fixtures/read_store","hook":"handle_request","url":"https://interop.example/"}),
    );
    no_errors(&output, &mut runtime);
    assert_eq!(output["headers"], json!([["X-Persisted", "persisted"]]));
}

#[test]
fn invalid_phase_operations_and_missing_fixture_entrypoints_are_reported() {
    let profile = Profile::new("errors");
    profile.fixture("bad_phase", r#"
use "classes";
import "util/common";
function adjust_document(request: Request, document: Element) { request.set_header("Not-Allowed", "value"); }
"#);
    let mut runtime = profile.runtime();
    let output = call(
        &mut runtime,
        "execute#1",
        json!({"module":"fixtures/bad_phase","url":"https://fixture.example/","html":"<p>Hello</p>"}),
    );
    assert!(
        output["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|error| error.as_str().unwrap().contains("not allowed")),
        "{output:#}"
    );
    let output = call(
        &mut runtime,
        "execute#1",
        json!({"module":"fixtures/bad_phase","hook":"handle_request","url":"https://fixture.example/"}),
    );
    assert!(output["errors"][0]
        .as_str()
        .unwrap()
        .contains("missing entrypoint"));
}

#[test]
fn nested_site_script_infinite_loop_is_bounded() {
    let profile = Profile::new("nested-timeout");
    profile.fixture(
        "infinite",
        r#"
use "classes";
import "util/common";
function handle_request(request: Request) { log("entered-infinite-fixture"); while (true) {} }
"#,
    );
    let mut runtime = profile.runtime();
    // Warm the runner/class host before measuring evaluation cancellation.
    let _ = call(
        &mut runtime,
        "request#1",
        json!({"url":"https://fixture.example/"}),
    );
    runtime.set_time_limit_ms(500);
    let started = Instant::now();
    let output = runtime.run_json("cyberdog/runner", "execute#1", &json!({"module":"fixtures/infinite","hook":"handle_request","url":"https://fixture.example/"}).to_string());
    match output {
        Err(error) => assert!(
            error.contains("time") || error.contains("interrupt") || error.contains("limit"),
            "{error}"
        ),
        Ok(output) => {
            let output: Value = serde_json::from_str(&output).unwrap();
            assert!(
                !output["errors"].as_array().unwrap().is_empty(),
                "{output:#}"
            );
        }
    }
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(
        runtime.take_logs().contains("entered-infinite-fixture"),
        "fixture must reach its loop before the deadline"
    );
}
