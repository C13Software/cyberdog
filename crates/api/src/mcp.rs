//! Native MCP tools over the existing authenticated loopback listener.
//! Stateless Streamable HTTP (JSON responses; no SSE or MCP session IDs).
use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine;
use serde_json::{json, Value};
use std::sync::OnceLock;
use tower::ServiceExt;

pub const PROTOCOL: &str = "2025-06-18";
pub const MAX_MESSAGE: usize = 9 * 1024 * 1024;
pub const MAX_RESPONSE: usize = 96 * 1024 * 1024;

pub fn catalog() -> &'static Value {
    static CATALOG: OnceLock<Value> = OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../../../docs/agent-commands.json"))
            .expect("embedded command catalog")
    })
}
pub fn rpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code,"message":message.into()}})
}
fn success(id: Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
fn tool_error(message: impl Into<String>) -> Value {
    json!({"content":[{"type":"text","text":message.into()}],"isError":true})
}

/// Validate just the JSON Schema vocabulary present in the embedded catalog.
pub fn validate(value: &Value, schema: &Value) -> Result<(), String> {
    if let Some(kind) = schema["type"].as_str() {
        let valid = match kind {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            _ => false,
        };
        if !valid {
            return Err(format!("Expected {kind}"));
        }
    }
    if let Some(options) = schema["enum"].as_array() {
        if !options.contains(value) {
            return Err("Value is not an allowed option".into());
        }
    }
    if let Some(number) = value.as_f64() {
        if schema["minimum"].as_f64().is_some_and(|n| number < n)
            || schema["maximum"].as_f64().is_some_and(|n| number > n)
        {
            return Err("Number is outside the allowed range".into());
        }
    }
    if let Some(text) = value.as_str() {
        let length = text.chars().count() as u64;
        if schema["minLength"].as_u64().is_some_and(|n| length < n)
            || schema["maxLength"].as_u64().is_some_and(|n| length > n)
        {
            return Err("Text length is outside the allowed range".into());
        }
    }
    if let Some(items) = value.as_array() {
        if schema["maxItems"]
            .as_u64()
            .is_some_and(|n| items.len() as u64 > n)
        {
            return Err("Too many items".into());
        }
        if schema.get("items").is_some() {
            for item in items {
                validate(item, &schema["items"])?;
            }
        }
    }
    if let Some(object) = value.as_object() {
        if let Some(required) = schema["required"].as_array() {
            for key in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(key) {
                    return Err(format!("Missing {key}"));
                }
            }
        }
        for (key, item) in object {
            match schema["properties"].get(key) {
                Some(child) => validate(item, child).map_err(|e| format!("{key}: {e}"))?,
                None if schema["additionalProperties"] == false => {
                    return Err(format!("Unknown argument: {key}"))
                }
                _ => (),
            }
        }
        if let Some(dependencies) = schema["dependentRequired"].as_object() {
            for (key, required) in dependencies {
                if object.contains_key(key) {
                    for dep in required
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        if !object.contains_key(dep) {
                            return Err(format!("{key} requires {dep}"));
                        }
                    }
                }
            }
        }
    }
    if let Some(options) = schema["oneOf"].as_array() {
        if options
            .iter()
            .filter(|s| validate(value, s).is_ok())
            .count()
            != 1
        {
            return Err("Select exactly one alternative".into());
        }
    }
    if let Some(options) = schema["anyOf"].as_array() {
        if !options.iter().any(|s| validate(value, s).is_ok()) {
            return Err("Select an alternative".into());
        }
    }
    if schema.get("not").is_some() && validate(value, &schema["not"]).is_ok() {
        return Err("Mutually exclusive arguments".into());
    }
    Ok(())
}

