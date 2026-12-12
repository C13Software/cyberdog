//! Regression for a StyleThread stack overflow in unoptimized nested layout.
//! This runs in its own test executable because a stack overflow aborts it.
#![allow(dead_code)]
#[path = "../src/shell/interaction/offscreen.rs"]
mod offscreen;
#[path = "../src/shell/preferences.rs"]
mod preferences;

use glow::HasContext;
use servo::{JSValue, LoadStatus, RenderingContext, Servo, ServoBuilder, WebView, WebViewBuilder};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Delegate {
    loaded: Cell<bool>,
    frames: Cell<usize>,
}
impl servo::WebViewDelegate for Delegate {
    fn show_console_message(&self, _: WebView, level: servo::ConsoleLogLevel, message: String) {
        eprintln!(
            "LIVE_CONSOLE {level:?} {}",
            message.chars().take(1200).collect::<String>()
        );
    }
    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        eprintln!("LIVE_RENDERER_CRASH {reason}");
    }
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        self.loaded.set(status == LoadStatus::Complete);
    }
    fn notify_new_frame_ready(&self, _: WebView) {
        self.frames.set(self.frames.get() + 1);
    }
}
fn spin(servo: &Servo, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "layout did not finish");
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn evaluate(servo: &Servo, view: &WebView, source: &str) -> JSValue {
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    view.evaluate_javascript(source, move |value| {
        *output.borrow_mut() = Some(value.unwrap())
    });
    spin(servo, || result.borrow().is_some());
    result.take().unwrap()
}

