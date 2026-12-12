//! Real renderer coverage for measured resources and full-page JavaScript reload.
#![allow(dead_code)]

#[path = "../src/shell/interaction/offscreen.rs"]
mod offscreen;
#[path = "../src/shell/protocol.rs"]
mod protocol;
#[path = "../src/shell/site_data.rs"]
mod site_data;
#[path = "../src/shell/telemetry.rs"]
mod telemetry;
#[path = "../src/shell/transfers.rs"]
mod transfers;

use cyberdog_core::{Browser, Page};
use servo::{JSValue, LoadStatus, RenderingContext, Servo, ServoBuilder, WebView, WebViewBuilder};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Waker;
impl Waker {
    fn wake_up(&self) {}
}

struct Delegate {
    browser: Arc<Browser>,
    loader: transfers::ResourceLoader,
    transfers: RefCell<transfers::Transfers>,
    telemetry: Rc<RefCell<telemetry::ResourceTelemetry>>,
    live: Cell<bool>,
    loaded: Cell<bool>,
    cleaned_destination: RefCell<Option<(String, bool)>>,
}
impl servo::WebViewDelegate for Delegate {
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        self.loaded.set(status == LoadStatus::Complete);
        self.telemetry.borrow_mut().load_status(status);
    }
    fn load_web_resource(&self, _: WebView, load: servo::WebResourceLoad) {
        if !matches!(load.request().url.as_url().scheme(), "http" | "https") {
            return;
        }
        if self.live.get() {
            if let Some(destination) = protocol::script_free_destination(
                &self.browser,
                self.browser.active_tab_id(),
                &load,
            ) {
                *self.cleaned_destination.borrow_mut() = Some(destination);
                protocol::finish_script_free_transition(load);
                return;
            }
        }
        let blocked = self.browser.is_url_blocked(load.request().url.as_url());
        self.telemetry
            .borrow_mut()
            .resource(load.request().url.as_url(), blocked);
        if blocked || self.live.get() {
            protocol::enforce_resource_policy(&self.browser, load);
        } else {
            self.transfers.borrow_mut().load(&self.loader, load);
        }
    }
}

