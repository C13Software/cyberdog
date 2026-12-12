//! Repeatable native wheel benchmark on a local, script-free document.
#![allow(dead_code)]
#[path = "../src/shell/interaction/offscreen.rs"]
mod offscreen;
#[path = "../src/shell/protocol.rs"]
mod protocol;
#[path = "../src/shell/scrolling.rs"]
mod scrolling;

use servo::{
    InputEvent, JSValue, LoadStatus, Modifiers, RenderingContext, Servo, ServoBuilder, WebView,
    WebViewBuilder, WebViewPoint, WheelDelta, WheelEvent, WheelMode,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Delegate {
    loaded: Cell<bool>,
    frames: Cell<u64>,
}
impl servo::WebViewDelegate for Delegate {
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        self.loaded.set(status == LoadStatus::Complete);
    }
    fn notify_new_frame_ready(&self, _: WebView) {
        self.frames.set(self.frames.get() + 1);
    }
}
fn spin(servo: &Servo, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "renderer did not produce a frame"
        );
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn evaluate(servo: &Servo, view: &WebView, source: &str) -> JSValue {
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    view.evaluate_javascript(source, move |value| {
        *output.borrow_mut() = Some(value.unwrap());
    });
    spin(servo, || result.borrow().is_some());
    result.take().unwrap()
}
fn summary(mut data: Vec<f64>) -> serde_json::Value {
    data.sort_by(f64::total_cmp);
    serde_json::json!({"samples":data.len(),"median_ms":data[data.len()/2],"p95_ms":data[data.len()*95/100],"max_ms":data[data.len()-1]})
}

#[test]
#[ignore = "native scroll benchmark; requires software OpenGL; run with --nocapture"]
fn benchmark_native_wheel_scrolling() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let markup = format!("<!doctype html><meta charset=utf-8><title>Native scroll benchmark</title><style>body{{margin:0;font:16px sans-serif;background:#f1f4f8}}article{{margin:12px;padding:16px;background:white;border-radius:8px;border:1px solid #ddd}}h2{{margin:0 0 8px;color:#234}}</style>{}",
        (0..2000).map(|index|format!("<article><h2>Article {index}</h2><p>Long-form text with <a href='#'>a link</a>, rounded cards, borders, and enough layout to exercise native scrolling.</p></article>")).collect::<String>());
    let page = cyberdog_core::Page::new(
        "https://benchmark.invalid/",
        "https://benchmark.invalid/",
        "Scroll benchmark",
        &markup,
        &markup,
        200,
        "text/html",
        false,
        vec![],
        false,
        vec![],
        vec![],
    );
    let pages = Arc::new(Mutex::new(HashMap::new()));
    let presentation = "cdpage://view/scroll-benchmark";
    protocol::remember(
        &pages,
        presentation,
        protocol::present_document(&page, presentation),
    );
    let context = Rc::new(
        offscreen::ActionRenderingContext::new(winit::dpi::PhysicalSize::new(1000, 700)).unwrap(),
    );
    context.make_current().unwrap();
    let servo = ServoBuilder::default()
        .protocol_registry(protocol::register(pages))
        .build();
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse(presentation).unwrap())
        .delegate(delegate.clone())
        .build();
    view.show();
    view.set_focused(true);
    spin(&servo, || {
        delegate.loaded.get() && delegate.frames.get() > 0
    });
    view.paint();
    assert_eq!(
        evaluate(&servo, &view, "document.querySelectorAll('article').length"),
        JSValue::Number(2000.0)
    );
    let mut results = serde_json::Map::new();
    for (mode, javascript_enabled) in [("dom_wheel", true), ("script_free_compositor", false)] {
        let mut latency = Vec::new();
        let mut paint = Vec::new();
        for index in 0..66 {
            let before = delegate.frames.get();
            let start = Instant::now();
            scrolling::dispatch(
                &view,
                InputEvent::Wheel(WheelEvent::new(
                    WheelDelta {
                        x: 0.0,
                        y: -120.0,
                        z: 0.0,
                        mode: WheelMode::DeltaPixel,
                    },
                    WebViewPoint::Device(servo::DevicePoint::new(500.0, 350.0)),
                    Modifiers::empty(),
                )),
                javascript_enabled,
            );
            spin(&servo, || delegate.frames.get() > before);
            let painting = Instant::now();
            context.make_current().unwrap();
            view.paint();
            if index >= 6 {
                paint.push(painting.elapsed().as_secs_f64() * 1000.0);
                latency.push(start.elapsed().as_secs_f64() * 1000.0);
            }
        }
        results.insert(mode.into(), serde_json::json!({"wheel_to_next_painted_frame":summary(latency), "paint_cpu":summary(paint)}));
    }
    let scrolled = evaluate(&servo, &view, "window.scrollY");
    assert!(
        matches!(scrolled, JSValue::Number(y) if y > 500.0),
        "wheel did not move page: {scrolled:?}"
    );
    // Keep cancellable wheel events on live pages.
    evaluate(&servo, &view, "window.prevented=0;window.cancelWheel=e=>{window.prevented++;e.preventDefault()};document.addEventListener('wheel',window.cancelWheel,{passive:false})");
    let previous = evaluate(&servo, &view, "window.scrollY");
    scrolling::dispatch(
        &view,
        InputEvent::Wheel(WheelEvent::new(
            WheelDelta {
                x: 0.0,
                y: -120.0,
                z: 0.0,
                mode: WheelMode::DeltaPixel,
            },
            WebViewPoint::Device(servo::DevicePoint::new(500.0, 350.0)),
            Modifiers::empty(),
        )),
        true,
    );
    let deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < deadline {
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        evaluate(&servo, &view, "window.prevented"),
        JSValue::Number(1.0)
    );
    assert_eq!(evaluate(&servo, &view, "window.scrollY"), previous);
    // The compositor still hit-tests nested scrolling areas.
    let before = delegate.frames.get();
    evaluate(&servo, &view, "document.removeEventListener('wheel',window.cancelWheel);const box=document.createElement('div');box.id='nested';box.style='position:fixed;left:100px;top:50px;width:250px;height:150px;overflow:auto;background:white';box.innerHTML='<div style=height:2000px>Nested scroll</div>';document.body.append(box)");
    spin(&servo, || delegate.frames.get() > before);
    view.paint();
    let before = delegate.frames.get();
    scrolling::dispatch(
        &view,
        InputEvent::Wheel(WheelEvent::new(
            WheelDelta {
                x: 0.0,
                y: -120.0,
                z: 0.0,
                mode: WheelMode::DeltaPixel,
            },
            WebViewPoint::Device(servo::DevicePoint::new(200.0, 100.0)),
            Modifiers::empty(),
        )),
        false,
    );
    spin(&servo, || delegate.frames.get() > before);
    view.paint();
    assert!(
        matches!(evaluate(&servo, &view, "document.getElementById('nested').scrollTop"), JSValue::Number(y) if y>0.0)
    );
    assert_eq!(evaluate(&servo, &view, "window.scrollY"), previous);
    let idle_frames = delegate.frames.get();
    let deadline = Instant::now() + Duration::from_millis(200);
    while Instant::now() < deadline {
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
    println!(
        "SCROLL_BENCH {}",
        serde_json::json!({
            "rows":2000,"viewport":[1000,700],"modes":results,
            "idle_new_frames_200ms":delegate.frames.get()-idle_frames,
            "scope":"Software offscreen renderer; 1 ms event-loop polling. Excludes desktop chrome, OS compositor and physical display latency."
        })
    );
}
