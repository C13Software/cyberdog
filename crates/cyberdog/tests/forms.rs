//! Exercise native form controls with website JavaScript disabled.
#![allow(dead_code)]
#[path = "../src/shell/find.rs"]
mod find;
#[path = "../src/shell/form_fill.rs"]
mod form_fill;
#[path = "../src/shell/forms.rs"]
mod forms;
#[path = "../src/shell/interaction/offscreen.rs"]
mod offscreen;
#[path = "../src/shell/protocol.rs"]
mod protocol;

use cyberdog_core::FormSubmission;
use servo::{JSValue, LoadStatus, RenderingContext, Servo, ServoBuilder, WebView, WebViewBuilder};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PRESENTATION: &str = "cdpage://view/forms";
const SOURCE: &str = "https://html.duckduckgo.com/html/";

#[derive(Default)]
struct Delegate {
    loaded: Cell<bool>,
    typer: Rc<form_fill::Typer>,
    result: Rc<RefCell<Option<Result<(FormSubmission, bool), String>>>>,
}
impl servo::WebViewDelegate for Delegate {
    fn notify_input_event_handled(
        &self,
        view: WebView,
        id: servo::InputEventId,
        _: servo::InputEventResult,
    ) {
        self.typer.input_handled(&view, id);
    }

    fn notify_load_status_changed(&self, view: WebView, status: LoadStatus) {
        self.loaded.set(status == LoadStatus::Complete);
        if matches!(status, LoadStatus::HeadParsed | LoadStatus::Complete) {
            view.evaluate_javascript(forms::install(SOURCE, PRESENTATION), |_| {});
        }
    }
    fn request_navigation(&self, view: WebView, request: servo::NavigationRequest) {
        if request.url.scheme() != "cdform" {
            request.allow();
            return;
        }
        request.deny();
        let result = self.result.clone();
        view.evaluate_javascript(forms::TAKE, move |value| {
            *result.borrow_mut() = Some(forms::submission(value.unwrap()));
        });
    }
}
#[track_caller]
fn spin(servo: &Servo, until: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !until() {
        assert!(Instant::now() < deadline, "renderer timed out");
        servo.spin_event_loop();
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn evaluate(servo: &Servo, view: &WebView, script: &str) -> JSValue {
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    view.evaluate_javascript(script, move |value| {
        *output.borrow_mut() = Some(value.unwrap())
    });
    spin(servo, || result.borrow().is_some());
    result.take().unwrap()
}

fn fill(
    servo: &Servo,
    view: &WebView,
    delegate: &Delegate,
    selector: &str,
    text: &str,
) -> Result<cyberdog_core::FormFillResult, String> {
    let (reply, receive) = std::sync::mpsc::sync_channel(1);
    let task = cyberdog_core::FormFillTask {
        tab_id: 1,
        fill: cyberdog_core::FormFill {
            generation: 0,
            selector: selector.into(),
            text: text.into(),
        },
        cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        reply,
    };
    delegate.typer.start(view, task, Rc::new(|| true));
    let result = RefCell::new(None);
    spin(servo, || {
        delegate.typer.pump(view);
        if let Ok(value) = receive.try_recv() {
            *result.borrow_mut() = Some(value);
        }
        result.borrow().is_some()
    });
    result.into_inner().unwrap()
}

#[test]
#[ignore = "requires an OpenGL software adapter"]
fn native_search_click_enter_and_form_overrides_preserve_successful_controls() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let markup = r#"<!doctype html><title>HTML search</title>
<form id='search' action='/html/' method='post'>
<input name='q' id='query' required><input name='hidden' value='kept' type='hidden'>
<input name='check' value='yes' type='checkbox' checked><input name='unchecked' type='checkbox'>
<input name='disabled' value='skip' disabled><fieldset disabled><input name='nested' value='skip'></fieldset>
<select name='tag' multiple><option selected>a</option><option selected>b</option></select>
<input name='b' type='submit' id='search-button' value='Search'>
<button id='override' name='go' value='1' formaction='/alternate?old=1' formmethod='get' formtarget='_blank'>GET</button>
</form><form id='empty-action' method='get'><input name='q' value='empty action'></form>
<script>window.siteScriptRan=true</script>"#;
    let page = cyberdog_core::rewrite_html(markup, SOURCE).unwrap();
    let pages = Arc::new(Mutex::new(HashMap::new()));
    protocol::remember(
        &pages,
        PRESENTATION,
        protocol::present_document(&page, PRESENTATION),
    );
    let context = Rc::new(
        offscreen::ActionRenderingContext::new(winit::dpi::PhysicalSize::new(800, 600)).unwrap(),
    );
    context.make_current().unwrap();
    let servo = ServoBuilder::default()
        .protocol_registry(protocol::register(pages))
        .build();
    let delegate = Rc::new(Delegate::default());
    let view = WebViewBuilder::new(&servo, context)
        .url(url::Url::parse(PRESENTATION).unwrap())
        .delegate(delegate.clone())
        .build();
    view.show();
    view.set_focused(true);
    spin(&servo, || delegate.loaded.get());
    assert_eq!(
        evaluate(&servo, &view, "typeof window.siteScriptRan"),
        JSValue::String("undefined".into())
    );
    // Native validation prevents empty required inputs from submitting.
    evaluate(
        &servo,
        &view,
        "document.getElementById('search-button').click()",
    );
    assert!(delegate.result.borrow().is_none());
    evaluate(&servo, &view, "window.inputEvents=[];document.getElementById('query').addEventListener('input',e=>window.inputEvents.push(e.isTrusted));document.getElementById('query').value='replace this'");
    let typed = fill(&servo, &view, &delegate, "#query", "two words & 猫").unwrap();
    assert_eq!(typed.characters, "two words & 猫".chars().count());
    assert!(!typed.submission_requested);
    assert!(
        delegate.result.borrow().is_none(),
        "typing must not submit the form"
    );
    assert_eq!(
        evaluate(&servo, &view, "document.getElementById('query').value"),
        JSValue::String("two words & 猫".into())
    );
    assert_eq!(
        evaluate(
            &servo,
            &view,
            "window.inputEvents.length>1 && window.inputEvents.every(Boolean)"
        ),
        JSValue::Boolean(true)
    );
    for selector in [
        "input",
        "[name=hidden]",
        "[name=disabled]",
        "[name=nested]",
        "#missing",
        "[",
    ] {
        assert!(
            fill(&servo, &view, &delegate, selector, "do not type").is_err(),
            "{selector}"
        );
    }
    evaluate(
        &servo,
        &view,
        "document.getElementById('search-button').click()",
    );
    spin(&servo, || delegate.result.borrow().is_some());
    let (post, new_tab) = delegate.result.take().unwrap().unwrap();
    assert!(!new_tab);
    assert_eq!(post.url, SOURCE);
    assert_eq!(post.method, "POST");
    let fields: Vec<_> = url::form_urlencoded::parse(post.body.as_bytes())
        .into_owned()
        .collect();
    assert_eq!(
        fields,
        [
            ("q", "two words & 猫"),
            ("hidden", "kept"),
            ("check", "yes"),
            ("tag", "a"),
            ("tag", "b"),
            ("b", "Search")
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
    );
    evaluate(&servo, &view, "document.getElementById('query').focus()");
    for state in [servo::KeyState::Down, servo::KeyState::Up] {
        view.notify_input_event(servo::InputEvent::Keyboard(
            servo::KeyboardEvent::new_without_event(
                state,
                servo::Key::Named(servo::NamedKey::Enter),
                servo::Code::Enter,
                servo::Location::Standard,
                servo::Modifiers::empty(),
                false,
                false,
            ),
        ));
    }
    spin(&servo, || delegate.result.borrow().is_some());
    let (enter, _) = delegate.result.take().unwrap().unwrap();
    assert_eq!(enter.body, post.body);
    // An input handler moving focus must stop the remaining characters.
    evaluate(&servo, &view, "document.getElementById('query').addEventListener('input',()=>document.querySelector('#empty-action input').focus(),{once:true})");
    assert!(fill(&servo, &view, &delegate, "#query", "must not spill").is_err());
    assert_eq!(
        evaluate(
            &servo,
            &view,
            "document.querySelector('#empty-action input').value"
        ),
        JSValue::String("empty action".into())
    );
    fill(&servo, &view, &delegate, "#query", "two words & 猫").unwrap();
    evaluate(&servo, &view, "document.getElementById('override').click()");
    spin(&servo, || delegate.result.borrow().is_some());
    let (get, new_tab) = delegate.result.take().unwrap().unwrap();
    assert!(new_tab);
    assert_eq!(get.method, "GET");
    assert!(get.body.is_empty());
    let url = url::Url::parse(&get.url).unwrap();
    assert_eq!(url.path(), "/alternate");
    let fields: Vec<_> = url.query_pairs().into_owned().collect();
    assert!(fields.contains(&("q".into(), "two words & 猫".into())));
    assert!(fields.contains(&("go".into(), "1".into())));
    assert!(!fields.iter().any(|(key, _)| key == "old" || key == "b"));
    evaluate(
        &servo,
        &view,
        "document.getElementById('empty-action').requestSubmit()",
    );
    spin(&servo, || delegate.result.borrow().is_some());
    let (empty_action, _) = delegate.result.take().unwrap().unwrap();
    assert_eq!(
        empty_action.url,
        "https://html.duckduckgo.com/html/?q=empty+action"
    );

    evaluate(
        &servo,
        &view,
        r#"document.body.insertAdjacentHTML('beforeend', '<section><p>APPLE <b>Vision</b> Pro</p><div hidden><p>apple vision pro</p></div><p style="margin-top:1200px">apple vision pro</p><p>literal [x]+ and 猫</p></section>')"#,
    );
    let search = |query: &str, direction: i32, clear: bool| {
        let JSValue::String(json) = evaluate(&servo, &view, &find::script(query, direction, clear))
        else {
            panic!("find did not return JSON");
        };
        serde_json::from_str::<serde_json::Value>(&json).unwrap()
    };
    let result = search("apple vision pro", 0, false);
    assert_eq!(result["total"], 2);
    assert_eq!(result["index"], 1);
    assert_eq!(
        evaluate(&servo, &view, "getSelection().toString()"),
        JSValue::String("APPLE Vision Pro".into())
    );
    assert_eq!(search("apple vision pro", 1, false)["index"], 2);
    assert_eq!(
        evaluate(&servo, &view, "window.scrollY>0"),
        JSValue::Boolean(true)
    );
    assert_eq!(search("apple vision pro", 1, false)["index"], 1);
    assert_eq!(search("apple vision pro", -1, false)["index"], 2);
    assert_eq!(search("[x]+", 0, false)["total"], 1);
    assert_eq!(search("猫", 0, false)["total"], 1);
    assert_eq!(search("not present anywhere", 0, false)["total"], 0);
    assert_eq!(search("", 0, true)["total"], 0);
    assert_eq!(
        evaluate(&servo, &view, "getSelection().toString()"),
        JSValue::String(String::new())
    );
    assert_eq!(
        evaluate(&servo, &view, "typeof window.siteScriptRan"),
        JSValue::String("undefined".into())
    );
}
