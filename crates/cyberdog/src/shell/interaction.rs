//! Detect controls that may need a full-page JavaScript reload.
//! The standalone worker remains available for legacy integration fixtures only.

mod offscreen;
#[cfg(test)]
pub(crate) use offscreen::ActionRenderingContext as PreviewContext;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, Read, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use cyberdog_core::interaction_js::{
    sanitize_interaction_html, InteractionPolicy, InteractionWorkerInput, InteractionWorkerOutput,
};
use servo::{
    InputEvent, JSValue, LoadStatus, MouseButton, MouseButtonAction, MouseButtonEvent,
    RenderingContext, ServoBuilder, WebView, WebViewBuilder,
};
use url::Url;
use winit::dpi::PhysicalSize;

const MAX_INPUT: u64 = 32 * 1024 * 1024;
const MAX_RESOURCE_BYTES: usize = 8 * 1024 * 1024;
const MAX_REQUESTS: usize = 96;
const QUIET_MS: f64 = 350.0;

#[derive(Clone, Debug)]
pub(crate) struct TargetSnapshot;

/// This inexpensive gate may overmatch text, but cannot miss a whitespace-
/// delimited inline event attribute just because it is not named onclick.
pub(crate) fn may_have_fallback(source: &str) -> bool {
    let source = source.to_ascii_lowercase();
    source.contains("<script")
        || source.contains("javascript:")
        || source
            .as_bytes()
            .windows(3)
            .any(|bytes| bytes[0].is_ascii_whitespace() && bytes[1] == b'o' && bytes[2] == b'n')
}

/// Inspect only the control the user clicked. This trusted code loads no site JS.
pub(crate) fn inspect_script(x: f64, y: f64) -> String {
    if !x.is_finite() || !y.is_finite() {
        return "null".into();
    }
    inspection_script(&format!("document.elementFromPoint({x}, {y})"))
}

pub(crate) fn inspect_focused_script() -> String {
    inspection_script("document.activeElement")
}

fn inspection_script(target_expression: &str) -> String {
    format!(
        r#"(() => {{
        let t = {target_expression};
        if (!t || t.isContentEditable || t.closest('input:not([type="button"]),textarea,select,summary,label,[contenteditable="true"]')) return null;
        t = t.closest('button,a,[role="button"],[onclick],[data-cyberdog-js-control],[tabindex]') || t;
        const href = t.getAttribute('href') || '';
        const inline = t.hasAttribute('data-cyberdog-js-control') || Array.from(t.attributes).some(a => /^on/i.test(a.name));
        const jsLink = /^\s*javascript:/i.test(href);
        if (t.tagName === 'BUTTON' && t.form && t.type !== 'button') return null;
        const button = t.tagName === 'BUTTON' || t.getAttribute('role') === 'button' || (t.tagName === 'INPUT' && t.type === 'button');
        if (t.tagName === 'A' && href && href !== '#' && !jsLink && !inline) return null;
        if (!inline && !button && !jsLink && getComputedStyle(t).cursor !== 'pointer') return null;
        return true;
    }})()"#
    )
}

pub(crate) fn target_snapshot(value: JSValue) -> Option<TargetSnapshot> {
    matches!(value, JSValue::Boolean(true)).then_some(TargetSnapshot)
}

/// This entry runs before the browser profile, API, or desktop shell is opened.
/// The parent always terminates/reaps the process, including an infinite JS loop.
pub(crate) fn worker_from_stdio() -> Result<(), String> {
    let mut reader = std::io::BufReader::new(std::io::stdin());
    let mut bytes = Vec::new();
    reader
        .read_until(b'\n', &mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_INPUT {
        return Err("Interaction input exceeds the size limit".into());
    }
    let source = String::from_utf8(bytes).map_err(|e| e.to_string())?;
    let input = InteractionWorkerInput::from_json(source.trim_end())?;
    // Keep the input pipe open as a parent-liveness lease. If the desktop
    // process exits, EOF kills this worker even if its script thread is stuck.
    std::thread::spawn(move || {
        let mut byte = [0];
        let _ = reader.read(&mut byte);
        std::process::exit(1);
    });
    let execution = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker(input)));
    let result = execution.unwrap_or_else(|_| {
        Err("The temporary renderer could not initialize on this system".into())
    });
    let output = match result {
        Ok(result) => result,
        Err(error) => InteractionWorkerOutput {
            error: Some(error),
            ..Default::default()
        },
    };
    let path = std::env::var_os("CYBERDOG_INTERACTION_OUTPUT")
        .ok_or("Missing interaction result destination")?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| e.to_string())?;
    file.write_all(output.to_json()?.as_bytes())
        .map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

