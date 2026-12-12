//! Local agent API. It binds to loopback only. There is no CORS, because a
//! browser page is not a client of this server.

use std::sync::Arc;
mod control;
mod audit;
pub mod mcp;
pub mod mcp_client;
pub use control::ApiControl;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use cyberdog_core::{Browser, Error};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

#[derive(Clone)]
struct AppState {
    browser: Arc<Browser>,
    token: Option<String>,
}

pub fn router(browser: Arc<Browser>, token: Option<String>) -> Router {
    let state = AppState { browser, token };
    command_router()
        .route("/mcp", post(mcp::endpoint).get(mcp::no_stream).delete(mcp::no_stream)
            .layer(axum::extract::DefaultBodyLimit::max(mcp::MAX_MESSAGE)))
        .layer(middleware::from_fn_with_state(state.clone(), authorize))
        .layer(middleware::from_fn_with_state(state.clone(), audit::middleware))
        .with_state(state)
}

fn command_router() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/api", get(agent_api_state))
        .route("/activity", get(agent_activity))
        .route("/capabilities", get(capabilities))
        .route("/agent-guide", get(agent_guide))
        .route("/shutdown", post(shutdown))
        .route("/settings", get(settings).put(update_settings))
        .route("/data/clear", post(clear_data))
        .route("/navigate", post(navigate))
        .route("/page", get(page))
        .route("/snapshot", get(snapshot))
        .route("/observe", get(observe))
        .route("/elements", get(observe))
        .route("/actions", post(agent_action))
        .route("/forms/set", post(agent_action))
        .route("/screenshot", get(screenshot))
        .route("/js", post(run_js))
        .route("/javascript", get(javascript).post(set_javascript))
        .route("/javascript/sites", get(javascript_sites))
        .route(
            "/javascript/sites/{host}",
            axum::routing::put(save_javascript_site).delete(delete_javascript_site),
        )
        .route("/metrics", get(metrics))
        .route("/forms", post(submit_form))
        .route("/forms/fill", post(fill_form))
        .route("/blocklist", get(blocklist).post(set_blocklist))
        .route("/blocklist/allow", post(allow))
        .route("/blocklist/deny", post(deny))
        .route("/blocklist/unallow", post(unallow))
        .route("/blocklist/undeny", post(undeny))
        .route("/bookmarks", get(bookmarks).post(add_bookmark))
        .route("/bookmarks/{id}", put_delete_bookmark())
        .route("/reprocess", post(reprocess))
        .route("/back", post(back))
        .route("/forward", post(forward))
        .route("/reload", post(reload))
        .route("/stop", post(stop))
        .route("/tabs", get(tabs).post(new_tab))
        .route("/tabs/{id}/activate", post(activate_tab))
        .route("/tabs/{id}", axum::routing::delete(close_tab))
        .route("/filter", post(filter))
        .route("/scripts", get(scripts))
        .route("/scripts/reload", post(reload_scripts))
        .route(
            "/scripts/{name}",
            get(script_source)
                .put(save_script)
                .delete(delete_script)
                .patch(enable_script),
        )
        .route("/ws", get(ws))
}

fn put_delete_bookmark() -> axum::routing::MethodRouter<AppState> {
    axum::routing::put(update_bookmark).delete(delete_bookmark)
}

/// Owns the local server. Dropping it stops accepting requests, drains active
/// responses and joins its runtime thread before the profile can be removed.
pub struct ApiServer {
    pub port: u16,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for ApiServer {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Bind loopback and serve on an owned background runtime.
pub fn spawn(browser: Arc<Browser>, port: u16, token: Option<String>) -> Result<ApiServer, Error> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let thread = std::thread::Builder::new()
        .name("cyberdog-api".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(err) => {
                    let _ = tx.send(Err(err.to_string()));
                    return;
                }
            };
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
                    Ok(listener) => listener,
                    Err(err) => {
                        let _ = tx.send(Err(err.to_string()));
                        return;
                    }
                };
                let bound = listener
                    .local_addr()
                    .map(|addr| addr.port())
                    .unwrap_or(port);
                let _ = tx.send(Ok(bound));
                if let Err(err) = axum::serve(listener, router(browser, token))
                    .with_graceful_shutdown(async {
                        let _ = stopped.await;
                    })
                    .await
                {
                    eprintln!("cyberdog api stopped: {err}");
                }
            });
        })
        .map_err(|err| Error::msg(err.to_string()))?;
    match rx.recv() {
        Ok(Ok(port)) => Ok(ApiServer {
            port,
            shutdown: Some(shutdown),
            thread: Some(thread),
        }),
        Ok(Err(err)) => Err(Error::msg(err)),
        Err(_) => Err(Error::msg("api thread stopped before it bound")),
    }
}

async fn authorize(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if request.uri().path() == "/health" {
        return next.run(request).await;
    }
    let Some(expected) = state.token.as_deref() else {
        return next.run(request).await;
    };
    if token_matches(expected, request.headers()) {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response()
    }
}