fn gate(state: &crate::AppState, headers: &HeaderMap) -> Result<(), (StatusCode, &'static str)> {
    if !state.browser.agent_api_state().mcp_enabled {
        return Err((
            StatusCode::FORBIDDEN,
            "Enable MCP in Settings > Agent API, or launch with --enable-mcp",
        ));
    }
    // Browser pages do not get cross-origin access to agent tools. Native clients omit Origin.
    if let Some(origin) = headers.get(header::ORIGIN) {
        let allowed = origin
            .to_str()
            .ok()
            .and_then(|s| url::Url::parse(s).ok())
            .is_some_and(|url| {
                url.scheme() == "http"
                    && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))
                    && url.port_or_known_default() == Some(state.browser.agent_api_state().port)
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
            });
        if !allowed {
            return Err((StatusCode::FORBIDDEN, "Untrusted Origin"));
        }
    }
    if let Some(version) = headers.get("mcp-protocol-version") {
        if version != PROTOCOL {
            return Err((StatusCode::BAD_REQUEST, "Unsupported MCP protocol version"));
        }
    }
    Ok(())
}
pub(crate) async fn no_stream(
    State(state): State<crate::AppState>,
    headers: HeaderMap,
) -> Response {
    if let Err((status, message)) = gate(&state, &headers) {
        return (status, Json(json!({"error":message}))).into_response();
    }
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST")]).into_response()
}
pub(crate) async fn endpoint(
    State(state): State<crate::AppState>,
    headers: HeaderMap,
    audit: crate::audit::OptionalAudit,
    body: axum::body::Bytes,
) -> Response {
    if let Err((status, message)) = gate(&state, &headers) {
        return (status, Json(json!({"error":message}))).into_response();
    }
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !accept.contains("application/json") || !accept.contains("text/event-stream") {
        return (
            StatusCode::NOT_ACCEPTABLE,
            Json(json!({"error":"Accept must include application/json and text/event-stream"})),
        )
            .into_response();
    }
    if !headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|v| v.trim() == "application/json")
        })
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let request: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(rpc_error(Value::Null, -32700, "Parse error")),
            )
                .into_response()
        }
    };
    if request["method"] != "initialize" && !headers.contains_key("mcp-protocol-version") {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"MCP-Protocol-Version is required after initialization; supported version: 2025-06-18"}))).into_response();
    }
    crate::audit::describe_mcp(&audit,&request);
    match dispatch(state, request).await {
        Some(reply) => {
            if reply.get("error").is_some() || reply["result"]["isError"] == true {
                if let Some(axum::Extension(audit)) = audit {audit.outcome("error");}
            }
            ([(header::CACHE_CONTROL, "no-store")], Json(reply)).into_response()
        },
        None => StatusCode::ACCEPTED.into_response(),
    }
}

async fn dispatch(state: crate::AppState, request: Value) -> Option<Value> {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request["method"].as_str();
    if !request.is_object()
        || request["jsonrpc"] != "2.0"
        || method.is_none()
        || (request.get("id").is_some() && !(id.is_string() || id.is_i64() || id.is_u64()))
    {
        return Some(rpc_error(Value::Null, -32600, "Invalid JSON-RPC request"));
    }
    if request.get("id").is_none() {
        return None;
    }
    let empty = json!({});
    let params = request.get("params").unwrap_or(&empty);
    if !params.is_object() {
        return Some(rpc_error(id, -32602, "params must be an object"));
    }
    let result = match method.unwrap() {
        "initialize" => {
            if !params["protocolVersion"].is_string()
                || !params["capabilities"].is_object()
                || !params["clientInfo"].is_object()
            {
                return Some(rpc_error(
                    id,
                    -32602,
                    "initialize requires protocolVersion, capabilities and clientInfo",
                ));
            }
            json!({"protocolVersion":PROTOCOL,"serverInfo":{"name":"cyberdog","version":env!("CARGO_PKG_VERSION")},
                "capabilities":{"tools":{"listChanged":false},"resources":{"subscribe":false,"listChanged":false}},
                "instructions":catalog()["instructions"]})
        }
        "ping" => json!({}),
        "tools/list" => {
            if params.get("cursor").is_some_and(|c| c != "") {
                return Some(rpc_error(id, -32602, "No pagination cursor"));
            }
            let tools: Vec<_> = catalog()["commands"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| {
                    let mut tool = tool.clone();
                    tool.as_object_mut().unwrap().remove("http");
                    tool
                })
                .collect();
            json!({"tools":tools})
        }
        "resources/list" => json!({"resources":[
            {"uri":"cyberdog://guide","name":"CyberDog agent guide","mimeType":"text/markdown"},
            {"uri":"cyberdog://commands","name":"Complete command catalog","mimeType":"application/json"}]}),
        "resources/templates/list" => json!({"resourceTemplates":[]}),
        "resources/read" => {
            let (text, mime) = match params["uri"].as_str() {
                Some("cyberdog://guide") => (
                    include_str!("../../../docs/AGENT_API.md").to_owned(),
                    "text/markdown",
                ),
                Some("cyberdog://commands") => (catalog().to_string(), "application/json"),
                _ => return Some(rpc_error(id, -32602, "Unknown resource URI")),
            };
            json!({"contents":[{"uri":params["uri"],"mimeType":mime,"text":text}]})
        }
        "tools/call" => {
            let tool = catalog()["commands"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == params["name"]);
            let Some(tool) = tool else {
                return Some(rpc_error(id, -32602, "Unknown tool name"));
            };
            let args = params.get("arguments").unwrap_or(&empty);
            match validate(args, &tool["inputSchema"]) {
                Err(error) => tool_error(error),
                Ok(()) => match invoke(state, tool, args.clone()).await {
                    Ok(result) => result,
                    Err(error) => tool_error(error),
                },
            }
        }
        _ => return Some(rpc_error(id, -32601, "Method not found")),
    };
    Some(success(id, result))
}

