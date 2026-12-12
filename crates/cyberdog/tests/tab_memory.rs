//! Exercise the real Servo memory reporter with a local document. This needs
//! the same software OpenGL adapter as the explicit interaction worker tests.

#[path = "../src/shell/interaction/offscreen.rs"]
mod offscreen;

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use servo::profile_traits::mem::{MemoryReportResult, ReportKind};
use servo::{LoadStatus, RenderingContext, ServoBuilder, WebView, WebViewBuilder, WebViewDelegate};
use servo_base::generic_channel::GenericCallback;
use winit::dpi::PhysicalSize;

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[derive(Default)]
struct Delegate {
    loaded: Cell<bool>,
}
impl WebViewDelegate for Delegate {
    fn notify_load_status_changed(&self, _: WebView, status: LoadStatus) {
        if status == LoadStatus::Complete {
            self.loaded.set(true);
        }
    }
}

#[test]
#[ignore = "requires an OpenGL software adapter"]
fn real_servo_report_attributes_positive_dom_and_layout_allocations_to_document() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let fixture = Fixture(std::env::temp_dir().join(format!(
        "cyberdog-memory-renderer-{}-{}.html",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    )));
    fs::write(
        &fixture.0,
        format!(
            "<!doctype html><title>Memory fixture</title><style>p{{padding:4px}}</style>{}",
            "<p>DOM and layout allocation measured by Servo.</p>".repeat(400)
        ),
    )
    .unwrap();
    let url = url::Url::from_file_path(&fixture.0).unwrap();
    let context =
        Rc::new(offscreen::ActionRenderingContext::new(PhysicalSize::new(800, 600)).unwrap());
    context.make_current().unwrap();
    let servo = ServoBuilder::default().build();
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(&servo, context)
        .url(url.clone())
        .delegate(delegate.clone())
        .build();
    view.show();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !delegate.loaded.get() {
        assert!(Instant::now() < deadline, "local document failed to load");
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(5));
    }

    let pending = Arc::new(Mutex::new(None));
    let delivered = pending.clone();
    let callback = GenericCallback::new(move |result: Result<MemoryReportResult, _>| {
        *delivered.lock().unwrap() = Some(result.unwrap());
    })
    .unwrap();
    servo.create_memory_report(callback);
    let report = loop {
        if let Some(report) = pending.lock().unwrap().take() {
            break report;
        }
        assert!(Instant::now() < deadline, "memory reporter did not return");
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(5));
    };
    let prefix = format!("url({url})");
    let allocations: usize = report
        .results
        .iter()
        .flat_map(|process| &process.reports)
        .filter(|report| {
            report.path.first() == Some(&prefix)
                && !matches!(report.kind, ReportKind::NonExplicitSize)
        })
        .map(|report| report.size)
        .sum();
    assert!(allocations > 0, "no attributable allocations: {report:?}");
}