#[track_caller]
fn spin(servo: &Servo, delegate: &Delegate, until: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !until() {
        assert!(Instant::now() < deadline, "renderer timed out");
        delegate.transfers.borrow_mut().drain();
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn evaluate(servo: &Servo, delegate: &Delegate, view: &WebView, source: &str) -> JSValue {
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    view.evaluate_javascript(source, move |value| {
        *output.borrow_mut() = Some(value.unwrap())
    });
    spin(servo, delegate, || result.borrow().is_some());
    result.take().unwrap()
}

#[test]
#[ignore = "requires an OpenGL software adapter and loopback networking"]
fn measured_resources_then_full_reload_preserves_javascript_between_clicks() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/page", listener.local_addr().unwrap());
    let other_origin = format!("http://localhost:{}", listener.local_addr().unwrap().port());
    let script = "<script>window.clicks=1;document.querySelector('button').onclick=()=>window.clicks++;</script>";
    let html = format!("<!doctype html><title>Activity fixture</title><link rel='stylesheet' href='/style'><img src='/image'><img src='/redirect'><img src='http://blocked.invalid/direct'><button>Count</button>{script}");
    let css = format!("body{{color:green}}{}", " ".repeat(64 * 1024));
    let image = include_bytes!("../../../assets/images/windows/icon-16.png");
    let expected = css.len() as u64 + image.len() as u64;
    let stopped = Arc::new(AtomicBool::new(false));
    let shutdown = stopped.clone();
    let served = html.clone();
    let redirect_origin = other_origin.clone();
    let server = std::thread::spawn(move || {
        while !shutdown.load(Ordering::Relaxed) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let html = served.clone();
            let css = css.clone();
            let redirect_origin = redirect_origin.clone();
            std::thread::spawn(move || {
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = [0; 8192];
                let count = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..count]);
                if request.starts_with("GET /leave ") {
                    let _ = write!(stream, "HTTP/1.1 302 Found\r\nLocation: {redirect_origin}/page\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                if request.starts_with("GET /redirect ") {
                    let _ = stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://blocked.invalid/redirected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                let (kind, body, slow) = if request.starts_with("GET /frame") {
                    (
                        "text/html",
                        b"<!doctype html><title>Child frame</title><p>Frame ready</p>".to_vec(),
                        false,
                    )
                } else if request.starts_with("GET /style ") {
                    ("text/css", css.into_bytes(), true)
                } else if request.starts_with("GET /image ") {
                    ("image/png", image.to_vec(), false)
                } else {
                    ("text/html", html.into_bytes(), false)
                };
                let header = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: max-age=60\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(header.as_bytes());
                let midpoint = body.len() / 2;
                let _ = stream.write_all(&body[..midpoint]);
                let _ = stream.flush();
                if slow {
                    std::thread::sleep(Duration::from_millis(400));
                }
                let _ = stream.write_all(&body[midpoint..]);
            });
        }
    });
    let profile =
        std::env::temp_dir().join(format!("cyberdog-activity-test-{}", std::process::id()));
    let browser = Browser::open(&profile).unwrap();
    browser.set_renderer_available(true);
    browser
        .save_javascript_site(cyberdog_core::JavascriptSiteRule {
            host: "127.0.0.1".into(),
            enabled: true,
            include_subdomains: false,
        })
        .unwrap();
    browser.deny_host("blocked.invalid").unwrap();
    let pages = Arc::new(Mutex::new(HashMap::new()));
    let presentation = "cdpage://view/activity-test";
    let page = Page::new(
        &url,
        &url,
        "Activity fixture",
        html.replace(script, ""),
        &html,
        200,
        "text/html",
        true,
        vec![],
        false,
        vec![],
        vec![],
    );
    protocol::remember(
        &pages,
        presentation,
        protocol::present_document(&page, presentation),
    );
    let context = Rc::new(
        offscreen::ActionRenderingContext::new(winit::dpi::PhysicalSize::new(800, 600)).unwrap(),
    );
    context.make_current().unwrap();
    let servo = ServoBuilder::default()
        .protocol_registry(protocol::register(pages.clone()))
        .build();
    let delegate = Rc::new(Delegate {
        loader: transfers::ResourceLoader::new(browser.clone(), Waker).unwrap(),
        browser,
        transfers: RefCell::new(transfers::Transfers::new()),
        telemetry: Rc::new(RefCell::new(telemetry::ResourceTelemetry::new(
            presentation.into(),
        ))),
        live: Cell::new(false),
        loaded: Cell::new(false),
        cleaned_destination: RefCell::new(None),
    });
    let view = WebViewBuilder::new(&servo, context)
        .url(url::Url::parse(presentation).unwrap())
        .delegate(delegate.clone())
        .build();
    view.show();
    spin(&servo, &delegate, || {
        let progress = delegate.transfers.borrow().snapshot();
        progress.loading && progress.received_bytes > 0 && progress.received_bytes < expected
    });
    spin(&servo, &delegate, || delegate.loaded.get());
    let resources = delegate.transfers.borrow().snapshot();
    assert_eq!(resources.received_bytes, expected);
    assert_eq!(resources.total_bytes, Some(expected));
    let mut metrics = delegate
        .telemetry
        .borrow()
        .snapshot(Default::default(), None);
    metrics.add_resources(resources);
    assert!(
        metrics
            .load_duration_ms
            .is_some_and(|elapsed| elapsed >= 300),
        "load timing must include the slow stylesheet"
    );
    assert_eq!(metrics.blocked_domains, ["blocked.invalid"]);
    assert_eq!(metrics.blocked_requests, 2);
    assert_eq!(
        evaluate(&servo, &delegate, &view, "document.images[0].naturalWidth"),
        JSValue::Number(16.0)
    );
    assert_eq!(
        evaluate(&servo, &delegate, &view, "typeof window.clicks"),
        JSValue::String("undefined".into())
    );

    delegate.live.set(true);
    delegate.loaded.set(false);
    view.load(url::Url::parse(&url).unwrap());
    spin(&servo, &delegate, || delegate.loaded.get());
    assert_eq!(
        delegate
            .telemetry
            .borrow()
            .snapshot(Default::default(), None)
            .blocked_requests,
        2,
        "native redirect targets must pass the same blocklist check as direct requests"
    );
    assert_eq!(
        evaluate(&servo, &delegate, &view, "window.clicks"),
        JSValue::Number(1.0)
    );
    assert_eq!(evaluate(&servo, &delegate, &view, "document.querySelector('button').click();document.querySelector('button').click();window.clicks"), JSValue::Number(3.0));

    evaluate(&servo, &delegate, &view, "document.cookie='fixture=1; path=/';localStorage.setItem('fixture','1');sessionStorage.setItem('fixture','1')");
    assert_eq!(evaluate(&servo, &delegate, &view, "document.cookie.includes('fixture=1') && localStorage.getItem('fixture')==='1' && sessionStorage.getItem('fixture')==='1'"), JSValue::Boolean(true));
    assert!(
        !servo.network_manager().cache_entries().is_empty(),
        "fixture should populate native HTTP cache"
    );
    let cleared = site_data::clear(
        &servo,
        &cyberdog_core::ClearData {
            cache: true,
            site_data: true,
            ..Default::default()
        },
    );
    assert_eq!(cleared.cache, "cleared");
    assert_eq!(cleared.site_data, "cleared");
    assert!(servo.network_manager().cache_entries().is_empty());
    assert_eq!(evaluate(&servo, &delegate, &view, "document.cookie==='' && localStorage.getItem('fixture')===null && sessionStorage.getItem('fixture')===null"), JSValue::Boolean(true));

    // A late cross-origin iframe is allowed without changing the top-level
    // permission or restarting the finished main-document loading indicator.
    let completed_time = delegate
        .telemetry
        .borrow()
        .snapshot(Default::default(), None)
        .load_duration_ms;
    assert!(completed_time.is_some());
    let frame = format!("{other_origin}/frame");
    evaluate(&servo, &delegate, &view, &format!("window.frameLoaded=false;const frame=document.createElement('iframe');frame.onload=()=>window.frameLoaded=true;frame.src={};document.body.append(frame)", serde_json::to_string(&frame).unwrap()));
    let deadline = Instant::now() + Duration::from_secs(5);
    while evaluate(&servo, &delegate, &view, "window.frameLoaded") != JSValue::Boolean(true) {
        assert!(Instant::now() < deadline);
    }
    assert!(
        delegate.cleaned_destination.borrow().is_none(),
        "child frame must not navigate the tab"
    );
    assert!(
        !delegate
            .telemetry
            .borrow()
            .snapshot(Default::default(), None)
            .resources_loading
    );
    assert_eq!(
        delegate
            .telemetry
            .borrow()
            .snapshot(Default::default(), None)
            .load_duration_ms,
        completed_time
    );
    assert_eq!(
        evaluate(&servo, &delegate, &view, "window.clicks"),
        JSValue::Number(3.0)
    );

    // Native cross-site POST must not silently lose its body by becoming GET.
    delegate.loaded.set(false);
    evaluate(&servo, &delegate, &view, &format!("const form=document.createElement('form');form.method='POST';form.action={};form.innerHTML='<input name=q value=preserved>';document.body.append(form);form.submit()", serde_json::to_string(&format!("{other_origin}/page")).unwrap()));
    spin(&servo, &delegate, || {
        delegate.cleaned_destination.borrow().is_some()
    });
    assert!(!delegate.cleaned_destination.borrow_mut().take().unwrap().1);
    spin(&servo, &delegate, || {
        delegate.loaded.get()
            && view
                .url()
                .is_some_and(|url| url.as_str() == format!("{other_origin}/page"))
    });

    // An HTTP redirect out of the allowed host is intercepted before the new
    // main document executes, then loaded through the script-free pipeline.
    delegate.loaded.set(false);
    view.load(url::Url::parse(&url.replace("/page", "/leave")).unwrap());
    spin(&servo, &delegate, || {
        delegate.cleaned_destination.borrow().is_some()
    });
    let (destination, can_reload) = delegate.cleaned_destination.borrow_mut().take().unwrap();
    assert_eq!(destination, format!("{other_origin}/page"));
    assert!(can_reload);
    spin(&servo, &delegate, || delegate.loaded.get());
    let page = delegate.browser.navigate(&destination).unwrap();
    assert!(!delegate
        .browser
        .javascript_enabled_in_tab(delegate.browser.active_tab_id()));
    protocol::remember(
        &pages,
        presentation,
        protocol::present_document(&page, presentation),
    );

    delegate.live.set(false);
    delegate.loaded.set(false);
    view.load(url::Url::parse(presentation).unwrap());
    spin(&servo, &delegate, || delegate.loaded.get());
    assert_eq!(
        evaluate(&servo, &delegate, &view, "typeof window.clicks"),
        JSValue::String("undefined".into())
    );
    stopped.store(true, Ordering::Relaxed);
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(profile);
}