async fn invoke(state: crate::AppState, tool: &Value, args: Value) -> Result<Value, String> {
    let route = &tool["http"];
    let mut args = args.as_object().unwrap().clone();
    let mut path = route["path"].as_str().unwrap().to_owned();
    while let Some(start) = path.find('{') {
        let end = path[start..].find('}').unwrap() + start;
        let key = &path[start + 1..end];
        let value = args.remove(key).ok_or_else(|| format!("Missing {key}"))?;
        let segment = value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string());
        if matches!(segment.as_str(), "." | "..") || segment.contains(['/', '\\']) {
            return Err("Invalid path segment".into());
        }
        let encoded: String = url::form_urlencoded::byte_serialize(segment.as_bytes())
            .collect::<String>()
            .replace('+', "%20");
        path.replace_range(start..=end, &encoded);
    }
    let query = {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for key in route["query"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
        {
            if let Some(value) = args.remove(key) {
                query.append_pair(
                    key,
                    &value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string()),
                );
            }
        }
        query.finish()
    };
    if !query.is_empty() {
        path.push('?');
        path.push_str(&query);
    }
    if let Some(action) = route["action"].as_str() {
        args.insert("action".into(), json!(action));
    }
    let method = route["method"].as_str().unwrap();
    let body = if matches!(method, "GET" | "DELETE") {
        Body::empty()
    } else {
        Body::from(Value::Object(args).to_string())
    };
    let request = axum::http::Request::builder()
        .method(method)
        .uri(&path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .map_err(|e| e.to_string())?;
    // The outer /mcp route has authenticated and checked the user's MCP opt-in.
    // Only fixed catalog routes can reach this private router; no arbitrary URL proxy.
    let response = crate::command_router()
        .with_state(state)
        .oneshot(request)
        .await
        .map_err(|e| e.to_string())?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), MAX_RESPONSE)
        .await
        .map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!(
            "CyberDog HTTP {}: {}",
            status.as_u16(),
            String::from_utf8_lossy(&bytes)
        ));
    }
    let mut value = if headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|s| s == "image/png")
    {
        let id = headers
            .get("x-cyberdog-snapshot-id")
            .and_then(|s| s.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or("Missing screenshot observation ID")?;
        json!({"snapshot_id":id,"screenshot":{"mime_type":"image/png","base64":base64::engine::general_purpose::STANDARD.encode(&bytes)}})
    } else {
        serde_json::from_slice::<Value>(&bytes)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)))
    };
    if route["compact"] == true && value.get("html").is_some() {
        let mut brief = serde_json::Map::new();
        for key in ["url", "requested_url", "title", "tab_id", "generation"] {
            if let Some(v) = value.get(key) {
                brief.insert(key.into(), v.clone());
            }
        }
        brief.insert(
            "next_step".into(),
            json!("Call cyberdog_observe for the current rendered page."),
        );
        value = Value::Object(brief);
    }
    let image = value.as_object_mut().and_then(|v| v.remove("screenshot"));
    let mut content = vec![
        json!({"type":"text","text":value.as_str().map(str::to_owned).unwrap_or_else(||value.to_string())}),
    ];
    if let Some(image) = image {
        content.push(json!({"type":"image","mimeType":image["mime_type"],"data":image["base64"]}));
    }
    let mut result = json!({"content":content,"isError":false});
    if value.is_object() {
        result["structuredContent"] = value;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberdog_core::{AgentApiState, AgentReply, AgentRequest, Browser};
    use http_body_util::BodyExt;
    use std::sync::Arc;

    fn browser() -> (Arc<Browser>, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "cyberdog-mcp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let browser = Browser::open(&path).unwrap();
        browser.set_agent_api_state(AgentApiState {
            available: true,
            enabled: true,
            mcp_enabled: true,
            port: 8731,
            ..Default::default()
        });
        (browser, path)
    }
    async fn call(
        app: &axum::Router,
        body: Value,
        headers: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("mcp-protocol-version"))
        {
            request = request.header("MCP-Protocol-Version", PROTOCOL);
        }
        for (key, value) in headers {
            request = request.header(*key, *value);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
    fn rpc(method: &str, params: Value) -> Value {
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
    }

    #[tokio::test]
    async fn mcp_requires_key_opt_in_and_trusted_origin() {
        let (browser, path) = browser();
        let app = crate::router(browser.clone(), Some("secret".into()));
        let ping = rpc("ping", json!({}));
        assert_eq!(
            call(&app, ping.clone(), &[]).await.0,
            StatusCode::UNAUTHORIZED
        );
        let auth = [("authorization", "Bearer secret")];
        assert_eq!(call(&app, ping.clone(), &auth).await.0, StatusCode::OK);
        for (method, expected) in [("GET", StatusCode::METHOD_NOT_ALLOWED), ("DELETE", StatusCode::METHOD_NOT_ALLOWED), ("POST", StatusCode::BAD_REQUEST)] {
            let response = app.clone().oneshot(axum::http::Request::builder().method(method).uri("/mcp")
                .header("Authorization","Bearer secret").header("Accept","application/json, text/event-stream")
                .header("Content-Type","application/json").body(Body::from(ping.to_string())).unwrap()).await.unwrap();
            assert_eq!(response.status(),expected);
        }
        assert_eq!(
            call(
                &app,
                ping.clone(),
                &[
                    ("authorization", "Bearer secret"),
                    ("Origin", "https://evil.example")
                ]
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(
                &app,
                ping.clone(),
                &[
                    ("authorization", "Bearer secret"),
                    ("Origin", "http://localhost:8731")
                ]
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            call(
                &app,
                ping.clone(),
                &[
                    ("authorization", "Bearer secret"),
                    ("MCP-Protocol-Version", "unsupported")
                ]
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        let mut state = browser.agent_api_state();
        state.mcp_enabled = false;
        browser.set_agent_api_state(state);
        assert_eq!(call(&app, ping, &auth).await.0, StatusCode::FORBIDDEN);
        drop(app);
        drop(browser);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn native_discovery_resources_notifications_and_validation() {
        let (browser, path) = browser();
        let app = crate::router(browser.clone(), Some("secret".into()));
        let auth = [("authorization", "Bearer secret")];
        let (_,init) = call(&app,rpc("initialize",json!({"protocolVersion":"future","capabilities":{},"clientInfo":{"name":"test","version":"1"}})),&auth).await;
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL);
        let (_, tools) = call(&app, rpc("tools/list", json!({})), &auth).await;
        assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 57);
        assert!(tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t.get("http").is_none()));
        for uri in ["cyberdog://guide", "cyberdog://commands"] {
            let (_, resource) = call(&app, rpc("resources/read", json!({"uri":uri})), &auth).await;
            assert!(!resource["result"]["contents"][0]["text"]
                .as_str()
                .unwrap()
                .is_empty());
        }
        assert_eq!(
            call(
                &app,
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                &auth
            )
            .await
            .0,
            StatusCode::ACCEPTED
        );
        let (_, unknown) = call(&app, rpc("tools/call", json!({"name":"invalid"})), &auth).await;
        assert_eq!(unknown["error"]["code"], -32602);
        let (_, invalid) = call(
            &app,
            rpc(
                "tools/call",
                json!({"name":"cyberdog_click","arguments":{"snapshot_id":1,"x":2}}),
            ),
            &auth,
        )
        .await;
        assert_eq!(invalid["result"]["isError"], true);
        let (_, unsupported) = call(
            &app,
            rpc("tools/call", json!({"name":"cyberdog_observe"})),
            &auth,
        )
        .await;
        assert!(unsupported["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("501"));
        let (_, tabs) = call(
            &app,
            rpc("tools/call", json!({"name":"cyberdog_tabs"})),
            &auth,
        )
        .await;
        assert_eq!(tabs["result"]["isError"], false);
        drop(app);
        drop(browser);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn native_images_keep_snapshot_and_submit_defaults() {
        let (browser, path) = browser();
        browser.set_renderer_available(true);
        browser.set_agent_handler(Some(Arc::new(|task| {
            let image = matches!(task.request, AgentRequest::Observe { screenshot: true });
            if let AgentRequest::Click { allow_submit, .. } = task.request {
                assert!(!allow_submit);
            }
            let _ = task.reply.send(Ok(AgentReply {
                data: json!({"snapshot_id":42,"ok":true}),
                png: image.then(|| b"PNG fixture".to_vec()),
            }));
        })));
        let app = crate::router(browser.clone(), Some("secret".into()));
        let auth = [("authorization", "Bearer secret")];
        for (name, args) in [
            ("cyberdog_observe", json!({"screenshot":true})),
            ("cyberdog_screenshot", json!({})),
        ] {
            let (_, image) = call(
                &app,
                rpc("tools/call", json!({"name":name,"arguments":args})),
                &auth,
            )
            .await;
            assert_eq!(image["result"]["structuredContent"]["snapshot_id"], 42);
            assert_eq!(image["result"]["content"][1]["type"], "image");
            assert_eq!(
                image["result"]["content"][1]["data"],
                base64::engine::general_purpose::STANDARD.encode(b"PNG fixture")
            );
            assert!(image["result"]["structuredContent"]
                .get("screenshot")
                .is_none());
        }
        let (_, clicked) = call(
            &app,
            rpc(
                "tools/call",
                json!({"name":"cyberdog_click","arguments":{"snapshot_id":42,"element_id":"e1"}}),
            ),
            &auth,
        )
        .await;
        assert_eq!(clicked["result"]["isError"], false);
        browser.set_agent_handler(None);
        drop(app);
        drop(browser);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn schemas_reject_ambiguous_targets_and_accept_false_and_empty_values() {
        for (name, value, valid) in [
            (
                "cyberdog_set",
                json!({"snapshot_id":1,"element_id":"e1","checked":false}),
                true,
            ),
            (
                "cyberdog_set",
                json!({"snapshot_id":1,"element_id":"e1","values":[]}),
                true,
            ),
            (
                "cyberdog_set",
                json!({"snapshot_id":1,"element_id":"e1","checked":true,"value":"x"}),
                false,
            ),
            (
                "cyberdog_click",
                json!({"snapshot_id":1,"element_id":"e1","x":1,"y":2}),
                false,
            ),
            ("cyberdog_scroll", json!({"snapshot_id":1,"x":1}), false),
            (
                "cyberdog_move",
                json!({"snapshot_id":true,"x":1,"y":2}),
                false,
            ),
            (
                "cyberdog_save_settings",
                json!({"search_engine":"google"}),
                false,
            ),
        ] {
            let tool = catalog()["commands"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["name"] == name)
                .unwrap();
            assert_eq!(
                validate(&value, &tool["inputSchema"]).is_ok(),
                valid,
                "{name}: {value}"
            );
        }
    }
}