fn token_matches(expected: &str, headers: &HeaderMap) -> bool {
    if let Some(value) = headers
        .get("x-cyberdog-token")
        .and_then(|value| value.to_str().ok())
    {
        return value == expected;
    }
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            value
                .strip_prefix("Bearer ")
                .or_else(|| value.strip_prefix("bearer "))
        })
        .is_some_and(|value| value == expected)
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true, "name": "cyberdog", "version": "0.1.0"}))
}
async fn agent_api_state(State(state): State<AppState>) -> Json<cyberdog_core::AgentApiState> {
    Json(state.browser.agent_api_state())
}
#[derive(Deserialize,Default)]
struct ActivityQuery { limit: Option<usize> }
async fn agent_activity(State(state): State<AppState>, Query(query): Query<ActivityQuery>) -> Response {
    match tokio::task::spawn_blocking(move ||state.browser.agent_activity(query.limit.unwrap_or(200).clamp(1,1000))).await {
        Ok(snapshot)=>([(header::CACHE_CONTROL,"no-store")],Json(snapshot)).into_response(),
        Err(_)=>StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn capabilities(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "interaction_api_version": 2,
        "guide": "/agent-guide",
        "activity_log": "/activity",
        "mcp": {"endpoint":"/mcp", "protocol_version":mcp::PROTOCOL, "enabled":state.browser.agent_api_state().mcp_enabled, "stdio":"cyberdog --mcp", "headless":"cyberdog --mcp --headless"},
        "renderer_available": state.browser.renderer_available(),
        "structured": ["navigate", "snapshot", "forms", "tabs", "bookmarks", "blocklist", "scripts", "settings", "javascript/sites", "api", "data/clear", "shutdown"],
        "api": state.browser.agent_api_state(),
        "javascript_site_rules": state.browser.javascript_sites(),
        "desktop": ["javascript", "forms/fill", "live history", "tab memory", "observe", "elements", "screenshot", "actions", "forms/set"],
        "headless": "--headless runs the full renderer without showing a window; --api-only is the smaller document-only host",
        "actions": ["set", "click", "move", "scroll", "focus", "key", "files", "find"],
        "unsupported": ["live transfer byte counts", "IndexedDB clearing", "cross-origin frame DOM inspection", "enumerating arbitrary addEventListener or canvas hit regions"],
        "defaults": {"javascript": false, "history_entries_per_tab":24, "history_budget_mib":64, "renderer_http_cache_entries":128},
        "script_management": "Local FixScript modules and bundled local overrides; portable upstream modules remain immutable through this API",
        "shared_control": "Native typing operates in the active tab and yields to human input"
    }))
}
async fn agent_guide() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/markdown; charset=utf-8")],
        include_str!("../../../docs/AGENT_API.md"),
    )
}

async fn shutdown(State(state): State<AppState>) -> Response {
    state.browser.request_shutdown();
    (
        StatusCode::ACCEPTED,
        Json(json!({"status":"shutting_down"})),
    )
        .into_response()
}

async fn settings(State(state): State<AppState>) -> Json<cyberdog_core::SettingsSnapshot> {
    Json(state.browser.settings())
}

async fn update_settings(
    State(state): State<AppState>,
    Json(body): Json<cyberdog_core::BrowserOptions>,
) -> Response {
    blocking(move || state.browser.update_options(body)).await
}

async fn clear_data(
    State(state): State<AppState>,
    audit: audit::OptionalAudit,
    Json(body): Json<cyberdog_core::ClearData>,
) -> Response {
    audit::describe(&audit,"Clear browsing data",&serde_json::to_value(&body).unwrap_or(Value::Null));
    blocking(move || state.browser.clear_data(body)).await
}

async fn navigate(State(state): State<AppState>, audit: audit::OptionalAudit, Json(body): Json<UrlBody>) -> Response {
    audit::describe(&audit,"Navigate",&json!({"url":body.url}));
    let id = state.browser.active_tab_id();
    blocking(move || state.browser.navigate_in_tab(id, &body.url)).await
}

async fn page(State(state): State<AppState>) -> Response {
    match state.browser.page() {
        Some(page) => Json(page).into_response(),
        None => missing("no page"),
    }
}

async fn snapshot(State(state): State<AppState>, Query(query): Query<SnapshotQuery>) -> Response {
    if query.live || query.screenshot {
        return agent_response(
            state,
            cyberdog_core::AgentRequest::Observe {
                screenshot: query.screenshot,
            },
            false,
        )
        .await;
    }
    match state.browser.snapshot() {
        Some(snapshot) => Json(snapshot).into_response(),
        None => missing("no page"),
    }
}
#[derive(Deserialize, Default)]
struct SnapshotQuery {
    #[serde(default)]
    live: bool,
    #[serde(default)]
    screenshot: bool,
}

#[derive(Deserialize, Default)]
struct ObserveQuery {
    #[serde(default)]
    screenshot: bool,
}

async fn observe(State(state): State<AppState>, Query(query): Query<ObserveQuery>) -> Response {
    agent_response(
        state,
        cyberdog_core::AgentRequest::Observe {
            screenshot: query.screenshot,
        },
        false,
    )
    .await
}
async fn agent_action(
    State(state): State<AppState>,
    audit: audit::OptionalAudit,
    Json(request): Json<cyberdog_core::AgentRequest>,
) -> Response {
    if let Ok(value) = serde_json::to_value(&request) {
        audit::describe(&audit,value["action"].as_str().unwrap_or("Page action"),&value);
    }
    agent_response(state, request, false).await
}
async fn screenshot(State(state): State<AppState>) -> Response {
    agent_response(
        state,
        cyberdog_core::AgentRequest::Observe { screenshot: true },
        true,
    )
    .await
}
async fn agent_response(
    state: AppState,
    request: cyberdog_core::AgentRequest,
    image_only: bool,
) -> Response {
    if !state.browser.renderer_available() {
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(
                json!({"error":"Use the desktop or --headless renderer for live agent operations","snapshot":"/snapshot"}),
            ),
        )
            .into_response();
    }
    match tokio::task::spawn_blocking(move || state.browser.agent_request(request)).await {
        Ok(Ok(mut reply)) => {
            if image_only {
                let mut response = ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], reply.png.unwrap_or_default()).into_response();
                if let Some(id)=reply.data["snapshot_id"].as_u64() { response.headers_mut().insert("x-cyberdog-snapshot-id", id.to_string().parse().unwrap()); }
                response
            } else {
                if let Some(png)=reply.png {
                    reply.data["screenshot"] = json!({"mime_type":"image/png","base64":base64::engine::general_purpose::STANDARD.encode(png)});
                }
                ([(header::CACHE_CONTROL,"no-store")],Json(reply.data)).into_response()
            }
        }
        Ok(Err(error)) => (StatusCode::CONFLICT,Json(json!({"error":error.to_string(),"retry":"Observe again before retrying an action"}))).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR,Json(json!({"error":error.to_string()}))).into_response(),
    }
}