type ResourceResult = Result<(http::StatusCode, http::HeaderMap, Vec<u8>, Url), String>;
struct ResourceDelivery {
    id: usize,
    result: ResourceResult,
}
struct WorkerState {
    ready: Cell<bool>,
    clicked: Cell<bool>,
    initial_served: Cell<bool>,
    navigation: RefCell<Option<String>>,
    error: RefCell<Option<String>>,
    requests: Arc<AtomicUsize>,
    bytes: Arc<AtomicUsize>,
    pending: Arc<AtomicUsize>,
    loads: RefCell<HashMap<usize, servo::WebResourceLoad>>,
    delivered: RefCell<mpsc::Receiver<ResourceDelivery>>,
    deliver: mpsc::Sender<ResourceDelivery>,
}
impl Default for WorkerState {
    fn default() -> Self {
        let (deliver, delivered) = mpsc::channel();
        Self {
            ready: Cell::new(false),
            clicked: Cell::new(false),
            initial_served: Cell::new(false),
            navigation: RefCell::new(None),
            error: RefCell::new(None),
            requests: Arc::new(AtomicUsize::new(0)),
            bytes: Arc::new(AtomicUsize::new(0)),
            pending: Arc::new(AtomicUsize::new(0)),
            loads: RefCell::new(HashMap::new()),
            delivered: RefCell::new(delivered),
            deliver,
        }
    }
}
impl WorkerState {
    fn drain_resources(&self) {
        while let Ok(delivery) = self.delivered.borrow_mut().try_recv() {
            if let Some(load) = self.loads.borrow_mut().remove(&delivery.id) {
                let original = load.request().url.as_url().clone();
                match delivery.result {
                    Ok((status, headers, body, url)) => {
                        let mut response = servo::WebResourceResponse::new(url);
                        response.status_code = status;
                        response.headers = headers;
                        let mut response = load.intercept(response);
                        response.send_body_data(body);
                        response.finish();
                    }
                    Err(_) => load
                        .intercept(servo::WebResourceResponse::new(original))
                        .cancel(),
                }
                self.pending.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }
}
struct WorkerDelegate {
    input: InteractionWorkerInput,
    state: Rc<WorkerState>,
    client: Arc<reqwest::blocking::Client>,
    deadline: Instant,
}
impl servo::WebViewDelegate for WorkerDelegate {
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        if status == LoadStatus::Complete {
            self.state.ready.set(true);
        }
    }
    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        *self.state.error.borrow_mut() = Some(reason);
    }
    fn request_navigation(&self, _: WebView, request: servo::NavigationRequest) {
        let url = request.url.to_string();
        if !self.state.initial_served.get() && url == self.input.url {
            request.allow();
            return;
        }
        request.deny();
        if self.state.clicked.get() {
            *self.state.navigation.borrow_mut() = Some(url);
        } else if url != self.input.url {
            *self.state.error.borrow_mut() =
                Some("Page initialization requested navigation before the clicked action".into());
        }
    }
    fn notify_url_changed(&self, _: WebView, url: Url) {
        if self.state.clicked.get() && url.as_str() != self.input.url {
            *self.state.navigation.borrow_mut() = Some(url.to_string());
        }
    }
    fn request_permission(&self, _: WebView, request: servo::PermissionRequest) {
        request.deny();
    }
    fn load_web_resource(&self, _: WebView, load: servo::WebResourceLoad) {
        let request = load.request().clone();
        let url = request.url.as_url().clone();
        if request.is_for_main_frame
            && url.as_str() == self.input.url
            && !self.state.initial_served.replace(true)
        {
            let mut response = servo::WebResourceResponse::new(url);
            response.headers.insert(
                http::header::CONTENT_TYPE,
                http::HeaderValue::from_static("text/html; charset=utf-8"),
            );
            response.headers.insert(http::header::CONTENT_SECURITY_POLICY,http::HeaderValue::from_static("default-src http: https: file: data: 'unsafe-inline'; script-src http: https: file: 'unsafe-inline' 'unsafe-eval'; object-src 'none'; frame-src 'none'; worker-src 'none'; form-action 'none'; base-uri http: https: file:"));
            let mut response = load.intercept(response);
            response.send_body_data(self.input.html.as_bytes().to_vec());
            response.finish();
            return;
        }
        if self.input.policy.blocks(&url)
            || !matches!(url.scheme(), "http" | "https" | "file")
            || (url.scheme() == "file" && !self.input.url.starts_with("file:"))
            || self.state.requests.fetch_add(1, Ordering::SeqCst) >= MAX_REQUESTS
            || Instant::now() >= self.deadline
        {
            load.intercept(servo::WebResourceResponse::new(url))
                .cancel();
            return;
        }
        // Servo's hook does not expose POST bodies. Leave body-bearing requests
        // with Servo so fetch/XHR semantics remain intact; the whole worker is
        // still deadline-bound and every destination is policy-checked.
        if request.method != http::Method::GET && request.method != http::Method::HEAD {
            return;
        }
        let client = self.client.clone();
        let policy = self.input.policy.clone();
        let deadline = self.deadline;
        let bytes = self.state.bytes.clone();
        let id = self.state.requests.load(Ordering::SeqCst);
        let deliver = self.state.deliver.clone();
        self.state.loads.borrow_mut().insert(id, load);
        self.state.pending.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            let result = fetch_resource(
                &client,
                url,
                request.method,
                request.headers,
                &policy,
                deadline,
                &bytes,
            );
            let _ = deliver.send(ResourceDelivery { id, result });
        });
    }
}

