//! Local agent API. It binds to loopback only. There is no CORS, because a
//! browser page is not a client of this server.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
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
    Router::new()
        .route("/health", get(health))
        .route("/navigate", post(navigate))
        .route("/page", get(page))
        .route("/snapshot", get(snapshot))
        .route("/screenshot", get(screenshot))
        .route("/js", post(run_js))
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
        .route("/tabs", get(tabs))
        .route("/filter", post(filter))
        .route("/ws", get(ws))
        .layer(middleware::from_fn_with_state(state.clone(), authorize))
        .with_state(state)
}

fn put_delete_bookmark() -> axum::routing::MethodRouter<AppState> {
    axum::routing::put(update_bookmark).delete(delete_bookmark)
}

/// Binds `127.0.0.1` and serves in a background thread. Returns the bound port.
pub fn spawn(browser: Arc<Browser>, port: u16, token: Option<String>) -> Result<u16, Error> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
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
                let app = router(browser, token);
                if let Err(err) = axum::serve(listener, app).await {
                    eprintln!("cyberdog api stopped: {err}");
                }
            });
        })
        .map_err(|err| Error::msg(err.to_string()))?;
    match rx.recv() {
        Ok(Ok(port)) => Ok(port),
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

async fn navigate(State(state): State<AppState>, Json(body): Json<UrlBody>) -> Response {
    blocking(move || state.browser.navigate(&body.url)).await
}

async fn page(State(state): State<AppState>) -> Response {
    match state.browser.page() {
        Some(page) => Json(page).into_response(),
        None => missing("no page"),
    }
}

async fn snapshot(State(state): State<AppState>) -> Response {
    match state.browser.snapshot() {
        Some(snapshot) => Json(snapshot).into_response(),
        None => missing("no page"),
    }
}

async fn screenshot() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({"error": "no pixel backend", "snapshot": "/snapshot"})),
    )
        .into_response()
}

async fn run_js(State(state): State<AppState>, Json(body): Json<JsBody>) -> Response {
    let timeout = body.timeout_ms.unwrap_or(2000);
    blocking(move || state.browser.run_js(&body.source, timeout)).await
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
    blocking(move || state.browser.reprocess()).await
}

async fn back(State(state): State<AppState>) -> Response {
    match state.browser.back() {
        Ok(page) => Json(page).into_response(),
        Err(err) => failure(err),
    }
}

async fn forward(State(state): State<AppState>) -> Response {
    match state.browser.forward() {
        Ok(page) => Json(page).into_response(),
        Err(err) => failure(err),
    }
}

async fn reload(State(state): State<AppState>) -> Response {
    blocking(move || state.browser.reload()).await
}

async fn stop(State(state): State<AppState>) -> Json<Value> {
    state.browser.stop();
    Json(json!({"ok": true}))
}

async fn tabs(State(state): State<AppState>) -> Json<cyberdog_core::Tabs> {
    Json(state.browser.tabs())
}

async fn filter(State(state): State<AppState>, Json(body): Json<UrlBody>) -> Response {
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
                let Ok(text) = serde_json::to_string(&event) else { continue };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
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
}