async fn run_js(State(state): State<AppState>, audit: audit::OptionalAudit, Json(body): Json<JsBody>) -> Response {
    audit::describe(&audit,"Run script",&json!({"source":true}));
    let timeout = body.timeout_ms.unwrap_or(2000);
    let id = state.browser.active_tab_id();
    blocking(move || state.browser.run_js_in_tab(id, &body.source, timeout)).await
}

/// These routes use the same session preference as the desktop toolbar.
async fn javascript(State(state): State<AppState>) -> Json<Value> {
    javascript_state(&state.browser)
}

fn javascript_state(browser: &Browser) -> Json<Value> {
    let id = browser.active_tab_id();
    Json(
        json!({"tab_id": id, "enabled": browser.javascript_enabled_in_tab(id),
        "renderer_available": browser.renderer_available(), "scope": "tab_session",
        "site_rule": browser.javascript_site_in_tab(id)}),
    )
}

async fn javascript_sites(
    State(state): State<AppState>,
) -> Json<Vec<cyberdog_core::JavascriptSiteRule>> {
    Json(state.browser.javascript_sites())
}
#[derive(Deserialize)]
struct JavascriptSiteBody {
    enabled: bool,
    #[serde(default = "default_true")]
    include_subdomains: bool,
}
fn default_true() -> bool {
    true
}
async fn save_javascript_site(
    State(state): State<AppState>,
    Path(host): Path<String>,
    Json(body): Json<JavascriptSiteBody>,
) -> Response {
    blocking(move || {
        state
            .browser
            .save_javascript_site(cyberdog_core::JavascriptSiteRule {
                host,
                enabled: body.enabled,
                include_subdomains: body.include_subdomains,
            })
    })
    .await
}
async fn delete_javascript_site(
    State(state): State<AppState>,
    Path(host): Path<String>,
) -> Response {
    blocking(move || state.browser.delete_javascript_site(&host)).await
}

async fn set_javascript(State(state): State<AppState>, audit: audit::OptionalAudit, Json(body): Json<EnabledBody>) -> Response {
    audit::describe(&audit,"Set JavaScript",&json!({"enabled":body.enabled}));
    let id = state.browser.active_tab_id();
    if body.enabled && !state.browser.renderer_available() {
        return (StatusCode::NOT_IMPLEMENTED, Json(json!({"error": "Live JavaScript requires the desktop renderer; /js is a separate one-shot engine"}))).into_response();
    }
    match state.browser.set_javascript_in_tab(id, body.enabled) {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(json!({"tab_id": id, "enabled": body.enabled,
            "scope": "tab_session", "reload": "asynchronous"})),
        )
            .into_response(),
        Err(err) => failure(err),
    }
}

async fn metrics(State(state): State<AppState>) -> Response {
    let browser = &state.browser;
    let id = browser.active_tab_id();
    let Some((generation, page)) = browser.interaction_snapshot_in_tab(id) else {
        return missing("no page");
    };
    let activity = browser.activity_in_tab(id);
    let live = activity
        .as_ref()
        .is_some_and(|(_, data)| data.javascript_enabled);
    let privacy = (!live).then(|| page.privacy_metrics());
    let download = browser.download_in_tab(id);
    let measured = activity
        .as_ref()
        .map(|(_, data)| data.clone())
        .unwrap_or_else(|| cyberdog_core::PageActivity {
            blocked_requests: download.blocked_requests,
            blocked_domains: download.blocked_domains.clone(),
            ..Default::default()
        });
    let source = privacy.clone().unwrap_or_default();
    let prevented = json!({"resources": measured.prevented_resources(&source), "domains": measured.prevented_domains(&source)});
    let activity_value = activity.as_ref().map(|(_, data)| {
        let mut value = json!(data);
        if live {
            for field in ["received_bytes", "total_bytes", "bytes_per_second"] {
                value[field] = Value::Null;
            }
        }
        value
    });
    Json(json!({
        "tab_id": id, "generation": generation,
        "javascript_enabled": browser.javascript_enabled_in_tab(id),
        "renderer_available": browser.renderer_available(),
        "sampled_at_unix_ms": activity.as_ref().map(|(at, _)| at),
        "activity": activity_value,
        "core_download": if live { None } else { Some(browser.download_in_tab(id)) },
        "privacy": privacy, "prevented": prevented,
        "scope": {
            "activity": "Last desktop sample; null in API-only mode. Inactive tabs may have older samples.",
            "memory": "DOM, layout and image-cache allocation subtotal; excludes shared renderer and GPU memory.",
            "transfer": "Decoded response bodies on script-free pages. Live JavaScript transfer bytes are unavailable.",
            "load_duration": "Initial navigation through document load completion, in milliseconds; null while loading or stopped. Later background work is excluded.",
            "javascript_skipped": "External script sizes are unknown. Inline source bytes are not measured network savings.",
            "document": "Page, snapshot and privacy describe the saved cleaned document; activity.live_url describes the live renderer."
        }
    })).into_response()
}