fn fetch_resource(
    client: &reqwest::blocking::Client,
    mut url: Url,
    method: http::Method,
    mut headers: http::HeaderMap,
    policy: &InteractionPolicy,
    deadline: Instant,
    bytes: &AtomicUsize,
) -> Result<(http::StatusCode, http::HeaderMap, Vec<u8>, Url), String> {
    for _ in 0..=10 {
        if policy.blocks(&url) {
            return Err("Interaction resource is blocked".into());
        }
        if url.scheme() == "file" {
            let path = url
                .to_file_path()
                .map_err(|_| "Invalid local interaction resource")?;
            let mut data = Vec::new();
            fs::File::open(&path)
                .map_err(|e| e.to_string())?
                .take(MAX_RESOURCE_BYTES as u64 + 1)
                .read_to_end(&mut data)
                .map_err(|e| e.to_string())?;
            account_bytes(bytes, data.len())?;
            let mut headers = http::HeaderMap::new();
            let kind = match path.extension().and_then(|s| s.to_str()) {
                Some("js" | "mjs") => "text/javascript",
                Some("css") => "text/css",
                _ => "application/octet-stream",
            };
            headers.insert(
                http::header::CONTENT_TYPE,
                http::HeaderValue::from_static(kind),
            );
            return Ok((http::StatusCode::OK, headers, data, url));
        }
        if !matches!(url.scheme(), "http" | "https") {
            return Err("Unsupported interaction resource URL".into());
        }
        let timeout = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or("Interaction resource timed out")?;
        headers.remove(http::header::HOST);
        headers.remove(http::header::CONTENT_LENGTH);
        let mut response = client
            .request(method.clone(), url.clone())
            .headers(headers.clone())
            .timeout(timeout)
            .send()
            .map_err(|e| e.to_string())?;
        let status = response.status();
        if status.is_redirection() {
            if let Some(location) = response
                .headers()
                .get(http::header::LOCATION)
                .and_then(|h| h.to_str().ok())
            {
                let next = url
                    .join(location)
                    .map_err(|_| "Invalid interaction redirect")?;
                if !matches!(next.scheme(), "http" | "https") {
                    return Err("Interaction redirect scheme is blocked".into());
                }
                if next.origin() != url.origin() {
                    headers.remove(http::header::AUTHORIZATION);
                    headers.remove(http::header::COOKIE);
                    headers.remove(http::header::PROXY_AUTHORIZATION);
                }
                url = next;
                continue;
            }
        }
        let response_headers = response.headers().clone();
        let remaining = MAX_RESOURCE_BYTES.saturating_sub(bytes.load(Ordering::SeqCst));
        let mut body = Vec::new();
        (&mut response)
            .take(remaining as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|e| e.to_string())?;
        account_bytes(bytes, body.len())?;
        return Ok((status, response_headers, body, url));
    }
    Err("Too many interaction resource redirects".into())
}
fn account_bytes(total: &AtomicUsize, additional: usize) -> Result<(), String> {
    let before = total.fetch_add(additional, Ordering::SeqCst);
    if before.saturating_add(additional) > MAX_RESOURCE_BYTES {
        Err("Interaction resources exceeded the size limit".into())
    } else {
        Ok(())
    }
}

