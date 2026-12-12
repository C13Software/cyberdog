//! Per-request metadata. Never inspect headers, response bodies or arbitrary error text.
use axum::{
    extract::{MatchedPath, Request, State},
    middleware::Next,
    response::Response,
    Extension,
};
use cyberdog_core::{activity_now_ms, activity_site, AgentActivityEntry, AgentActivityLog};
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};

struct Trace {
    log: Arc<AgentActivityLog>,
    entry: Mutex<AgentActivityEntry>,
    began: Instant,
    finished: AtomicBool,
}
#[derive(Clone)]
pub(crate) struct Audit(Arc<Trace>);
pub(crate) type OptionalAudit = Option<Extension<Audit>>;
impl Audit {
    fn update(&self, action: impl FnOnce(&mut AgentActivityEntry)) {
        let mut entry = self.0.entry.lock().unwrap();
        action(&mut entry);
        entry.timestamp_ms = activity_now_ms();
        self.0.log.record(&entry);
    }
    pub(crate) fn describe(&self, operation: &str, args: &Value) {
        self.update(|entry| {
            entry.operation = operation.into();
            if let Some(url) = args["url"].as_str() {
                entry.site = activity_site(url);
            }
            entry.target = if let Some(id) = args["element_id"].as_str() {
                Some(
                    if id.len() <= 16
                        && id
                            .strip_prefix('e')
                            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                    {
                        format!("Element {id}")
                    } else {
                        "Page element".into()
                    },
                )
            } else if let (Some(x), Some(y)) = (args["x"].as_f64(), args["y"].as_f64()) {
                Some(format!("Point {x:.0}, {y:.0}"))
            } else if args.get("selector").is_some() {
                Some("CSS-selected field".into())
            } else if args.get("source").is_some() {
                Some("Script source omitted".into())
            } else {
                None
            };
            if let Some(paths) = args["paths"].as_array() {
                entry.target = Some(format!("{} file(s); names omitted", paths.len()));
            }
            if let Some(enabled) = args["enabled"].as_bool() {
                entry.target = Some(if enabled { "Enabled" } else { "Disabled" }.into());
            }
            if let Some(id) = args["id"].as_u64() {
                entry.target = Some(format!(
                    "{} {id}",
                    if matches!(
                        operation,
                        "cyberdog_activate_tab" | "cyberdog_close_tab" | "Select tab" | "Close tab"
                    ) {
                        "Tab"
                    } else {
                        "Item"
                    }
                ));
            }
            let cleared: Vec<_> = ["cache", "site_data", "history", "background_tabs"]
                .into_iter()
                .filter(|name| args[*name] == true)
                .collect();
            if !cleared.is_empty() {
                entry.target = Some(format!("Clear: {}", cleared.join(", ")));
            }
            if args["allow_submit"] == true {
                entry.target = Some(format!(
                    "{} · submission/reset allowed",
                    entry.target.as_deref().unwrap_or("Page")
                ));
            }
            if args.get("delta_x").is_some() || args.get("delta_y").is_some() {
                entry.target = Some(format!(
                    "Scroll Δx {:.0}, Δy {:.0}",
                    args["delta_x"].as_f64().unwrap_or(0.0),
                    args["delta_y"].as_f64().unwrap_or(0.0)
                ));
            }
            if let Some(key) = args["key"].as_str().filter(|key| {
                [
                    "Tab",
                    "Shift+Tab",
                    "Enter",
                    "Escape",
                    "ArrowUp",
                    "ArrowDown",
                    "ArrowLeft",
                    "ArrowRight",
                    "Home",
                    "End",
                    "PageUp",
                    "PageDown",
                    "Backspace",
                    "Delete",
                    "Space",
                ]
                .contains(key)
            }) {
                entry.target = Some(format!("Key {key}"));
            }
        });
    }
    pub(crate) fn outcome(&self, outcome: &str) {
        self.0.entry.lock().unwrap().outcome = Some(outcome.into());
    }
    fn finish(&self, status: u16) {
        self.0.finished.store(true, Ordering::Relaxed);
        self.update(|entry| {
            entry.phase = "finished".into();
            entry.http_status = Some(status);
            entry.duration_ms = Some(self.0.began.elapsed().as_millis() as u64);
            if entry.outcome.is_none() {
                entry.outcome = Some(
                    match status {
                        401 | 403 => "denied",
                        400..=599 => "error",
                        202 => "accepted",
                        _ => "ok",
                    }
                    .into(),
                );
            }
        });
    }
}
impl Drop for Trace {
    fn drop(&mut self) {
        if !self.finished.load(Ordering::Relaxed) {
            if let Ok(entry) = self.entry.get_mut() {
                entry.timestamp_ms = activity_now_ms();
                entry.phase = "finished".into();
                entry.outcome = Some("interrupted".into());
                entry.duration_ms = Some(self.began.elapsed().as_millis() as u64);
                self.log.record(entry);
            }
        }
    }
}
pub(crate) async fn middleware(
    State(state): State<crate::AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(log) = state.browser.agent_activity_log() else {
        return next.run(request).await;
    };
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("Unmatched endpoint", MatchedPath::as_str);
    let method = match request.method().as_str() {
        "GET" => "GET",
        "POST" => "POST",
        "PUT" => "PUT",
        "DELETE" => "DELETE",
        "PATCH" => "PATCH",
        "HEAD" => "HEAD",
        "OPTIONS" => "OPTIONS",
        _ => "OTHER",
    };
    let (tab, site) = state.browser.agent_activity_context();
    let mut entry = log.entry(
        if route == "/mcp" { "MCP" } else { "HTTP" },
        method,
        route,
        Some(tab),
    );
    entry.site = site;
    log.record(&entry);
    let audit = Audit(Arc::new(Trace {
        log,
        entry: Mutex::new(entry),
        began: Instant::now(),
        finished: AtomicBool::new(false),
    }));
    request.extensions_mut().insert(audit.clone());
    let response = next.run(request).await;
    audit.finish(response.status().as_u16());
    response
}
pub(crate) fn describe(audit: &OptionalAudit, operation: &str, args: &Value) {
    if let Some(Extension(audit)) = audit {
        audit.describe(operation, args);
    }
}
pub(crate) fn describe_mcp(audit: &OptionalAudit, request: &Value) {
    let method = request["method"].as_str().unwrap_or("");
    if method == "tools/call" {
        let name = request["params"]["name"].as_str().unwrap_or("");
        let known = crate::mcp::catalog()["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == name);
        describe(
            audit,
            if known { name } else { "Unknown MCP tool" },
            &request["params"]["arguments"],
        );
    } else {
        describe(
            audit,
            match method {
                "initialize" => "MCP initialize",
                "tools/list" => "MCP tools/list",
                "ping" => "MCP ping",
                "resources/list" => "MCP resources/list",
                "resources/read" => "MCP resources/read",
                "resources/templates/list" => "MCP resources/templates/list",
                "notifications/initialized" => "MCP initialized",
                _ => "Other MCP message",
            },
            &Value::Null,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request as HttpRequest, StatusCode},
    };
    use cyberdog_core::{AgentApiState, AgentReply, Browser};
    use http_body_util::BodyExt;
    use serde_json::json;
    use tower::ServiceExt;

    #[tokio::test]
    async fn logs_http_mcp_denials_and_tool_errors_without_secret_payloads() {
        let dir = std::env::temp_dir().join(format!(
            "cyberdog-audit-{}-{}",
            std::process::id(),
            activity_now_ms()
        ));
        let browser = Browser::open(&dir.join("profile")).unwrap();
        let log = AgentActivityLog::open(&dir.join("logs"), "headless").unwrap();
        browser.set_agent_activity(Ok(log.clone()));
        browser.set_agent_api_state(AgentApiState {
            available: true,
            enabled: true,
            mcp_enabled: true,
            port: 8731,
            ..Default::default()
        });
        browser.set_renderer_available(true);
        browser.set_agent_handler(Some(Arc::new(|task| {
            let reply = if task.request.snapshot_id() == Some(0) {
                Err("private-error-canary".into())
            } else {
                Ok(AgentReply {
                    data: json!({"ok":true}),
                    png: None,
                })
            };
            let _ = task.reply.send(reply);
        })));
        let app = crate::router(browser.clone(), Some("api-key-canary".into()));
        let run = |path: &'static str, body: Value, key: bool| {
            let app = app.clone();
            async move {
                let mut request = HttpRequest::builder()
                    .method("POST")
                    .uri(path)
                    .header("Content-Type", "application/json")
                    .header("Accept", "application/json, text/event-stream")
                    .header("MCP-Protocol-Version", crate::mcp::PROTOCOL);
                if key {
                    request = request.header("Authorization", "Bearer api-key-canary");
                }
                app.oneshot(request.body(Body::from(body.to_string())).unwrap())
                    .await
                    .unwrap()
            }
        };
        assert_eq!(run("/actions",json!({"action":"set","snapshot_id":1,"element_id":"e8","value":"field-value-canary"}),true).await.status(),StatusCode::OK);
        let failed=run("/mcp",json!({"jsonrpc":"2.0","id":"request-id-canary","method":"tools/call","params":{"name":"cyberdog_set","arguments":{"snapshot_id":0,"element_id":"e8","value":"mcp-value-canary"}}}),true).await;
        assert_eq!(failed.status(), StatusCode::OK);
        assert_eq!(
            run("/actions", json!({"password":"unauthorized-canary"}), false)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let invalid=run("/mcp",json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"cyberdog_navigate","arguments":{"url":"https://user:password@host.example/private-path-canary?query-canary#fragment-canary","unknown":"extra-argument-canary"}}}),true).await;
        assert_eq!(invalid.status(), StatusCode::OK);
        let rows = log.snapshot(100).entries;
        assert_eq!(rows.iter().filter(|e| e.operation == "set").count(), 1);
        assert!(rows.iter().any(|e| e.operation == "cyberdog_set"
            && e.outcome.as_deref() == Some("error")
            && e.http_status == Some(200)));
        assert!(rows
            .iter()
            .any(|e| e.outcome.as_deref() == Some("denied") && e.http_status == Some(401)));
        assert!(rows
            .iter()
            .any(|e| e.site.as_deref() == Some("https://host.example")));
        let response = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/activity?limit=2")
                    .header("Authorization", "Bearer api-key-canary")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()["cache-control"], "no-store");
        let result: Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(result["entries"].as_array().unwrap().len(), 2);
        let denied = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .uri("/activity")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        browser.set_agent_handler(None);
        drop(app);
        drop(browser);
        drop(log);
        let raw = std::fs::read_dir(dir.join("logs"))
            .unwrap()
            .map(|p| std::fs::read_to_string(p.unwrap().path()).unwrap())
            .collect::<String>();
        for secret in [
            "api-key-canary",
            "field-value-canary",
            "private-error-canary",
            "mcp-value-canary",
            "unauthorized-canary",
            "private-path-canary",
            "query-canary",
            "fragment-canary",
            "request-id-canary",
            "extra-argument-canary",
        ] {
            assert!(!raw.contains(secret), "Leaked {secret}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dropped_requests_record_an_unknown_outcome() {
        let dir = std::env::temp_dir().join(format!(
            "cyberdog-audit-drop-{}-{}",
            std::process::id(),
            activity_now_ms()
        ));
        let log = AgentActivityLog::open(&dir, "headless").unwrap();
        let entry = log.entry("HTTP", "POST", "/navigate", Some(1));
        let id = entry.request_id;
        let trace = Trace {
            log: log.clone(),
            entry: Mutex::new(entry),
            began: Instant::now(),
            finished: AtomicBool::new(false),
        };
        drop(trace);
        assert!(log
            .snapshot(100)
            .entries
            .iter()
            .any(|e| e.request_id == id && e.outcome.as_deref() == Some("interrupted")));
        drop(log);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