#[derive(Deserialize)]
struct FormBody {
    generation: u64,
    #[serde(flatten)]
    submission: cyberdog_core::FormSubmission,
}

async fn fill_form(
    State(state): State<AppState>,
    audit: audit::OptionalAudit,
    Json(body): Json<cyberdog_core::FormFill>,
) -> Response {
    audit::describe(&audit,"Type into field",&json!({"selector":true}));
    if !state.browser.renderer_available() {
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(json!({"error": "Form typing requires the desktop renderer"})),
        )
            .into_response();
    }
    let id = state.browser.active_tab_id();
    blocking(move || state.browser.fill_form_in_tab(id, body)).await
}

async fn submit_form(State(state): State<AppState>, audit: audit::OptionalAudit, Json(body): Json<FormBody>) -> Response {
    audit::describe(&audit,"Submit form",&json!({"url":body.submission.url}));
    let id = state.browser.active_tab_id();
    if state.browser.javascript_enabled_in_tab(id) {
        return (StatusCode::CONFLICT, Json(json!({"error": "API form submission uses the cleaned document. Turn JavaScript off first."}))).into_response();
    }
    blocking(move || {
        state
            .browser
            .submit_form_in_tab(id, body.generation, body.submission)
    })
    .await
}

async fn blocklist(State(state): State<AppState>) -> Json<cyberdog_core::BlockState> {
    Json(state.browser.block_state())
}

async fn set_blocklist(State(state): State<AppState>, Json(body): Json<EnabledBody>) -> Response {
    match state.browser.set_blocklist_enabled(body.enabled) {
        Ok(()) => Json(state.browser.block_state()).into_response(),
        Err(err) => failure(err),
    }
}

async fn allow(State(state): State<AppState>, Json(body): Json<HostBody>) -> Response {
    host_change(state, body, |browser, host| browser.allow_host(&host))
}

async fn deny(State(state): State<AppState>, Json(body): Json<HostBody>) -> Response {
    host_change(state, body, |browser, host| browser.deny_host(&host))
}

async fn unallow(State(state): State<AppState>, Json(body): Json<HostBody>) -> Response {
    host_change(state, body, |browser, host| browser.unallow_host(&host))
}

async fn undeny(State(state): State<AppState>, Json(body): Json<HostBody>) -> Response {
    host_change(state, body, |browser, host| browser.undeny_host(&host))
}

fn host_change(
    state: AppState,
    body: HostBody,
    change: impl Fn(&Browser, String) -> Result<(), Error>,
) -> Response {
    match change(&state.browser, body.host) {
        Ok(()) => Json(state.browser.block_state()).into_response(),
        Err(err) => failure(err),
    }
}

async fn bookmarks(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Json<Vec<cyberdog_core::Bookmark>> {
    Json(state.browser.bookmarks(query.q.as_deref().unwrap_or("")))
}

async fn add_bookmark(State(state): State<AppState>, Json(body): Json<BookmarkBody>) -> Response {
    match state.browser.add_bookmark(
        body.title.as_deref().unwrap_or(""),
        &body.url.unwrap_or_default(),
        body.folder.as_deref().unwrap_or(""),
    ) {
        Ok(bookmark) => (StatusCode::CREATED, Json(bookmark)).into_response(),
        Err(err) => failure(err),
    }
}

async fn update_bookmark(
    State(state): State<AppState>,
    Path(id): Path<u64>,
    Json(body): Json<BookmarkBody>,
) -> Response {
    match state.browser.update_bookmark(
        id,
        body.title.as_deref().unwrap_or(""),
        &body.url.unwrap_or_default(),
        body.folder.as_deref().unwrap_or(""),
    ) {
        Ok(bookmark) => Json(bookmark).into_response(),
        Err(err) => failure(err),
    }
}

async fn delete_bookmark(State(state): State<AppState>, Path(id): Path<u64>) -> Response {
    match state.browser.remove_bookmark(id) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(err) => failure(err),
    }
}

async fn reprocess(State(state): State<AppState>) -> Response {
    let id = state.browser.active_tab_id();
    blocking(move || state.browser.reprocess_in_tab(id)).await
}

fn live_action(browser: &Browser, action: cyberdog_core::LiveAction) -> Response {
    let id = browser.active_tab_id();
    match browser.request_live_action(id, action) {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(json!({"tab_id": id, "action": action, "status": "queued"})),
        )
            .into_response(),
        Err(err) => failure(err),
    }
}

async fn back(State(state): State<AppState>) -> Response {
    if state
        .browser
        .javascript_enabled_in_tab(state.browser.active_tab_id())
    {
        return live_action(&state.browser, cyberdog_core::LiveAction::Back);
    }
    match state.browser.back() {
        Ok(page) => Json(page).into_response(),
        Err(err) => failure(err),
    }
}