fn worker(input: InteractionWorkerInput) -> Result<InteractionWorkerOutput, String> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let deadline = Instant::now() + Duration::from_millis(input.timeout_ms);
    let context = Rc::new(
        offscreen::ActionRenderingContext::new(PhysicalSize::new(
            input.viewport_width,
            input.viewport_height,
        ))
        .map_err(|e| format!("Temporary renderer unavailable: {e:?}"))?,
    );
    context
        .make_current()
        .map_err(|e| format!("Temporary renderer unavailable: {e:?}"))?;
    let client = Arc::new(
        reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_millis(input.timeout_ms))
            .build()
            .map_err(|e| e.to_string())?,
    );
    let state = Rc::new(WorkerState::default());
    let servo = ServoBuilder::default().build();
    let view = WebViewBuilder::new(&servo, context)
        .url(Url::parse(&input.url).map_err(|e| e.to_string())?)
        .delegate(Rc::new(WorkerDelegate {
            input: input.clone(),
            state: state.clone(),
            client,
            deadline,
        }))
        .build();
    view.set_focused(true);
    view.show();
    let snapshots: Rc<RefCell<Option<Result<JSValue, String>>>> = Rc::new(RefCell::new(None));
    let mut query_pending = false;
    let mut clicked_at = None;
    let mut last_query = Instant::now();
    loop {
        state.drain_resources();
        servo.spin_event_loop();
        if let Some(navigation) = state.navigation.borrow_mut().take() {
            return Ok(InteractionWorkerOutput {
                navigation: Some(navigation),
                ..Default::default()
            });
        }
        if let Some(error) = state.error.borrow_mut().take() {
            return Err(error);
        }
        if Instant::now() >= deadline {
            return Err("JavaScript action timed out".into());
        }
        let result = snapshots.borrow_mut().take();
        if let Some(result) = result {
            query_pending = false;
            match result? {
                JSValue::Object(mut values) if !state.clicked.get() => {
                    let x = number(values.remove("x"));
                    let y = number(values.remove("y"));
                    if matches!(values.remove("waiting"), Some(JSValue::Boolean(true))) {
                        continue;
                    }
                    let (Some(x), Some(y)) = (x, y) else {
                        return Err(
                            "The clicked control was not found after script initialization".into(),
                        );
                    };
                    state.clicked.set(true);
                    clicked_at = Some(Instant::now());
                    view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                        MouseButtonAction::Down,
                        MouseButton::Primary,
                        servo::DevicePoint::new(x as f32, y as f32).into(),
                    )));
                    view.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                        MouseButtonAction::Up,
                        MouseButton::Primary,
                        servo::DevicePoint::new(x as f32, y as f32).into(),
                    )));
                }
                JSValue::Object(mut values) => {
                    if let Some(JSValue::String(error)) = values.remove("error") {
                        if !error.is_empty() {
                            return Err(error);
                        }
                    }
                    let idle = number(values.remove("idle")).unwrap_or(0.0);
                    let pending = number(values.remove("pending")).unwrap_or(1.0);
                    if idle >= QUIET_MS
                        && pending == 0.0
                        && state.pending.load(Ordering::SeqCst) == 0
                        && clicked_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(400))
                    {
                        let Some(JSValue::String(html)) = values.remove("html") else {
                            return Err("JavaScript did not return a document".into());
                        };
                        return Ok(InteractionWorkerOutput {
                            html: Some(sanitize_interaction_html(&html)?),
                            ..Default::default()
                        });
                    }
                }
                JSValue::Null if !state.clicked.get() => {
                    return Err(
                        "The clicked control was not found after script initialization".into(),
                    )
                }
                _ => {}
            }
        }
        if state.ready.get() && !query_pending && last_query.elapsed() >= Duration::from_millis(40)
        {
            let script = if !state.clicked.get() {
                click_position_script(&input.target_selector)
            } else {
                SNAPSHOT_JS.to_owned()
            };
            let results = snapshots.clone();
            query_pending = true;
            last_query = Instant::now();
            view.evaluate_javascript(script, move |result| {
                *results.borrow_mut() = Some(
                    result.map_err(|e| format!("Temporary JavaScript inspection failed: {e:?}")),
                );
            });
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn number(value: Option<JSValue>) -> Option<f64> {
    match value {
        Some(JSValue::Number(n)) if n.is_finite() => Some(n),
        _ => None,
    }
}
fn click_position_script(selector: &str) -> String {
    // This string comes from our DOM path inspector and has been CSS-validated.
    let escaped = selector
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("(() => {{const state=window.__cyberdogActionState;if(state && (state.pending>0 || performance.now()-state.last<100))return {{waiting:true}};const e=document.querySelector(\"{escaped}\");if(!e || e.matches(':disabled') || e.getAttribute('aria-disabled')==='true')return null;e.scrollIntoView({{block:'center',inline:'center'}});const r=e.getBoundingClientRect(),style=getComputedStyle(e);if(r.width<=0 || r.height<=0 || style.visibility==='hidden' || style.visibility==='collapse' || Number(style.opacity)===0)return null;const x=r.x+r.width/2,y=r.y+r.height/2,hit=document.elementFromPoint(x,y);if(!hit || (hit!==e && !e.contains(hit)))return null;return {{x,y}};}})()")
}

#[allow(dead_code)] // Also extracted by the legacy worker integration fixtures.
const MONITOR_JS: &str = r#"(() => {
    const state={last:performance.now(),pending:0,error:''};
    window.addEventListener('error',e=>{if(e.message)state.error=e.message;});
    window.addEventListener('unhandledrejection',e=>{state.error=String(e.reason);});
    const mark=()=>{state.last=performance.now();};
    new MutationObserver(mark).observe(document,{subtree:true,childList:true,attributes:true,characterData:true});
    const originalFetch=window.fetch;
    if(originalFetch)window.fetch=function(...args){state.pending++;mark();return originalFetch.apply(this,args).finally(()=>{state.pending--;mark();});};
    const send=XMLHttpRequest.prototype.send;
    XMLHttpRequest.prototype.send=function(...args){state.pending++;mark();this.addEventListener('loadend',()=>{state.pending--;mark();},{once:true});try{return send.apply(this,args);}catch(e){state.pending--;mark();throw e;}};
    const originalSetTimeout=window.setTimeout.bind(window),originalClearTimeout=window.clearTimeout.bind(window);
    const timers=new Set();
    window.setTimeout=function(fn,delay=0,...args){let id;const track=Number(delay)<=5000;const callback=typeof fn==='function'?()=>fn(...args):()=>window.eval(String(fn));
        if(track)state.pending++;id=originalSetTimeout(()=>{if(timers.delete(id)){state.pending--;mark();}callback();},delay);
        if(track)timers.add(id);return id;};
    window.clearTimeout=function(id){if(timers.delete(id)){state.pending--;mark();}return originalClearTimeout(id);};
    Object.defineProperty(window,'__cyberdogActionState',{value:state,writable:false,configurable:false});
})();"#;
const SNAPSHOT_JS: &str = r#"(() => {
    const state=window.__cyberdogActionState;
    const clone=document.documentElement.cloneNode(true);
    const source=document.querySelectorAll('input,textarea,select'),dest=clone.querySelectorAll('input,textarea,select');
    source.forEach((e,i)=>{const c=dest[i];if(!c)return;if(e.tagName==='INPUT'){c.setAttribute('value',e.value);if(e.checked)c.setAttribute('checked','');else c.removeAttribute('checked');}
        if(e.tagName==='TEXTAREA')c.textContent=e.value;if(e.tagName==='SELECT')Array.from(c.options).forEach((o,j)=>{if(e.options[j].selected)o.setAttribute('selected','');else o.removeAttribute('selected');});});
    return {idle:performance.now()-(state?state.last:performance.now()),pending:state?state.pending:1,error:state?state.error:'Missing action monitor',html:'<!doctype html>'+clone.outerHTML};
})()"#;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_pointer_handlers_do_not_require_a_script_tag() {
        assert!(may_have_fallback(
            "<button\nonpointerdown='next()'>Next</button>"
        ));
        assert!(may_have_fallback(
            "<a\tONMOUSEUP='next()' href='/next'>Next</a>"
        ));
        assert!(!may_have_fallback("<a href='/next'>Next</a>"));
    }
    #[test]
    fn only_an_explicit_positive_inspection_offers_a_reload() {
        assert!(target_snapshot(JSValue::Null).is_none());
        assert!(target_snapshot(JSValue::Boolean(false)).is_none());
        assert!(target_snapshot(JSValue::Boolean(true)).is_some());
        let values = HashMap::from([
            ("selector".into(), JSValue::String("".into())),
            ("html".into(), JSValue::String("<p>x</p>".into())),
        ]);
        assert!(target_snapshot(JSValue::Object(values)).is_none());
    }
    #[test]
    fn resource_budget_counts_decoded_bytes_across_requests() {
        let total = AtomicUsize::new(0);
        account_bytes(&total, MAX_RESOURCE_BYTES - 1).unwrap();
        assert!(account_bytes(&total, 2).is_err());
    }
}