#[test]
#[ignore = "requires a software OpenGL adapter; exercises real parallel layout"]
fn javascript_results_with_nested_blocks_layout_resize_and_scroll() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let context = Rc::new(
        offscreen::ActionRenderingContext::new(winit::dpi::PhysicalSize::new(1000, 700)).unwrap(),
    );
    context.make_current().unwrap();
    // Match the desktop's three layout participants; serial layout hides the bug.
    let servo = ServoBuilder::default()
        .preferences(servo::Preferences {
            layout_threads: 3,
            ..preferences::browser_preferences()
        })
        .build();
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(&servo, context.clone())
        .url(url::Url::parse("about:blank").unwrap())
        .delegate(delegate.clone())
        .build();
    view.show();
    spin(&servo, || delegate.loaded.get());
    // A search-like result list inserted by JavaScript, with nested block
    // wrappers and siblings so Rayon recursively splits actual layout work.
    assert_eq!(
        evaluate(
            &servo,
            &view,
            r##"(()=>{
        document.head.innerHTML='<style>body{font:16px sans-serif;margin:8px}.wrapper{padding:1px}article{padding:8px}p{margin:4px}</style>';
        let parent=document.body;
        for(let level=0;level<64;level++){
            for(let sibling=0;sibling<4;sibling++){
                const block=document.createElement('div');block.textContent='Context '+level+' / '+sibling;parent.append(block);
            }
            const wrapper=document.createElement('div');wrapper.className='wrapper';parent.append(wrapper);parent=wrapper;
        }
        for(let index=0;index<30;index++){
            const result=document.createElement('article');result.innerHTML='<h2>Search result '+index+'</h2><p>A result with <a href="#">a link</a> and an inline description.</p>';parent.append(result);
        }
        return document.querySelectorAll('article').length;
    })()"##
        ),
        JSValue::Number(30.0)
    );
    spin(&servo, || delegate.frames.get() > 0);
    assert_eq!(
        evaluate(
            &servo,
            &view,
            "document.querySelector('article:last-child').getBoundingClientRect().height > 0"
        ),
        JSValue::Boolean(true)
    );
    context.make_current().unwrap();
    view.paint();
    for width in [720, 1100, 800] {
        view.resize(winit::dpi::PhysicalSize::new(width, 700));
        assert_eq!(
            evaluate(
                &servo,
                &view,
                "document.querySelector('article:last-child').getBoundingClientRect().height > 0"
            ),
            JSValue::Boolean(true)
        );
        context.make_current().unwrap();
        view.paint();
    }
    assert_eq!(
        evaluate(&servo, &view, "window.scrollTo(0,500); window.scrollY > 0"),
        JSValue::Boolean(true)
    );
    assert_eq!(
        evaluate(&servo, &view, "document.querySelectorAll('article').length"),
        JSValue::Number(30.0)
    );
    // Real native observer callbacks, including a viewport crossing. A mere
    // stub avoids ReferenceError but breaks lazy loading when users scroll.
    assert_eq!(
        evaluate(&servo, &view, "typeof IntersectionObserver"),
        JSValue::String("function".into())
    );
    evaluate(&servo, &view, "window.observations=[];window.observerTarget=document.createElement('div');observerTarget.style='position:absolute;top:0;left:0;width:40px;height:40px;background:red';document.body.append(observerTarget);window.nativeObserver=new IntersectionObserver(entries=>observations.push(entries[0].isIntersecting));nativeObserver.observe(observerTarget)");
    spin(&servo, || {
        evaluate(&servo, &view, "observations.includes(false)") == JSValue::Boolean(true)
    });
    evaluate(&servo, &view, "window.scrollTo(0,0)");
    spin(&servo, || {
        evaluate(&servo, &view, "observations.includes(true)") == JSValue::Boolean(true)
    });
    evaluate(
        &servo,
        &view,
        "nativeObserver.disconnect();observerTarget.remove()",
    );

    // Optional live-site smoke check, kept out of the deterministic regression.
    // It uses this isolated renderer's fresh session, never the user's profile.
    if let Ok(url) = std::env::var("CYBERDOG_LAYOUT_SMOKE_URL") {
        delegate.loaded.set(false);
        view.load(url::Url::parse(&url).unwrap());
        spin(&servo, || delegate.loaded.get());
        let settle_until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < settle_until {
            servo.spin_event_loop();
            context.make_current().unwrap();
            view.paint();
            std::thread::sleep(Duration::from_millis(16));
        }
        let report = evaluate(
            &servo,
            &view,
            r#"JSON.stringify({url:location.href,title:document.title,headings:document.querySelectorAll('h3').length,text:document.body.innerText.slice(0,500)})"#,
        );
        println!("LIVE_LAYOUT_SMOKE {report:?}");
        println!(
            "LIVE_DOM {:?}",
            evaluate(
                &servo,
                &view,
                r#"JSON.stringify({text:document.body.textContent.length,scripts:document.scripts.length,main:Array.from(document.querySelectorAll('main,article,section,#app,#site-content')).slice(0,10).map(e=>({tag:e.tagName,id:e.id,text:e.textContent.length,display:getComputedStyle(e).display,visibility:getComputedStyle(e).visibility,height:e.getBoundingClientRect().height})),body:document.body.outerHTML.slice(0,1500)})"#
            )
        );
        for index in 0..20 {
            let tick = Instant::now();
            view.notify_input_event(servo::InputEvent::Wheel(servo::WheelEvent::new(
                servo::WheelDelta {
                    x: 0.0,
                    y: -150.0,
                    z: 0.0,
                    mode: servo::WheelMode::DeltaPixel,
                },
                servo::WebViewPoint::Device(servo::DevicePoint::new(400.0, 350.0)),
                servo::Modifiers::empty(),
            )));
            let until = Instant::now() + Duration::from_millis(100);
            while Instant::now() < until {
                servo.spin_event_loop();
                context.make_current().unwrap();
                view.paint();
                std::thread::sleep(Duration::from_millis(16));
            }
            let state = evaluate(&servo, &view, "JSON.stringify({ready:document.readyState,y:scrollY,height:document.documentElement.scrollHeight,text:document.body.innerText.length})");
            println!(
                "LIVE_SCROLL {index} elapsed_ms={} {state:?}",
                tick.elapsed().as_millis()
            );
            if index % 5 == 0 {
                context.prepare_for_rendering();
                let size = context.size();
                let mut pixels = vec![0; size.width as usize * size.height as usize * 4];
                unsafe {
                    context.glow_gl_api().read_pixels(
                        0,
                        0,
                        size.width as i32,
                        size.height as i32,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut pixels)),
                    );
                }
                let content = pixels
                    .chunks_exact(4)
                    .filter(|p| p[..3].iter().any(|v| *v < 240))
                    .count();
                println!(
                    "LIVE_PIXELS {index} nonwhite={content}/{}",
                    pixels.len() / 4
                );
                assert!(content > 100, "live page became blank while scrolling");
            }
        }
        context.make_current().unwrap();
        view.paint();
    }
}