async fn forward(State(state): State<AppState>) -> Response {
    if state
        .browser
        .javascript_enabled_in_tab(state.browser.active_tab_id())
    {
        return live_action(&state.browser, cyberdog_core::LiveAction::Forward);
    }
    match state.browser.forward() {
        Ok(page) => Json(page).into_response(),
        Err(err) => failure(err),
    }
}

async fn reload(State(state): State<AppState>) -> Response {
    if state
        .browser
        .javascript_enabled_in_tab(state.browser.active_tab_id())
    {
        return live_action(&state.browser, cyberdog_core::LiveAction::Reload);
    }
    let id = state.browser.active_tab_id();
    blocking(move || state.browser.reload_in_tab(id)).await
}

async fn stop(State(state): State<AppState>) -> Response {
    if state
        .browser
        .javascript_enabled_in_tab(state.browser.active_tab_id())
    {
        return (StatusCode::NOT_IMPLEMENTED, Json(json!({"error": "Servo does not expose live-load cancellation. Turn JavaScript off to unload the live document."}))).into_response();
    }
    state.browser.stop();
    Json(json!({"ok": true})).into_response()
}

async fn tabs(State(state): State<AppState>) -> Json<cyberdog_core::Tabs> {
    Json(state.browser.tabs())
}

async fn new_tab(State(state): State<AppState>, audit: audit::OptionalAudit, Json(body): Json<NewTabBody>) -> Response {
    audit::describe(&audit,"New tab",&json!({"url":body.url}));
    let id = state.browser.new_tab();
    blocking(move || {
        if let Some(url) = body.url.filter(|url| !url.trim().is_empty()) {
            state.browser.navigate_in_tab(id, &url)?;
        }
        Ok(state.browser.tabs())
    })
    .await
}

async fn activate_tab(State(state): State<AppState>, audit: audit::OptionalAudit, Path(id): Path<u64>) -> Response {
    audit::describe(&audit,"Select tab",&json!({"id":id}));
    match state.browser.select_tab(id) {
        Ok(()) => Json(state.browser.tabs()).into_response(),
        Err(err) => failure(err),
    }
}

async fn close_tab(State(state): State<AppState>, audit: audit::OptionalAudit, Path(id): Path<u64>) -> Response {
    audit::describe(&audit,"Close tab",&json!({"id":id}));
    match state.browser.close_tab(id) {
        Ok(()) => Json(state.browser.tabs()).into_response(),
        Err(err) => failure(err),
    }
}

async fn scripts(State(state): State<AppState>) -> Json<Vec<cyberdog_core::ScriptInfo>> {
    Json(state.browser.scripts())
}

async fn script_source(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    blocking(move || state.browser.script_source(&name)).await
}

#[derive(Deserialize)]
struct ScriptBody {
    source: String,
}

async fn save_script(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<ScriptBody>,
) -> Response {
    blocking(move || state.browser.save_script(&name, &body.source)).await
}

async fn delete_script(State(state): State<AppState>, Path(name): Path<String>) -> Response {
    blocking(move || state.browser.delete_script(&name)).await
}

async fn enable_script(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Json(body): Json<EnabledBody>,
) -> Response {
    blocking(move || state.browser.set_script_enabled(&name, body.enabled)).await
}

async fn reload_scripts(State(state): State<AppState>) -> Response {
    blocking(move || state.browser.reload_scripts()).await
}

async fn filter(State(state): State<AppState>, audit: audit::OptionalAudit, Json(body): Json<UrlBody>) -> Response {
    audit::describe(&audit,"Preview URL",&json!({"url":body.url}));
    blocking(move || state.browser.preview(&body.url)).await
}

async fn ws(State(state): State<AppState>, upgrade: WebSocketUpgrade) -> Response {
    upgrade
        .on_upgrade(move |socket| handle_socket(socket, state))
        .into_response()
}

async fn handle_socket(mut socket: WebSocket, state: AppState) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let id = state.browser.add_listener(Arc::new(move |event| {
        let _ = tx.send(event.clone());
    }));
    loop {
        tokio::select! {
            event = rx.recv() => {
                let Some(event) = event else { break };
                let shutting_down = matches!(event, cyberdog_core::Event::ShutdownRequested);
                let Ok(text) = serde_json::to_string(&event) else { continue };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
                if shutting_down { let _ = socket.send(Message::Close(None)).await; break; }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
    state.browser.remove_listener(id);
}

async fn blocking<T>(work: impl FnOnce() -> Result<T, Error> + Send + 'static) -> Response
where
    T: serde::Serialize + Send + 'static,
{
    let result = tokio::task::spawn_blocking(work).await;
    match result {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(err)) => failure(err),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": err.to_string()})),
        )
            .into_response(),
    }
}

fn failure(err: Error) -> Response {
    let status = if err.to_string() == "no page" || err.to_string().contains("not found") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_REQUEST
    };
    (status, Json(json!({"error": err.to_string()}))).into_response()
}

fn missing(message: &str) -> Response {
    (StatusCode::NOT_FOUND, Json(json!({"error": message}))).into_response()
}

#[derive(Deserialize)]
struct NewTabBody {
    url: Option<String>,
}

#[derive(Deserialize)]
struct UrlBody {
    url: String,
}

#[derive(Deserialize)]
struct JsBody {
    source: String,
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
struct HostBody {
    host: String,
}

#[derive(Deserialize)]
struct EnabledBody {
    enabled: bool,
}

#[derive(Deserialize)]
struct BookmarkBody {
    title: Option<String>,
    url: Option<String>,
    folder: Option<String>,
}

#[derive(Deserialize)]
struct SearchQuery {
    q: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[tokio::test]
    async fn live_routes_require_auth_and_return_linked_image_metadata() {
        let dir = std::env::temp_dir().join(format!("cyberdog-api-live-{}", std::process::id()));
        let browser = Browser::open(&dir).unwrap();
        browser.set_renderer_available(true);
        browser.set_agent_handler(Some(Arc::new(|task| {
            let png = matches!(
                task.request,
                cyberdog_core::AgentRequest::Observe { screenshot: true }
            )
            .then(|| b"\x89PNG\r\n\x1a\n".to_vec());
            let _ = task.reply.send(Ok(cyberdog_core::AgentReply {
                data: json!({"snapshot_id":42,"elements":[{"id":"e1","label":"June"}]}),
                png,
            }));
        })));
        let app = router(browser.clone(), Some("test-key".into()));
        for path in [
            "/observe",
            "/elements",
            "/screenshot",
            "/snapshot?live=true",
            "/agent-guide",
        ] {
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .uri(path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let request = |path: &str| {
            axum::http::Request::builder()
                .uri(path)
                .header("authorization", "Bearer test-key")
                .body(Body::empty())
                .unwrap()
        };
        let response = app
            .clone()
            .oneshot(request("/observe?screenshot=true"))
            .await
            .unwrap();
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let value: Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(value["snapshot_id"], 42);
        assert!(value["screenshot"]["base64"]
            .as_str()
            .unwrap()
            .starts_with("iVBOR"));
        let response = app.oneshot(request("/screenshot")).await.unwrap();
        assert_eq!(response.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(response.headers()["x-cyberdog-snapshot-id"], "42");
        assert_eq!(
            &response.into_body().collect().await.unwrap().to_bytes()[..],
            b"\x89PNG\r\n\x1a\n"
        );
        browser.set_agent_handler(None);
        browser.request_shutdown();
        drop(browser);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn scripts_settings_and_lifecycle_share_the_core() {
        let dir =
            std::env::temp_dir().join(format!("cyberdog-api-management-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let browser = Browser::open(&dir).unwrap();
        let app = router(browser.clone(), Some("secret".into()));
        async fn call(app: &Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method(method)
                        .uri(path)
                        .header("x-cyberdog-token", "secret")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice(&bytes).unwrap())
        }
        let (_, capabilities) = call(&app, "GET", "/capabilities", json!({})).await;
        assert_eq!(capabilities["renderer_available"], false);
        let (_, sites) = call(&app, "GET", "/javascript/sites", json!({})).await;
        assert!(sites
            .as_array()
            .unwrap()
            .iter()
            .any(|rule| rule["host"] == "google.com" && rule["enabled"] == true));
        assert_eq!(
            call(
                &app,
                "PUT",
                "/javascript/sites/example.com",
                json!({"enabled":true,"include_subdomains":false})
            )
            .await
            .0,
            StatusCode::OK
        );
        assert!(!browser
            .javascript_site_for_url("https://www.example.com/")
            .is_some());
        assert_eq!(
            call(&app, "DELETE", "/javascript/sites/example.com", json!({}))
                .await
                .0,
            StatusCode::OK
        );
        let source = "// @domain example.com\nuse \"classes\";\nfunction adjust_document() { remove_all(\".newsletter\"); }";
        assert_eq!(
            call(
                &app,
                "PUT",
                "/scripts/example-agent.fix",
                json!({"source":source})
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            call(&app, "GET", "/scripts/example-agent.fix", json!({}))
                .await
                .1["source"],
            source
        );
        assert_eq!(
            call(
                &app,
                "PUT",
                "/scripts/example-agent.fix",
                json!({"source":"function broken( {"})
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(&app, "GET", "/scripts/example-agent.fix", json!({}))
                .await
                .1["source"],
            source
        );
        let (_, scripts) = call(
            &app,
            "PATCH",
            "/scripts/example-agent.fix",
            json!({"enabled":false}),
        )
        .await;
        assert_eq!(
            scripts
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["name"] == "example-agent.fix")
                .unwrap()["enabled"],
            false
        );
        assert_eq!(
            call(&app, "POST", "/scripts/reload", json!({})).await.0,
            StatusCode::OK
        );
        assert_eq!(
            call(&app, "DELETE", "/scripts/example-agent.fix", json!({}))
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(
            call(&app, "GET", "/scripts/example-agent.fix", json!({}))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(
                &app,
                "PUT",
                "/settings",
                json!({"history_entries_per_tab":0})
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(
                &app,
                "PUT",
                "/settings",
                json!({"history_entries_per_tab":3,"history_budget_mib":2})
            )
            .await
            .0,
            StatusCode::OK
        );
        let (_, settings) = call(&app, "GET", "/settings", json!({})).await;
        assert_eq!(settings["options"]["history_entries_per_tab"], 3);
        assert_eq!(
            call(&app, "POST", "/data/clear", json!({})).await.0,
            StatusCode::BAD_REQUEST
        );
        let (_, cleared) = call(
            &app,
            "POST",
            "/data/clear",
            json!({"cache":true,"site_data":true,"history":true}),
        )
        .await;
        assert_eq!(cleared["cache"], "not_present");
        assert_eq!(cleared["site_data"], "not_present");
        assert_eq!(cleared["history_cleared"], true);
        let (done, wait) = std::sync::mpsc::channel();
        let other = browser.clone();
        let waiter = std::thread::spawn(move || {
            other.wait_for_shutdown();
            done.send(()).unwrap();
        });
        assert_eq!(
            call(&app, "POST", "/shutdown", json!({})).await.0,
            StatusCode::ACCEPTED
        );
        wait.recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        waiter.join().unwrap();
        drop(app);
        drop(browser);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn form_typing_uses_private_renderer_channel_and_rejects_stale_documents() {
        let dir = std::env::temp_dir().join(format!("cyberdog-api-typing-{}", std::process::id()));
        let browser = Browser::open(&dir).unwrap();
        let app = router(browser.clone(), Some("secret".into()));
        async fn fill(app: &Router, generation: u64, text: &str) -> (StatusCode, Value) {
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method("POST")
                        .uri("/forms/fill")
                        .header("x-cyberdog-token", "secret")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({"generation":generation,"selector":"input[name=q]","text":text})
                                .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice(&bytes).unwrap())
        }
        assert_eq!(
            fill(&app, 0, "apple vision pro").await.0,
            StatusCode::NOT_IMPLEMENTED
        );
        browser.set_renderer_available(true);
        let (events, rx) = std::sync::mpsc::channel();
        browser.add_listener(Arc::new(move |event| {
            let _ = events.send(event.clone());
        }));
        browser.set_form_fill_handler(Some(Arc::new(|task| {
            assert_eq!(task.fill.selector, "input[name=q]");
            assert_eq!(task.fill.text, "apple vision pro");
            let _ = task.reply.send(Ok(cyberdog_core::FormFillResult {
                tab_id: task.tab_id,
                generation: task.fill.generation,
                characters: task.fill.text.chars().count(),
                submission_requested: false,
            }));
        })));
        let (status, result) = fill(&app, 0, "apple vision pro").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["characters"], 16);
        assert_eq!(result["submission_requested"], false);
        assert!(result.get("text").is_none());
        assert!(
            rx.try_recv().is_err(),
            "Field contents must not be broadcast to WebSocket clients"
        );
        assert_eq!(fill(&app, 999, "stale").await.0, StatusCode::BAD_REQUEST);
        assert_eq!(
            fill(&app, 0, "do not submit\n").await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            fill(&app, 0, &"x".repeat(1025)).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn session_javascript_and_metrics_are_available_to_agents() {
        let dir = std::env::temp_dir().join(format!("cyberdog-api-metrics-{}", std::process::id()));
        let browser = Browser::open(&dir).unwrap();
        let app = router(browser.clone(), Some("secret".into()));
        async fn call(app: &Router, method: &str, path: &str, body: &str) -> (StatusCode, Value) {
            let response = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method(method)
                        .uri(path)
                        .header("x-cyberdog-token", "secret")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body.to_owned()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let bytes = response.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice(&bytes).unwrap())
        }
        let (_, metrics) = call(&app, "GET", "/metrics", "").await;
        assert_eq!(metrics["renderer_available"], false);
        assert!(metrics["activity"].is_null());
        assert_eq!(metrics["prevented"]["resources"], 0);
        assert_eq!(
            call(&app, "POST", "/javascript", r#"{"enabled":true}"#)
                .await
                .0,
            StatusCode::NOT_IMPLEMENTED
        );
        browser.set_renderer_available(true);
        let id = browser.active_tab_id();
        assert_eq!(
            call(&app, "POST", "/javascript", r#"{"enabled":true}"#)
                .await
                .0,
            StatusCode::ACCEPTED
        );
        assert!(browser.javascript_enabled_in_tab(id));
        let (tx, rx) = std::sync::mpsc::channel();
        let listener = browser.add_listener(Arc::new(move |event| {
            if let cyberdog_core::Event::LiveAction { tab_id, action } = event {
                let _ = tx.send((*tab_id, *action));
            }
        }));
        for (route, action) in [
            ("/back", cyberdog_core::LiveAction::Back),
            ("/forward", cyberdog_core::LiveAction::Forward),
            ("/reload", cyberdog_core::LiveAction::Reload),
        ] {
            assert_eq!(call(&app, "POST", route, "").await.0, StatusCode::ACCEPTED);
            assert_eq!(rx.try_recv().unwrap(), (id, action));
        }
        browser.remove_listener(listener);
        assert_eq!(
            call(&app, "POST", "/stop", "").await.0,
            StatusCode::NOT_IMPLEMENTED
        );
        let (_, mode) = call(&app, "GET", "/javascript", "").await;
        assert_eq!(mode["enabled"], true);
        browser.set_activity_in_tab(
            id,
            cyberdog_core::PageActivity {
                javascript_enabled: true,
                memory_bytes: Some(1234),
                blocked_requests: 3,
                blocked_domains: vec!["ads.example".into()],
                live_url: Some("https://example.com/next".into()),
                live_title: Some("Live destination".into()),
                ..Default::default()
            },
        );
        let (_, metrics) = call(&app, "GET", "/metrics", "").await;
        assert_eq!(metrics["activity"]["memory_bytes"], 1234);
        assert!(metrics["activity"]["received_bytes"].is_null());
        assert!(metrics["privacy"].is_null());
        assert_eq!(metrics["prevented"]["resources"], 3);
        assert_eq!(metrics["prevented"]["domains"][0], "ads.example");
        let (_, tabs) = call(&app, "GET", "/tabs", "").await;
        assert_eq!(tabs["entries"][0]["url"], "https://example.com/next");
        assert_eq!(tabs["entries"][0]["title"], "Live destination");
        browser.new_tab();
        assert_eq!(
            call(&app, "GET", "/javascript", "").await.1["enabled"],
            false
        );
        browser.select_tab(id).unwrap();
        assert_eq!(
            call(&app, "POST", "/javascript", r#"{"enabled":false}"#)
                .await
                .0,
            StatusCode::ACCEPTED
        );
        assert!(!browser.javascript_enabled_in_tab(id));
        // Reject old document submissions before networking.
        let form = r#"{"generation":999,"url":"https://example.com/search","method":"POST","content_type":"application/x-www-form-urlencoded","body":"q=cyberdog"}"#;
        let (status, error) = call(&app, "POST", "/forms", form).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(error["error"], "superseded");
    }

    #[tokio::test]
    async fn health_navigate_bookmark_and_screenshot() {
        let dir = std::env::temp_dir().join(format!("cyberdog-api-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let browser = Browser::open(&dir).unwrap();
        let app = router(browser, Some("secret".into()));

        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/page")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let path = dir.join("page.html");
        std::fs::write(
            &path,
            "<html><head><title>Hi</title></head><body><script>nope()</script><p>Hello agent</p></body></html>",
        )
        .unwrap();
        let url = url::Url::from_file_path(&path).unwrap().to_string();
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/navigate")
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"url":"{url}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let page: Value = serde_json::from_slice(&bytes).unwrap();
        let html = page["html"].as_str().unwrap();
        assert!(html.contains("Hello agent"), "{html}");
        assert!(!html.to_ascii_lowercase().contains("<script"), "{html}");

        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/bookmarks")
                    .header("x-cyberdog-token", "secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"title":"Example","url":"https://example.com","folder":"News"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/bookmarks?q=example")
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let items: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["title"], "Example");

        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/screenshot")
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["snapshot"], "/snapshot");
    }

    async fn call(app: &Router, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::AUTHORIZATION, "Bearer secret")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(serde_json::to_vec(&body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn tab_lifecycle_preserves_independent_pages_and_bookmark_edits() {
        let dir = std::env::temp_dir().join(format!("cyberdog-api-tabs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let browser = Browser::open(&dir).unwrap();
        let app = router(browser.clone(), Some("secret".into()));
        let first_path = dir.join("first.html");
        let second_path = dir.join("second.html");
        std::fs::write(&first_path, "<title>First tab</title><p>First</p>").unwrap();
        std::fs::write(&second_path, "<title>Second tab</title><p>Second</p>").unwrap();
        let first_url = url::Url::from_file_path(&first_path).unwrap().to_string();
        let second_url = url::Url::from_file_path(&second_path).unwrap().to_string();
        let (_, tabs) = call(&app, "GET", "/tabs", json!({})).await;
        let first_id = tabs["active_id"].as_u64().unwrap();
        assert_eq!(tabs["entries"].as_array().unwrap().len(), 1);
        assert_eq!(
            call(&app, "POST", "/navigate", json!({"url": first_url}))
                .await
                .0,
            StatusCode::OK
        );
        let (status, tabs) = call(&app, "POST", "/tabs", json!({"url": second_url})).await;
        assert_eq!(status, StatusCode::OK);
        let second_id = tabs["active_id"].as_u64().unwrap();
        assert_ne!(first_id, second_id);
        assert_eq!(tabs["entries"].as_array().unwrap().len(), 2);
        assert!(tabs["entries"][1]["can_go_back"].as_bool().unwrap());
        assert_eq!(
            call(
                &app,
                "POST",
                &format!("/tabs/{first_id}/activate"),
                json!({})
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            call(&app, "GET", "/page", json!({})).await.1["title"],
            "First tab"
        );
        assert_eq!(
            call(&app, "POST", "/back", json!({})).await.1["url"],
            "cyberdog:home"
        );
        call(
            &app,
            "POST",
            &format!("/tabs/{second_id}/activate"),
            json!({}),
        )
        .await;
        assert_eq!(
            call(&app, "GET", "/page", json!({})).await.1["title"],
            "Second tab"
        );
        assert_eq!(
            call(&app, "DELETE", &format!("/tabs/{first_id}"), json!({}))
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(
            call(
                &app,
                "POST",
                &format!("/tabs/{first_id}/activate"),
                json!({})
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        let (_, tabs) = call(&app, "DELETE", &format!("/tabs/{second_id}"), json!({})).await;
        assert_eq!(tabs["entries"].as_array().unwrap().len(), 1);
        assert!(tabs["active_id"].as_u64().unwrap() > second_id);

        let (status, bookmark) = call(
            &app,
            "POST",
            "/bookmarks",
            json!({
                "title":"Original", "url":"https://example.com/", "folder":"Reading"
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let bookmark_id = bookmark["id"].as_u64().unwrap();
        let (status, edited) = call(
            &app,
            "PUT",
            &format!("/bookmarks/{bookmark_id}"),
            json!({
                "title":"Updated", "url":"https://example.org/", "folder":"Research"
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(edited["title"], "Updated");
        assert_eq!(edited["folder"], "Research");
        let reopened = Browser::open(&dir).unwrap();
        assert_eq!(reopened.bookmarks("Research")[0].title, "Updated");
        assert_eq!(
            call(
                &app,
                "DELETE",
                &format!("/bookmarks/{bookmark_id}"),
                json!({})
            )
            .await
            .0,
            StatusCode::OK
        );
        assert!(call(&app, "GET", "/bookmarks", json!({}))
            .await
            .1
            .as_array()
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
