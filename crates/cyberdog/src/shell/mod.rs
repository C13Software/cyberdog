//! Desktop host. Browser content owns page input; chrome owns only its controls.

mod agent;
mod bookmarks;
mod chrome;
mod edit;
mod find;
mod form_fill;
mod forms;
mod input;
mod interaction;
mod menu;
mod preferences;
mod protocol;
mod scrollbars;
mod scrolling;
mod site_data;
mod tab_memory;
mod telemetry;
mod transfers;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use chrome::Chrome;
use cyberdog_core::{Browser, Page};
use egui_glow::EguiGlow;
use euclid::Scale;
use servo::{
    OffscreenRenderingContext, RenderingContext, Servo, ServoBuilder, WebView, WebViewBuilder,
    WindowRenderingContext,
};
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Window, WindowId};

use protocol::{present_document, remember};

#[derive(Clone, Copy, Default)]
pub(crate) struct RectPoints {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

pub(crate) enum Cmd {
    Go(u64, String),
    SubmitForm(u64, u64, cyberdog_core::FormSubmission),
    RejectLiveForm(u64, String),
    Back(u64),
    Forward(u64),
    Reload(u64),
    ReloadWithJavascript(u64),
    ReloadWithoutJavascript(u64),
    Reprocess(u64),
    Stop(u64),
    Js(u64, String),
    NewTab,
    SelectTab(u64),
    CloseTab(u64),
    OpenBookmarks,
    OpenSettings,
    SaveScript(String, String),
    DeleteScript(String),
    EnableScript(String, bool),
    ReloadScripts,
    SaveOptions(cyberdog_core::BrowserOptions),
    ClearData(cyberdog_core::ClearData),
    SaveJavascriptSite(cyberdog_core::JavascriptSiteRule),
    DeleteJavascriptSite(String),
    Api(cyberdog_core::AgentApiAction),
    ReadAgentActivity,
    OpenFind,
    Find(String, i32, bool),
}

enum UserEvent {
    Wake,
    Shutdown,
    Browser,
    FormFill(cyberdog_core::FormFillTask),
    Agent(cyberdog_core::AgentTask),
    ClearData(cyberdog_core::ClearDataTask),
    SettingsResult(Result<String, String>),
    ApiResult(Result<cyberdog_core::AgentApiResult, String>),
    AgentActivity(cyberdog_core::AgentActivitySnapshot),
    FindResult {
        sequence: u64,
        tab_id: u64,
        generation: u64,
        url: String,
        result: Result<String, String>,
    },
    LiveAction {
        tab_id: u64,
        action: cyberdog_core::LiveAction,
    },
    Menu(String),
    Repaint(std::time::Instant),
    FormSubmitted {
        tab_id: u64,
        generation: u64,
        presentation_url: String,
        result: Result<(cyberdog_core::FormSubmission, bool), String>,
    },
    InteractionClassified {
        gesture_id: u64,
        target: Option<interaction::TargetSnapshot>,
    },
}

pub fn run(browser: Arc<Browser>, initial: Option<String>, headless: bool) -> Result<(), String> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut builder = EventLoop::<UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    if headless {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder
            .with_activation_policy(ActivationPolicy::Prohibited)
            .with_default_menu(false)
            .with_activate_ignoring_other_apps(false);
    }
    let event_loop = builder.build().map_err(|err| err.to_string())?;
    let waker = Waker(event_loop.create_proxy(), Arc::new(AtomicBool::new(false)));
    let proxy = waker.0.clone();
    browser.add_listener(Arc::new(move |event| {
        let event = match event {
            cyberdog_core::Event::ShutdownRequested => UserEvent::Shutdown,
            cyberdog_core::Event::LiveAction { tab_id, action } => UserEvent::LiveAction {
                tab_id: *tab_id,
                action: *action,
            },
            _ => UserEvent::Browser,
        };
        let _ = proxy.send_event(event);
    }));
    let fill_proxy = waker.0.clone();
    browser.set_form_fill_handler(Some(Arc::new(move |task| {
        let _ = fill_proxy.send_event(UserEvent::FormFill(task));
    })));
    let data_proxy = waker.0.clone();
    let agent_proxy = waker.0.clone();
    browser.set_agent_handler(Some(Arc::new(move |task| {
        let _ = agent_proxy.send_event(UserEvent::Agent(task));
    })));
    browser.set_clear_data_handler(Some(Arc::new(move |task| {
        let _ = data_proxy.send_event(UserEvent::ClearData(task));
    })));
    // winit installs its launch menu during startup. Install ours after resumed.
    let menu = None;
    let proxy = waker.0.clone();
    muda::MenuEvent::set_event_handler(Some(move |event: muda::MenuEvent| {
        let _ = proxy.send_event(UserEvent::Menu(event.id.as_ref().to_owned()));
    }));
    let mut app = App {
        headless,
        browser,
        initial,
        waker,
        _menu: menu,
        state: None,
        auxiliary: HashMap::new(),
        focused: None,
        repaint_at: None,
        error: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|err| err.to_string())?;
    app.browser.set_form_fill_handler(None);
    app.browser.set_agent_handler(None);
    app.browser.set_clear_data_handler(None);
    app.browser.set_renderer_available(false);
    muda::MenuEvent::set_event_handler(None::<fn(muda::MenuEvent)>);
    match app.error.take() {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

struct App {
    headless: bool,
    browser: Arc<Browser>,
    initial: Option<String>,
    waker: Waker,
    _menu: Option<menu::MacMenu>,
    state: Option<Rc<Host>>,
    auxiliary: HashMap<WindowId, Auxiliary>,
    focused: Option<WindowId>,
    repaint_at: Option<std::time::Instant>,
    error: Option<String>,
}

struct TabView {
    webview: WebView,
    offscreen: Rc<OffscreenRenderingContext>,
    fingerprint: Cell<u64>,
    generation: Cell<u64>,
    javascript_enabled: Cell<bool>,
    pending_script_free: RefCell<Option<(String, bool, u64)>>,
    history: RefCell<(Vec<Url>, usize)>,
    typer: Rc<form_fill::Typer>,
    transfers: RefCell<transfers::Transfers>,
    document_url: RefCell<String>,
    viewport: Cell<PhysicalSize<u32>>,
    needs_paint: Cell<bool>,
    scrollbars: RefCell<scrollbars::Scrollbars>,
    telemetry: Rc<RefCell<telemetry::ResourceTelemetry>>,
}

impl TabView {
    fn history_step(&self, back: bool) -> Option<usize> {
        if !self.javascript_enabled.get() {
            return None;
        }
        let (entries, current) = &*self.history.borrow();
        live_history_step(entries, *current, back)
    }
}

/// Skip private presentation documents that were unloaded during mode changes.
fn live_history_step(entries: &[Url], current: usize, back: bool) -> Option<usize> {
    let public = |index: usize| {
        entries
            .get(index)
            .is_some_and(|url| matches!(url.scheme(), "http" | "https"))
    };
    if back {
        (0..current.min(entries.len()))
            .rev()
            .find(|&index| public(index))
            .map(|index| current - index)
    } else {
        (current.saturating_add(1)..entries.len())
            .find(|&index| public(index))
            .map(|index| index - current)
    }
}

struct DeferredGesture {
    tab_id: u64,
    generation: u64,
    page: Page,
    inputs: Vec<servo::InputEvent>,
    cancel: Option<servo::InputEvent>,
    key: Option<servo::Code>,
}

struct Host {
    headless: bool,
    agent: Rc<agent::Agent>,
    window: Window,
    servo: Servo,
    window_context: Rc<WindowRenderingContext>,
    views: RefCell<HashMap<u64, Rc<TabView>>>,
    suspended_urls: RefCell<HashMap<u64, String>>,
    egui: RefCell<EguiGlow>,
    browser: Arc<Browser>,
    cmds: Sender<Cmd>,
    incoming: Receiver<Cmd>,
    done: Sender<(u64, Result<(), String>)>,
    results: Receiver<(u64, Result<(), String>)>,
    waker: Waker,
    pages: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    chrome: RefCell<Chrome>,
    memory: RefCell<tab_memory::TabMemory>,
    resource_loader: transfers::ResourceLoader,
    seq: Cell<u64>,
    find_seq: Cell<u64>,
    active: Cell<u64>,
    page: Cell<RectPoints>,
    cursor: Cell<PhysicalPosition<f64>>,
    modifiers: Cell<winit::keyboard::ModifiersState>,
    page_drag: Cell<bool>,
    gesture_start: Cell<Option<PhysicalPosition<f64>>>,
    gesture_seq: Cell<u64>,
    gestures: RefCell<HashMap<u64, DeferredGesture>>,
    pending_keys: RefCell<HashMap<servo::Code, u64>>,
    suppressed_keys: RefCell<HashSet<servo::Code>>,
}

impl Host {
    fn open(
        event_loop: &ActiveEventLoop,
        browser: Arc<Browser>,
        waker: Waker,
        initial: Option<String>,
        headless: bool,
    ) -> Result<Rc<Self>, String> {
        let window = event_loop
            .create_window(window_attributes())
            .map_err(|err| err.to_string())?;
        let display = event_loop.display_handle().map_err(|err| err.to_string())?;
        let handle = window.window_handle().map_err(|err| err.to_string())?;
        let size = window.inner_size();
        let window_context = Rc::new(
            WindowRenderingContext::new(display, handle, size).map_err(|err| format!("{err:?}"))?,
        );
        window_context
            .make_current()
            .map_err(|err| format!("{err:?}"))?;
        let pages = Arc::new(Mutex::new(HashMap::new()));
        remember(
            &pages,
            "cdpage://view/0",
            b"<!DOCTYPE html><title>CyberDog</title>".to_vec(),
        );
        let servo = ServoBuilder::default()
            .preferences(preferences::browser_preferences())
            .event_loop_waker(Box::new(waker.clone()))
            .protocol_registry(protocol::register(pages.clone()))
            .build();
        servo.setup_logging();
        let egui = EguiGlow::new(
            event_loop,
            window_context.glow_gl_api(),
            None,
            Some(window.scale_factor() as f32),
            false,
        );
        chrome::install_fonts(&egui.egui_ctx);
        chrome::install_visuals(&egui.egui_ctx);
        install_repaint_waker(&egui.egui_ctx, waker.0.clone());
        let (cmds, incoming) = mpsc::channel();
        let (done, results) = mpsc::channel();
        let host = Rc::new(Self {
            headless,
            agent: Rc::new(agent::Agent::default()),
            window,
            servo,
            window_context,
            views: RefCell::new(HashMap::new()),
            suspended_urls: RefCell::new(HashMap::new()),
            egui: RefCell::new(egui),
            chrome: RefCell::new(Chrome::new(browser.js_draft())),
            memory: RefCell::new(tab_memory::TabMemory::new()),
            resource_loader: transfers::ResourceLoader::new(browser.clone(), waker.clone())?,
            browser,
            cmds,
            incoming,
            done,
            results,
            waker,
            pages,
            seq: Cell::new(0),
            find_seq: Cell::new(0),
            active: Cell::new(0),
            page: Cell::new(RectPoints::default()),
            cursor: Cell::new(PhysicalPosition::default()),
            modifiers: Cell::new(winit::keyboard::ModifiersState::empty()),
            page_drag: Cell::new(false),
            gesture_start: Cell::new(None),
            gesture_seq: Cell::new(0),
            gestures: RefCell::new(HashMap::new()),
            pending_keys: RefCell::new(HashMap::new()),
            suppressed_keys: RefCell::new(HashSet::new()),
        });
        host.browser.set_renderer_available(true);
        host.publish();
        if let Some(url) = initial {
            let _ = host.cmds.send(Cmd::Go(host.browser.active_tab_id(), url));
        }
        host.servo.spin_event_loop();
        host.pump_form_typing();
        host.window.set_visible(!headless);
        host.window.request_redraw();
        Ok(host)
    }

    fn pump_form_typing(self: &Rc<Self>) {
        for view in self.views.borrow().values() {
            view.typer.pump(&view.webview);
        }
        self.agent.pump(self);
    }

    fn clear_renderer_data(
        &self,
        options: &cyberdog_core::ClearData,
    ) -> cyberdog_core::ClearDataResult {
        let mut result = site_data::clear(&self.servo, options);
        if options.history {
            for view in self.views.borrow().values() {
                view.webview.clear_session_history();
            }
        }
        if options.background_tabs {
            let _ = self.window_context.make_current();
            let active = self.browser.active_tab_id();
            let mut views = self.views.borrow_mut();
            let background: Vec<_> = views.keys().copied().filter(|id| *id != active).collect();
            for id in background {
                if let Some(view) = views.remove(&id) {
                    view.typer.cancel("Background tab released");
                    view.transfers.borrow_mut().stop();
                    let url = view.document_url.borrow().clone();
                    if view.javascript_enabled.get() {
                        self.suspended_urls.borrow_mut().insert(id, url.clone());
                    }
                    self.pages.lock().unwrap().remove(&url);
                    self.browser.clear_activity_in_tab(id);
                    result.background_tabs_released += 1;
                }
            }
        }
        result
    }

    fn manage_settings(&self, cmd: Cmd) {
        let browser = self.browser.clone();
        let proxy = self.waker.0.clone();
        std::thread::spawn(move || {
            if matches!(cmd, Cmd::ReadAgentActivity) {
                let _ = proxy.send_event(UserEvent::AgentActivity(browser.agent_activity(500)));
                return;
            }
            if let Cmd::Api(action) = cmd {
                let result = browser
                    .control_agent_api(action)
                    .map_err(|error| error.to_string());
                let _ = proxy.send_event(UserEvent::ApiResult(result));
                return;
            }
            let result = match cmd {
                Cmd::SaveJavascriptSite(rule) => browser.save_javascript_site(rule).map(|_| "JavaScript site rule saved. Applies on navigation or reload.".into()),
                Cmd::DeleteJavascriptSite(host) => browser.delete_javascript_site(&host).map(|_| "JavaScript site rule removed. Existing live tabs stay on until switched off.".into()),
                Cmd::SaveScript(name, source) => browser
                    .save_script(&name, &source)
                    .map(|_| "Script saved and loaded. Reprocess a page to apply it.".into()),
                Cmd::DeleteScript(name) => browser
                    .delete_script(&name)
                    .map(|_| "Custom script removed; bundled overrides are restored.".into()),
                Cmd::EnableScript(name, enabled) => browser
                    .set_script_enabled(&name, enabled)
                    .map(|_| "Script setting saved.".into()),
                Cmd::ReloadScripts => browser.reload_scripts().map(|_| "Scripts reloaded.".into()),
                Cmd::SaveOptions(options) => browser
                    .update_options(options)
                    .map(|_| "Browsing preferences saved.".into()),
                Cmd::ClearData(options) => {
                    let selected = options.clone();
                    browser.clear_data(options).map(|result| {
                        if selected.background_tabs {
                            format!(
                                "Released {} background tabs. They reload when selected.",
                                result.background_tabs_released
                            )
                        } else if selected.history {
                            "Back/forward history cleared. Current pages were kept.".into()
                        } else if selected.site_data {
                            "Cookies and web storage cleared.".into()
                        } else {
                            "HTTP cache cleared.".into()
                        }
                    })
                }
                _ => return,
            }
            .map_err(|error| error.to_string());
            let _ = proxy.send_event(UserEvent::SettingsResult(result));
        });
    }

    fn active_view(&self) -> Option<Rc<TabView>> {
        self.views
            .borrow()
            .get(&self.browser.active_tab_id())
            .cloned()
    }

    fn create_view(
        self: &Rc<Self>,
        id: u64,
        request: Option<servo::CreateNewWebViewRequest>,
    ) -> Rc<TabView> {
        let _ = self.window_context.make_current();
        let size = PhysicalSize::new(1, 1);
        let offscreen = Rc::new(self.window_context.offscreen_context(size));
        let telemetry = Rc::new(RefCell::new(telemetry::ResourceTelemetry::new(
            String::new(),
        )));
        let delegate = Rc::new(TabDelegate {
            host: Rc::downgrade(self),
            tab_id: id,
            telemetry: telemetry.clone(),
        });
        let initial_page = self.browser.page_shared_in_tab(id);
        let mut initial_url = String::new();
        let mut initial_fingerprint = 0;
        let builder = if let Some(request) = request {
            request.builder(offscreen.clone())
        } else {
            // Set the initial document on the builder. A load queued immediately
            // after creating about:blank can race Servo's asynchronous startup.
            let mut builder = WebViewBuilder::new(&self.servo, offscreen.clone());
            if let Some(page) = &initial_page {
                let seq = self.seq.get() + 1;
                self.seq.set(seq);
                initial_url = format!("cdpage://view/{seq}");
                remember(
                    &self.pages,
                    &initial_url,
                    present_document(page, &initial_url),
                );
                initial_fingerprint = fingerprint(page);
                builder = builder.url(Url::parse(&initial_url).unwrap());
            }
            builder
        };
        telemetry.borrow_mut().reset(initial_url.clone());
        let webview = builder
            .hidpi_scale_factor(Scale::new(self.window.scale_factor() as f32))
            .delegate(delegate)
            .clipboard_delegate(Rc::new(edit::PageClipboard::new()))
            .build();
        let view = Rc::new(TabView {
            webview,
            offscreen,
            fingerprint: Cell::new(initial_fingerprint),
            generation: Cell::new(self.browser.page_generation_in_tab(id).unwrap_or(0)),
            javascript_enabled: Cell::new(false),
            pending_script_free: RefCell::new(None),
            history: RefCell::new((Vec::new(), 0)),
            typer: Rc::new(form_fill::Typer::default()),
            transfers: RefCell::new(transfers::Transfers::new()),
            document_url: RefCell::new(initial_url),
            viewport: Cell::new(size),
            needs_paint: Cell::new(true),
            scrollbars: RefCell::new(scrollbars::Scrollbars::new(id)),
            telemetry,
        });
        self.views.borrow_mut().insert(id, view.clone());
        view
    }

    /// Keep a live Servo document for each tab, preserving its scroll position and focus.
    fn publish(self: &Rc<Self>) {
        let _ = self.window_context.make_current();
        let tabs = self.browser.tabs();
        let ids: HashSet<_> = tabs.entries.iter().map(|entry| entry.id).collect();
        let closed_urls: Vec<_> = self
            .views
            .borrow()
            .iter()
            .filter(|(id, _)| !ids.contains(id))
            .map(|(_, view)| view.document_url.borrow().clone())
            .collect();
        self.views.borrow_mut().retain(|id, _| ids.contains(id));
        self.suspended_urls
            .borrow_mut()
            .retain(|id, _| ids.contains(id));
        for url in closed_urls {
            self.pages.lock().unwrap().remove(&url);
        }
        let switched = self.active.replace(tabs.active_id) != tabs.active_id;
        for entry in &tabs.entries {
            // End the immutable borrow before create_view inserts into the map.
            let existing = self.views.borrow().get(&entry.id).cloned();
            // A discarded/background tab needs no renderer until selected.
            if existing.is_none() && entry.id != tabs.active_id {
                continue;
            }
            let resume = if existing.is_none() {
                self.suspended_urls.borrow_mut().remove(&entry.id)
            } else {
                None
            };
            let view = existing.unwrap_or_else(|| self.create_view(entry.id, None));
            let Some(page) = self.browser.page_shared_in_tab(entry.id) else {
                continue;
            };
            let mark = fingerprint(&page);
            let generation = self.browser.page_generation_in_tab(entry.id).unwrap_or(0);
            // A failed form submission must leave the entered values and the
            // current document intact so the user can correct or retry it.
            if !entry.loading
                && view.fingerprint.get() == mark
                && self.browser.last_error_in_tab(entry.id).is_some()
            {
                view.generation.set(generation);
            }
            let changed = view.fingerprint.get() != mark || view.generation.get() != generation;
            if view.javascript_enabled.get() && !entry.javascript_enabled && entry.loading {
                // A manual switch-off during another navigation unloads the old
                // scripts without replacing the user's pending destination.
                view.javascript_enabled.set(false);
                view.fingerprint.set(0);
                view.webview.load(Url::parse("about:blank").unwrap());
            } else if view.javascript_enabled.get()
                && !entry.javascript_enabled
                && !changed
                && !entry.loading
            {
                // Unload scripts immediately, then clean the URL actually being viewed.
                let location = view.document_url.borrow().clone();
                view.javascript_enabled.set(false);
                view.fingerprint.set(0);
                view.webview.load(Url::parse("about:blank").unwrap());
                self.start_navigation(Cmd::Go(entry.id, location));
            } else if !entry.loading
                && (changed || (entry.javascript_enabled && !view.javascript_enabled.get()))
            {
                view.fingerprint.set(mark);
                view.generation.set(generation);
                let target = resume.as_deref().unwrap_or(if page.javascript_required {
                    &page.requested_url
                } else {
                    &page.url
                });
                if entry.javascript_enabled
                    && !page.blocked
                    && Url::parse(target).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
                {
                    self.load_with_javascript(entry.id, target);
                } else if changed {
                    view.javascript_enabled.set(false);
                    *view.transfers.borrow_mut() = transfers::Transfers::new();
                    view.scrollbars.borrow_mut().reset();
                    let old_url = view.document_url.borrow().clone();
                    let id = self.seq.get() + 1;
                    self.seq.set(id);
                    let url = format!("cdpage://view/{id}");
                    remember(&self.pages, &url, present_document(&page, &url));
                    *view.document_url.borrow_mut() = url.clone();
                    view.telemetry.borrow_mut().reset(url.clone());
                    view.webview.load(Url::parse(&url).unwrap());
                    if !old_url.is_empty() {
                        self.pages.lock().unwrap().remove(&old_url);
                    }
                }
            }
            if entry.id == tabs.active_id {
                if page.javascript_required && !view.javascript_enabled.get() {
                    self.chrome
                        .borrow_mut()
                        .offer_javascript_reload(entry.id, generation);
                }
                view.webview.show();
                if switched {
                    view.scrollbars.borrow().mark_dirty();
                    view.webview.set_focused(false);
                }
                self.window.set_title(&format!(
                    "{} | CyberDog",
                    if entry.title.is_empty() {
                        &entry.url
                    } else {
                        &entry.title
                    }
                ));
            } else {
                view.webview.set_focused(false);
                view.webview.hide();
            }
        }
        if switched {
            self.page_drag.set(false);
            let mut chrome = self.chrome.borrow_mut();
            chrome.address_focused = false;
            self.egui.borrow().egui_ctx.memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
        }
        self.window.request_redraw();
    }

    /// Hold the default activation until the trusted inspector classifies it.
    /// In particular, an anchor's native href must not race its JS fallback.
    fn defer_user_action(
        &self,
        keyboard: bool,
        input: servo::InputEvent,
        cancel: Option<servo::InputEvent>,
    ) -> bool {
        let tab_id = self.browser.active_tab_id();
        let Some((generation, page)) = self.browser.interaction_snapshot_in_tab(tab_id) else {
            return false;
        };
        if self
            .active_view()
            .is_some_and(|view| view.javascript_enabled.get())
            || !Url::parse(&page.url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
            || page.blocked
            || !interaction::may_have_fallback(&page.source_html)
        {
            return false;
        }
        let Some(view) = self.active_view() else {
            return false;
        };
        let scale = self.window.scale_factor();
        let rect = self.page.get();
        let cursor = self.cursor.get();
        let script = if keyboard {
            interaction::inspect_focused_script()
        } else {
            interaction::inspect_script(
                cursor.x / scale - rect.left as f64,
                cursor.y / scale - rect.top as f64,
            )
        };
        let key = match &input {
            servo::InputEvent::Keyboard(event) => Some(event.event.code),
            _ => None,
        };
        let gesture_id = self.gesture_seq.get().wrapping_add(1);
        self.gesture_seq.set(gesture_id);
        self.gestures.borrow_mut().insert(
            gesture_id,
            DeferredGesture {
                tab_id,
                generation,
                page,
                inputs: vec![input],
                cancel,
                key,
            },
        );
        if let Some(key) = key {
            self.pending_keys.borrow_mut().insert(key, gesture_id);
        }
        let proxy = self.waker.0.clone();
        view.webview.evaluate_javascript(script, move |result| {
            let target = result.ok().and_then(interaction::target_snapshot);
            let _ = proxy.send_event(UserEvent::InteractionClassified { gesture_id, target });
        });
        true
    }

    /// A keyup may arrive while its keydown is awaiting classification.
    fn buffer_activation_key(&self, input: &servo::InputEvent) -> bool {
        let servo::InputEvent::Keyboard(key) = input else {
            return false;
        };
        let code = key.event.code;
        if key.event.state == servo::KeyState::Up {
            if self.suppressed_keys.borrow_mut().remove(&code) {
                return true;
            }
            let pending = self.pending_keys.borrow_mut().remove(&code);
            if let Some(gesture) =
                pending.and_then(|id| self.gestures.borrow_mut().remove(&id).map(|g| (id, g)))
            {
                let (id, mut gesture) = gesture;
                gesture.inputs.push(input.clone());
                self.gestures.borrow_mut().insert(id, gesture);
                return true;
            }
        } else if self.pending_keys.borrow().contains_key(&code)
            || self.suppressed_keys.borrow().contains(&code)
        {
            return true;
        }
        false
    }

    fn resolve_native_gesture(&self, gesture: &DeferredGesture, consume: bool) {
        if let Some(code) = gesture.key {
            self.pending_keys.borrow_mut().remove(&code);
            let released = gesture.inputs.iter().any(|input| {
                matches!(input,
                servo::InputEvent::Keyboard(key) if key.event.state == servo::KeyState::Up)
            });
            if consume && !released {
                self.suppressed_keys.borrow_mut().insert(code);
            }
        }
        let Some(view) = self.views.borrow().get(&gesture.tab_id).cloned() else {
            return;
        };
        if consume {
            if let Some(cancel) = &gesture.cancel {
                view.webview.notify_input_event(cancel.clone());
            }
        } else {
            for event in &gesture.inputs {
                view.webview.notify_input_event(event.clone());
            }
        }
    }

    fn drain_results(&self) {
        while let Ok((id, result)) = self.results.try_recv() {
            if id == self.browser.active_tab_id()
                && !result.as_ref().is_err_and(|err| err == "superseded")
            {
                self.chrome
                    .borrow_mut()
                    .set_status(result.err().unwrap_or_default());
            }
        }
    }

    fn reload_with_javascript(&self, id: u64) {
        let Some(page) = self.browser.page_in_tab(id) else {
            return;
        };
        let Some(view) = self.views.borrow().get(&id).cloned() else {
            return;
        };
        if view.javascript_enabled.get() {
            view.telemetry
                .borrow_mut()
                .reset(view.document_url.borrow().clone());
            view.webview.reload();
            return;
        }
        let location = if page.javascript_required {
            page.requested_url
        } else {
            page.url
        };
        self.load_with_javascript(id, &location);
    }

    fn load_with_javascript(&self, id: u64, location: &str) {
        let Some(view) = self.views.borrow().get(&id).cloned() else {
            return;
        };
        let Ok(url) = Url::parse(&location) else {
            return;
        };
        if self.browser.is_url_blocked(&url) || !matches!(url.scheme(), "http" | "https") {
            return;
        }
        let previous = view.document_url.borrow().clone();
        if previous.starts_with("cdpage:") {
            self.pages.lock().unwrap().remove(&previous);
        }
        self.browser.stop_in_tab(id);
        view.generation.set(
            self.browser
                .interaction_snapshot_in_tab(id)
                .map_or(0, |(generation, _)| generation),
        );
        view.javascript_enabled.set(true);
        view.transfers.borrow_mut().stop();
        view.telemetry.borrow_mut().reset(url.to_string());
        view.scrollbars.borrow_mut().reset();
        *view.document_url.borrow_mut() = url.to_string();
        view.webview.load(url);
        self.chrome.borrow_mut().set_status(String::new());
        self.window.request_redraw();
    }

    fn start_navigation(&self, cmd: Cmd) {
        let browser = self.browser.clone();
        let done = self.done.clone();
        let waker = self.waker.clone();
        // Stop is handled synchronously, even while a fetch is blocked on the network.
        if let Cmd::Stop(id) = cmd {
            browser.stop_in_tab(id);
            if let Some(view) = self.views.borrow().get(&id) {
                view.transfers.borrow_mut().stop();
                view.generation.set(
                    browser
                        .interaction_snapshot_in_tab(id)
                        .map_or(0, |(generation, _)| generation),
                );
                view.telemetry
                    .borrow_mut()
                    .load_status(servo::LoadStatus::Stopped);
            }
            return;
        }
        std::thread::Builder::new()
            .name("cyberdog-nav".into())
            .spawn(move || {
                let (id, result) = match cmd {
                    Cmd::SubmitForm(id, generation, form) => (
                        id,
                        browser.submit_form_in_tab(id, generation, form).map(|_| ()),
                    ),
                    Cmd::Go(id, url) => (id, browser.navigate_in_tab(id, &url).map(|_| ())),
                    Cmd::RejectLiveForm(id, url) => {
                        (id, browser.reject_live_form_in_tab(id, &url).map(|_| ()))
                    }
                    Cmd::Back(id) => (id, browser.back_in_tab(id).map(|_| ())),
                    Cmd::Forward(id) => (id, browser.forward_in_tab(id).map(|_| ())),
                    Cmd::Reload(id) => (id, browser.reload_in_tab(id).map(|_| ())),
                    Cmd::Reprocess(id) => (id, browser.reprocess_in_tab(id).map(|_| ())),
                    Cmd::Js(id, source) => {
                        (id, browser.run_js_in_tab(id, &source, 2000).map(|_| ()))
                    }
                    _ => return,
                };
                let _ = done.send((id, result.map_err(|err| err.to_string())));
                waker.wake_up();
            })
            .expect("navigation thread");
    }

    fn find_in_page(&self, query: String, direction: i32, clear: bool) {
        let sequence = self.find_seq.get() + 1;
        self.find_seq.set(sequence);
        let tab_id = self.browser.active_tab_id();
        let Some(view) = self.active_view() else {
            return;
        };
        let generation = self.browser.page_generation_in_tab(tab_id).unwrap_or(0);
        let url = view.document_url.borrow().clone();
        let proxy = self.waker.0.clone();
        view.webview
            .evaluate_javascript(find::script(&query, direction, clear), move |value| {
                let result = match value {
                    Ok(servo::JSValue::String(value)) => Ok(value),
                    _ => Err("Could not search this document".into()),
                };
                let _ = proxy.send_event(UserEvent::FindResult {
                    sequence,
                    tab_id,
                    generation,
                    url,
                    result,
                });
            });
    }
}

fn fingerprint(page: &Page) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    page.url.hash(&mut hasher);
    page.html.hash(&mut hasher);
    page.content_type.hash(&mut hasher);
    page.rewritten.hash(&mut hasher);
    hasher.finish()
}

fn window_attributes() -> winit::window::WindowAttributes {
    let attributes = Window::default_attributes()
        .with_title("CyberDog")
        .with_inner_size(LogicalSize::new(1180.0, 800.0))
        .with_min_inner_size(LogicalSize::new(720.0, 480.0))
        .with_visible(false);
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::WindowAttributesExtMacOS;
        // AppKit handles titlebar drags and double-click zoom before winit can
        // route them to egui. Keep the client toolbar below that native region
        // so address editing and toolbar buttons receive their mouse events.
        attributes
            .with_titlebar_transparent(false)
            .with_fullsize_content_view(false)
            .with_title_hidden(false)
            .with_movable_by_window_background(false)
    }
    #[cfg(not(target_os = "macos"))]
    attributes
}

#[derive(Clone)]
struct Waker(EventLoopProxy<UserEvent>, Arc<AtomicBool>);
impl Waker {
    fn wake_up(&self) {
        // Resource-heavy pages can produce thousands of wake requests. One
        // queued wake drains Servo's ready messages; avoid starving OS input.
        if !self.1.swap(true, Ordering::AcqRel) {
            if self.0.send_event(UserEvent::Wake).is_err() {
                self.1.store(false, Ordering::Release);
            }
        }
    }
}
impl servo::EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn servo::EventLoopWaker> {
        Box::new(self.clone())
    }
    fn wake(&self) {
        self.wake_up();
    }
}

struct TabDelegate {
    host: Weak<Host>,
    tab_id: u64,
    telemetry: Rc<RefCell<telemetry::ResourceTelemetry>>,
}
impl servo::WebViewDelegate for TabDelegate {
    fn show_embedder_control(&self, _: WebView, control: servo::EmbedderControl) {
        if let Some(host) = self.host.upgrade() {
            if let servo::EmbedderControl::FilePicker(picker) = control {
                host.agent.file_picker(picker);
            }
        }
    }
    fn notify_input_event_handled(
        &self,
        webview: WebView,
        id: servo::InputEventId,
        _: servo::InputEventResult,
    ) {
        if let Some(host) = self.host.upgrade() {
            let view = host.views.borrow().get(&self.tab_id).cloned();
            if let Some(view) = view {
                view.typer.input_handled(&webview, id);
                host.agent.input_handled(id);
            }
        }
    }

    fn notify_history_changed(&self, _: WebView, entries: Vec<Url>, current: usize) {
        if let Some(host) = self.host.upgrade() {
            if let Some(view) = host.views.borrow().get(&self.tab_id) {
                *view.history.borrow_mut() = (entries, current);
            }
            host.window.request_redraw();
        }
    }

    fn notify_load_status_changed(&self, webview: WebView, status: servo::LoadStatus) {
        self.telemetry.borrow_mut().load_status(status);
        if status == servo::LoadStatus::Complete {
            if let Some(host) = self.host.upgrade() {
                let view = host.views.borrow().get(&self.tab_id).cloned();
                if let Some((url, can_reload, generation)) =
                    view.and_then(|view| view.pending_script_free.borrow_mut().take())
                {
                    if host.browser.page_generation_in_tab(self.tab_id) == Some(generation) {
                        let command = if can_reload {
                            Cmd::Go(self.tab_id, url)
                        } else {
                            Cmd::RejectLiveForm(self.tab_id, url)
                        };
                        let _ = host.cmds.send(command);
                        host.waker.wake_up();
                    }
                }
            }
        }
        if matches!(
            status,
            servo::LoadStatus::HeadParsed | servo::LoadStatus::Complete
        ) {
            if let Some(host) = self.host.upgrade() {
                if let (Some(view), Some(page)) = (
                    host.views.borrow().get(&self.tab_id),
                    host.browser.page_in_tab(self.tab_id),
                ) {
                    if !view.javascript_enabled.get() {
                        webview.evaluate_javascript(
                            forms::install(&page.url, &view.document_url.borrow()),
                            |_| {},
                        );
                    }
                }
            }
        }
        if let Some(host) = self.host.upgrade() {
            host.window.request_redraw();
        }
    }
    fn notify_url_changed(&self, _: WebView, url: Url) {
        if let Some(host) = self.host.upgrade() {
            if let Some(view) = host.views.borrow().get(&self.tab_id) {
                if view.javascript_enabled.get() && matches!(url.scheme(), "http" | "https") {
                    *view.document_url.borrow_mut() = url.to_string();
                    view.telemetry
                        .borrow_mut()
                        .set_document_url(url.to_string());
                }
            }
            host.window.request_redraw();
        }
    }
    fn notify_new_frame_ready(&self, _: WebView) {
        if let Some(host) = self.host.upgrade() {
            if let Some(view) = host.views.borrow().get(&self.tab_id) {
                view.needs_paint.set(true);
                view.scrollbars.borrow().mark_dirty();
            }
            host.window.request_redraw();
        }
    }
    fn request_navigation(&self, webview: WebView, request: servo::NavigationRequest) {
        let Some(host) = self.host.upgrade() else {
            request.deny();
            return;
        };
        let url = request.url.clone();
        if url.scheme() == "cdform" {
            request.deny();
            let Some(view) = host.views.borrow().get(&self.tab_id).cloned() else {
                return;
            };
            if view.javascript_enabled.get() {
                return;
            }
            let Some((generation, _)) = host.browser.interaction_snapshot_in_tab(self.tab_id)
            else {
                return;
            };
            let presentation_url = view.document_url.borrow().clone();
            let tab_id = self.tab_id;
            let proxy = host.waker.0.clone();
            webview.evaluate_javascript(forms::TAKE, move |value| {
                let result = value
                    .map_err(|_| "Could not read form submission".to_owned())
                    .and_then(forms::submission);
                let _ = proxy.send_event(UserEvent::FormSubmitted {
                    tab_id,
                    generation,
                    presentation_url,
                    result,
                });
            });
            return;
        }
        if url.scheme() == "javascript" {
            if host
                .views
                .borrow()
                .get(&self.tab_id)
                .is_some_and(|view| view.javascript_enabled.get())
            {
                request.allow();
            } else {
                request.deny();
            }
            return;
        }
        if matches!(url.scheme(), "http" | "https")
            && host
                .views
                .borrow()
                .get(&self.tab_id)
                .is_some_and(|view| view.javascript_enabled.get())
        {
            if host.browser.is_url_blocked(&url) {
                self.telemetry.borrow_mut().resource(&url, true);
                request.deny();
            } else {
                // This callback also covers iframes. Only main-document load
                // notifications may reset the tab's loading indicator.
                request.allow();
            }
            return;
        }
        let mut internal_url = url.clone();
        internal_url.set_fragment(None);
        if url.as_str() == "about:blank"
            || host.views.borrow().get(&self.tab_id).is_some_and(|view| {
                view.document_url.borrow().split('#').next() == Some(internal_url.as_str())
            })
        {
            request.allow();
            return;
        }
        request.deny();
        let destination = if url.scheme() == "cdpage" {
            // A fragment opened in another tab still refers to the public page,
            // never to the private presentation scheme.
            let source_id = host.views.borrow().iter().find_map(|(id, view)| {
                (*view.document_url.borrow() == internal_url.as_str()).then_some(*id)
            });
            let Some(source) = source_id.and_then(|id| host.browser.page_in_tab(id)) else {
                return;
            };
            let Ok(mut destination) = Url::parse(&source.url) else {
                return;
            };
            destination.set_fragment(url.fragment());
            destination.to_string()
        } else {
            url.to_string()
        };
        let _ = host.cmds.send(Cmd::Go(self.tab_id, destination));
        host.waker.wake_up();
    }
    fn load_web_resource(&self, _: WebView, load: servo::WebResourceLoad) {
        if let Some(host) = self.host.upgrade() {
            let url = load.request().url.as_url();
            // NavigationRequest does not identify child frames. The network
            // hook does, including redirects, before the destination can run JS.
            let leaving_live = host
                .views
                .borrow()
                .get(&self.tab_id)
                .is_some_and(|view| view.javascript_enabled.get())
                .then(|| protocol::script_free_destination(&host.browser, self.tab_id, &load))
                .flatten();
            if let Some((destination, can_reload)) = leaving_live {
                if let Some(view) = host.views.borrow().get(&self.tab_id) {
                    *view.pending_script_free.borrow_mut() = Some((
                        destination,
                        can_reload,
                        host.browser
                            .page_generation_in_tab(self.tab_id)
                            .unwrap_or(0),
                    ));
                }
                protocol::finish_script_free_transition(load);
                return;
            }
            if matches!(url.scheme(), "http" | "https") {
                self.telemetry
                    .borrow_mut()
                    .resource(url, host.browser.is_url_blocked(url));
            }
            let blocked = host.browser.is_url_blocked(url);
            let view = host.views.borrow().get(&self.tab_id).cloned();
            if !blocked
                && view
                    .as_ref()
                    .is_some_and(|view| !view.javascript_enabled.get())
                && matches!(url.scheme(), "http" | "https")
                && matches!(
                    load.request().method,
                    http::Method::GET | http::Method::HEAD
                )
            {
                view.unwrap()
                    .transfers
                    .borrow_mut()
                    .load(&host.resource_loader, load);
            } else {
                protocol::enforce_resource_policy(&host.browser, load);
            }
        }
    }
    fn notify_cursor_changed(&self, _: WebView, cursor: servo::Cursor) {
        if let Some(host) = self.host.upgrade() {
            if host.browser.active_tab_id() == self.tab_id
                && input::page_point(
                    host.cursor.get(),
                    host.page.get(),
                    host.window.scale_factor(),
                )
                .is_some()
            {
                host.window
                    .set_cursor_visible(input::cursor_icon(cursor).is_some());
                if let Some(icon) = input::cursor_icon(cursor) {
                    host.window.set_cursor(icon);
                }
            }
        }
    }
    fn request_create_new(&self, _: WebView, request: servo::CreateNewWebViewRequest) {
        if let Some(host) = self.host.upgrade() {
            let id = host.browser.new_tab();
            let view = host.create_view(id, Some(request));
            if let Some(page) = host.browser.page_in_tab(id) {
                view.fingerprint.set(fingerprint(&page));
            }
            host.waker.wake_up();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuxiliaryKind {
    Bookmarks,
    Settings,
}
struct Auxiliary {
    window: Window,
    context: Rc<WindowRenderingContext>,
    egui: EguiGlow,
    kind: AuxiliaryKind,
    bookmarks: bookmarks::BookmarkManager,
}
impl Auxiliary {
    fn open(
        event_loop: &ActiveEventLoop,
        kind: AuxiliaryKind,
        waker: &Waker,
    ) -> Result<Self, String> {
        let (title, size) = match kind {
            AuxiliaryKind::Bookmarks => ("Bookmarks | CyberDog", LogicalSize::new(860.0, 620.0)),
            AuxiliaryKind::Settings => ("Settings | CyberDog", LogicalSize::new(620.0, 680.0)),
        };
        let attributes = Window::default_attributes()
            .with_title(title)
            .with_inner_size(size)
            .with_min_inner_size(LogicalSize::new(650.0, 460.0))
            .with_visible(false);
        let window = event_loop
            .create_window(attributes)
            .map_err(|err| err.to_string())?;
        let context = Rc::new(
            WindowRenderingContext::new(
                event_loop.display_handle().map_err(|err| err.to_string())?,
                window.window_handle().map_err(|err| err.to_string())?,
                window.inner_size(),
            )
            .map_err(|err| format!("{err:?}"))?,
        );
        let egui = EguiGlow::new(
            event_loop,
            context.glow_gl_api(),
            None,
            Some(window.scale_factor() as f32),
            false,
        );
        chrome::install_fonts(&egui.egui_ctx);
        chrome::install_visuals(&egui.egui_ctx);
        install_repaint_waker(&egui.egui_ctx, waker.0.clone());
        window.set_visible(true);
        window.focus_window();
        Ok(Self {
            window,
            context,
            egui,
            kind,
            bookmarks: bookmarks::BookmarkManager::new(),
        })
    }
    fn paint(&mut self, host: &Host) {
        let _ = self.context.make_current();
        self.egui.run(&self.window, |ui| match self.kind {
            AuxiliaryKind::Bookmarks => self.bookmarks.show(ui, &host.browser, &host.cmds),
            AuxiliaryKind::Settings => {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(ui.visuals().panel_fill)
                            .inner_margin(24),
                    )
                    .show_inside(ui, |ui| {
                        host.chrome
                            .borrow_mut()
                            .settings_contents(ui, &host.browser, &host.cmds);
                    });
            }
        });
        self.context.prepare_for_rendering();
        egui_glow::painter::clear(
            self.context.glow_gl_api().as_ref(),
            self.window.inner_size().into(),
            egui::Rgba::from(self.egui.egui_ctx.global_style().visuals.panel_fill).to_array(),
        );
        self.egui.paint(&self.window);
        self.context.present();
        if self.egui.egui_ctx.has_requested_repaint() {
            self.window.request_redraw();
        }
    }
}
impl Drop for Auxiliary {
    fn drop(&mut self) {
        let _ = self.context.make_current();
        self.egui.destroy();
    }
}

impl App {
    fn open_auxiliary(&mut self, event_loop: &ActiveEventLoop, kind: AuxiliaryKind) {
        if let Some(aux) = self.auxiliary.values().find(|aux| aux.kind == kind) {
            aux.window.set_visible(true);
            aux.window.focus_window();
            aux.window.request_redraw();
            return;
        }
        match Auxiliary::open(event_loop, kind, &self.waker) {
            Ok(aux) => {
                self.auxiliary.insert(aux.window.id(), aux);
            }
            Err(err) => {
                if let Some(host) = &self.state {
                    host.chrome.borrow_mut().set_status(err);
                }
            }
        }
    }
    fn process_commands(&mut self, event_loop: &ActiveEventLoop) {
        let Some(host) = self.state.clone() else {
            return;
        };
        let mut publish = false;
        while let Ok(cmd) = host.incoming.try_recv() {
            match cmd {
                Cmd::OpenFind => {
                    host.window.focus_window();
                    host.chrome.borrow_mut().open_find();
                }
                Cmd::Find(query, direction, clear) => host.find_in_page(query, direction, clear),
                Cmd::ReloadWithJavascript(id) => {
                    if let Err(err) = host.browser.set_javascript_in_tab(id, true) {
                        host.chrome.borrow_mut().set_status(err.to_string());
                    }
                    publish = true;
                }
                Cmd::ReloadWithoutJavascript(id) => {
                    if let Err(error) = host.browser.set_javascript_in_tab(id, false) {
                        host.chrome.borrow_mut().set_status(error.to_string());
                    }
                    publish = true;
                }
                Cmd::Reload(id)
                    if host
                        .views
                        .borrow()
                        .get(&id)
                        .is_some_and(|view| view.javascript_enabled.get()) =>
                {
                    host.reload_with_javascript(id);
                }
                Cmd::Back(id) | Cmd::Forward(id) => {
                    let back = matches!(cmd, Cmd::Back(_));
                    let view = host.views.borrow().get(&id).cloned();
                    if let Some((view, step)) =
                        view.and_then(|view| view.history_step(back).map(|step| (view, step)))
                    {
                        if back {
                            view.webview.go_back(step);
                        } else {
                            view.webview.go_forward(step);
                        }
                    } else {
                        host.start_navigation(cmd);
                    }
                }
                Cmd::NewTab => {
                    host.window.focus_window();
                    host.browser.new_tab();
                    host.chrome.borrow_mut().focus_address = true;
                    publish = true;
                }
                Cmd::SelectTab(id) => {
                    if let Err(err) = host.browser.select_tab(id) {
                        host.chrome.borrow_mut().set_status(err.to_string());
                    }
                    publish = true;
                }
                Cmd::CloseTab(id) => {
                    if let Err(err) = host.browser.close_tab(id) {
                        host.chrome.borrow_mut().set_status(err.to_string());
                    }
                    publish = true;
                }
                Cmd::OpenBookmarks => self.open_auxiliary(event_loop, AuxiliaryKind::Bookmarks),
                Cmd::OpenSettings => self.open_auxiliary(event_loop, AuxiliaryKind::Settings),
                cmd @ (Cmd::SaveScript(..)
                | Cmd::DeleteScript(..)
                | Cmd::EnableScript(..)
                | Cmd::ReloadScripts
                | Cmd::SaveOptions(..)
                | Cmd::SaveJavascriptSite(..)
                | Cmd::DeleteJavascriptSite(..)
                | Cmd::Api(..)
                | Cmd::ReadAgentActivity
                | Cmd::ClearData(..)) => host.manage_settings(cmd),
                cmd => {
                    if matches!(cmd, Cmd::Go(..)) {
                        host.window.focus_window();
                    }
                    host.start_navigation(cmd);
                }
            }
        }
        let (bookmarks, settings) = {
            let mut chrome = host.chrome.borrow_mut();
            (
                std::mem::take(&mut chrome.show_bookmarks),
                std::mem::take(&mut chrome.show_settings),
            )
        };
        if bookmarks {
            self.open_auxiliary(event_loop, AuxiliaryKind::Bookmarks);
        }
        if settings {
            self.open_auxiliary(event_loop, AuxiliaryKind::Settings);
        }
        if publish {
            host.publish();
        }
    }
    fn handle_menu(&mut self, event_loop: &ActiveEventLoop, id: &str) {
        if id.starts_with("edit-") {
            if let Some(aux) = self.focused.and_then(|id| self.auxiliary.get_mut(&id)) {
                if edit::apply(&mut aux.egui, id) {
                    aux.window.request_redraw();
                }
            } else if let Some(host) = &self.state {
                if host.egui.borrow().egui_ctx.egui_wants_keyboard_input() {
                    edit::apply(&mut host.egui.borrow_mut(), id);
                } else if let Some(view) = host.active_view() {
                    if let Some(events) = edit::page_events(id) {
                        for event in events {
                            view.webview.notify_input_event(event);
                        }
                        let current = host.modifiers.get();
                        let command = if cfg!(target_os = "macos") {
                            winit::keyboard::ModifiersState::SUPER
                        } else {
                            winit::keyboard::ModifiersState::CONTROL
                        };
                        let mut synthetic = current | command;
                        if id == "edit-redo" {
                            synthetic |= winit::keyboard::ModifiersState::SHIFT;
                        }
                        for event in input::modifier_events(synthetic, current) {
                            view.webview.notify_input_event(event);
                        }
                        let _ = host.window_context.make_current();
                        host.servo.spin_event_loop();
                        host.pump_form_typing();
                    }
                }
                host.window.request_redraw();
            }
            return;
        }
        if id == "close" || id == "close-window" {
            if let Some(focused) = self.focused {
                if self.auxiliary.remove(&focused).is_some() {
                    return;
                }
            }
            if id == "close-window" {
                event_loop.exit();
                return;
            }
        }
        if let Some(host) = &self.state {
            menu::dispatch(id, &host.browser, &host.cmds, &mut host.chrome.borrow_mut());
            host.window.request_redraw();
        }
        self.process_commands(event_loop);
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        match Host::open(
            event_loop,
            self.browser.clone(),
            self.waker.clone(),
            self.initial.take(),
            self.headless,
        ) {
            Ok(host) => {
                self.focused = Some(host.window.id());
                self.state = Some(host);
                if !self.headless {
                    self._menu = menu::install();
                }
                self.process_commands(event_loop);
            }
            Err(err) => {
                self.error = Some(err);
                event_loop.exit();
            }
        }
    }
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        if matches!(event, UserEvent::Wake) {
            // Clear before pumping: work arriving during this pump must be
            // able to schedule the next turn without losing its wake-up.
            self.waker.1.store(false, Ordering::Release);
        }
        if matches!(event, UserEvent::Shutdown) {
            event_loop.exit();
            return;
        }
        if let UserEvent::Repaint(at) = event {
            self.repaint_at = Some(self.repaint_at.map_or(at, |old| old.min(at)));
            return;
        }
        if let UserEvent::Menu(id) = event {
            self.handle_menu(event_loop, &id);
            return;
        }
        let Some(host) = self.state.clone() else {
            return;
        };
        if let UserEvent::SettingsResult(result) = event {
            host.chrome
                .borrow_mut()
                .set_settings_result(result, &host.browser);
            for aux in self.auxiliary.values() {
                aux.window.request_redraw();
            }
            host.window.request_redraw();
            return;
        }
        if let UserEvent::ApiResult(result) = event {
            host.chrome.borrow_mut().set_api_result(result);
            for aux in self.auxiliary.values() {
                aux.window.request_redraw();
            }
            host.window.request_redraw();
            return;
        }
        if let UserEvent::AgentActivity(snapshot) = event {
            host.chrome.borrow_mut().set_agent_activity(snapshot);
            for aux in self.auxiliary.values() {aux.window.request_redraw();}
            host.window.request_redraw();
            return;
        }
        if let UserEvent::FindResult {
            sequence,
            tab_id,
            generation,
            url,
            result,
        } = event
        {
            if host.find_seq.get() == sequence
                && host.browser.active_tab_id() == tab_id
                && host.browser.page_generation_in_tab(tab_id) == Some(generation)
                && host
                    .views
                    .borrow()
                    .get(&tab_id)
                    .is_some_and(|view| *view.document_url.borrow() == url)
            {
                host.chrome.borrow_mut().set_find_result(result);
                host.window.request_redraw();
            }
            return;
        }
        if let UserEvent::ClearData(task) = event {
            let result = host.clear_renderer_data(&task.options);
            let _ = task.reply.send(Ok(result));
            host.window.request_redraw();
            return;
        }
        if let UserEvent::Agent(task) = event {
            host.agent.start(&host, task);
            host.window.request_redraw();
            return;
        }
        if let UserEvent::FormFill(task) = event {
            host.agent.cancel("Native typing started; observe again");
            let tab_id = task.tab_id;
            let generation = task.fill.generation;
            let Some(view) = host.views.borrow().get(&tab_id).cloned() else {
                let _ = task.reply.send(Err("Tab not found".into()));
                return;
            };
            let document_url = view.document_url.borrow().clone();
            let javascript = view.javascript_enabled.get();
            let weak = Rc::downgrade(&host);
            let current = Rc::new(move || {
                weak.upgrade().is_some_and(|host| {
                    host.browser.active_tab_id() == tab_id
                        && host.browser.document_is_current_in_tab(tab_id, generation)
                        && host.views.borrow().get(&tab_id).is_some_and(|view| {
                            *view.document_url.borrow() == document_url
                                && view.javascript_enabled.get() == javascript
                                && view.webview.load_status() == servo::LoadStatus::Complete
                        })
                })
            });
            if current() && !view.typer.active() {
                let mut chrome = host.chrome.borrow_mut();
                chrome.address_focused = false;
                chrome.focus_address = false;
                host.egui
                    .borrow()
                    .egui_ctx
                    .memory_mut(|memory| memory.surrender_focus(egui::Id::new("address")));
            }
            view.typer.start(&view.webview, task, current);
            host.window.request_redraw();
            return;
        }
        if let UserEvent::LiveAction { tab_id, action } = event {
            let command = match action {
                cyberdog_core::LiveAction::Back => Cmd::Back(tab_id),
                cyberdog_core::LiveAction::Forward => Cmd::Forward(tab_id),
                cyberdog_core::LiveAction::Reload => Cmd::Reload(tab_id),
            };
            let _ = host.cmds.send(command);
            self.process_commands(event_loop);
            host.window.request_redraw();
            return;
        }
        if let UserEvent::FormSubmitted {
            tab_id,
            generation,
            presentation_url,
            result,
        } = event
        {
            let current = host.views.borrow().get(&tab_id).is_some_and(|view| {
                !view.javascript_enabled.get() && *view.document_url.borrow() == presentation_url
            }) && host
                .browser
                .interaction_snapshot_in_tab(tab_id)
                .is_some_and(|(current, _)| current == generation);
            if !current {
                return;
            }
            match result {
                Ok((form, new_tab)) => {
                    let (target, generation) = if new_tab {
                        let target = host.browser.new_tab();
                        (
                            target,
                            host.browser.interaction_snapshot_in_tab(target).unwrap().0,
                        )
                    } else {
                        (tab_id, generation)
                    };
                    let _ = host.cmds.send(Cmd::SubmitForm(target, generation, form));
                }
                Err(error) if tab_id == host.browser.active_tab_id() => {
                    host.chrome.borrow_mut().set_status(error)
                }
                Err(_) => {}
            }
            self.process_commands(event_loop);
            host.window.request_redraw();
            return;
        }
        if let UserEvent::InteractionClassified { gesture_id, target } = event {
            let Some(gesture) = host.gestures.borrow_mut().remove(&gesture_id) else {
                return;
            };
            let DeferredGesture {
                tab_id,
                generation: expected_generation,
                page,
                ..
            } = &gesture;
            let tab_id = *tab_id;
            let current = host.browser.interaction_snapshot_in_tab(tab_id);
            let current = current.is_some_and(|(generation, current)| {
                generation == *expected_generation
                    && current.url == page.url
                    && current.html == page.html
                    && current.source_html == page.source_html
            });
            if !current {
                host.resolve_native_gesture(&gesture, true);
                return;
            }
            if target.is_none() {
                host.resolve_native_gesture(&gesture, false);
                host.servo.spin_event_loop();
                host.pump_form_typing();
                self.process_commands(event_loop);
                host.window.request_redraw();
                return;
            }
            host.resolve_native_gesture(&gesture, true);
            if tab_id == host.browser.active_tab_id() {
                host.chrome
                    .borrow_mut()
                    .offer_javascript_reload(tab_id, *expected_generation);
            }
            host.window.request_redraw();
            return;
        }
        let _ = host.window_context.make_current();
        host.drain_results();
        for view in host.views.borrow().values() {
            view.transfers.borrow_mut().drain();
        }
        if matches!(event, UserEvent::Browser) {
            host.publish();
            for aux in self.auxiliary.values() {
                aux.window.request_redraw();
            }
        }
        host.servo.spin_event_loop();
        host.pump_form_typing();
        self.process_commands(event_loop);
        host.window.request_redraw();
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.process_commands(event_loop);
        if let Some(host) = self.state.as_ref().filter(|host| host.headless) {
            host.servo.spin_event_loop();
            host.pump_form_typing();
            paint(host);
        }
        if let Some(at) = self.repaint_at {
            event_loop.set_control_flow(ControlFlow::WaitUntil(at));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            self.repaint_at = None;
            if let Some(host) = &self.state {
                host.window.request_redraw();
            }
            for aux in self.auxiliary.values() {
                aux.window.request_redraw();
            }
        }
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(host) = self.state.clone() else {
            return;
        };
        if matches!(event, WindowEvent::Focused(true)) {
            self.focused = Some(id);
        }
        if self.auxiliary.contains_key(&id) {
            if matches!(event, WindowEvent::CloseRequested) {
                self.auxiliary.remove(&id);
                return;
            }
            let aux = self.auxiliary.get_mut(&id).unwrap();
            let _ = aux.context.make_current();
            let response = aux.egui.on_window_event(&aux.window, &event);
            if response.repaint {
                aux.window.request_redraw();
            }
            match event {
                WindowEvent::RedrawRequested => aux.paint(&host),
                WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                    aux.context.resize(size);
                    aux.window.request_redraw();
                }
                _ => {}
            }
            self.process_commands(event_loop);
            host.window.request_redraw();
            return;
        }
        if id != host.window.id() {
            return;
        }
        let _ = host.window_context.make_current();
        host.servo.spin_event_loop();
        host.pump_form_typing();
        let pointer = match &event {
            WindowEvent::CursorMoved { position, .. } => *position,
            _ => host.cursor.get(),
        };
        let scale = host.window.scale_factor();
        let over_overlay = input::over_chrome_overlay(
            &host.egui.borrow().egui_ctx,
            egui::pos2((pointer.x / scale) as f32, (pointer.y / scale) as f32),
        );
        let overlay_open = host.chrome.borrow().overlay_open();
        if matches!(
            event,
            WindowEvent::KeyboardInput { .. }
                | WindowEvent::CursorMoved { .. }
                | WindowEvent::Ime(_)
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::Focused(false)
        ) {
            host.agent
                .cancel("Agent action interrupted by human input; observe again");
            for view in host.views.borrow().values() {
                view.typer
                    .cancel("Typing interrupted by human input; partially entered text may remain");
            }
        }
        let scrollbar_capture = host
            .active_view()
            .is_some_and(|view| view.scrollbars.borrow().capturing_pointer());
        let over_scrollbar = host.active_view().is_some_and(|view| {
            let position = host.cursor.get();
            let scale = host.window.scale_factor();
            view.scrollbars.borrow().hit_test(egui::pos2(
                (position.x / scale) as f32,
                (position.y / scale) as f32,
            ))
        });
        let over_page = input::page_point(
            host.cursor.get(),
            host.page.get(),
            host.window.scale_factor(),
        )
        .is_some();
        // The page is not an egui widget. Its mouse buttons and wheel must never be
        // consumed by the central panel's catch-all background response.
        let page_keyboard = host
            .active_view()
            .is_some_and(|view| view.webview.focused())
            && !host.chrome.borrow().text_input_focused()
            && matches!(
                event,
                WindowEvent::KeyboardInput { .. } | WindowEvent::Ime(_)
            );
        let page_event = !overlay_open
            && !over_overlay
            && (page_keyboard
                || (over_page
                    && !scrollbar_capture
                    && matches!(
                        event,
                        WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }
                    )));
        let consumed = if page_event {
            false
        } else {
            let response = host.egui.borrow_mut().on_window_event(&host.window, &event);
            if response.repaint {
                host.window.request_redraw();
            }
            response.consumed || over_overlay
        };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => {
                paint(&host);
                self.process_commands(event_loop);
            }
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                host.window_context.resize(size);
                host.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                for view in host.views.borrow().values() {
                    view.webview
                        .set_hidpi_scale_factor(Scale::new(scale_factor as f32));
                }
                host.window.request_redraw();
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                let current = modifiers.state();
                let previous = host.modifiers.replace(current);
                for view in host.views.borrow().values() {
                    for event in input::modifier_events(previous, current) {
                        view.webview.notify_input_event(event);
                    }
                }
            }
            WindowEvent::Focused(focused) => {
                if let Some(view) = host.active_view() {
                    view.webview
                        .set_focused(focused && !host.chrome.borrow().text_input_focused());
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                host.cursor.set(position);
                if over_overlay || scrollbar_capture {
                    host.window.set_cursor_visible(true);
                    host.window.set_cursor(winit::window::CursorIcon::Default);
                } else if let Some(view) = host.active_view() {
                    if let Some(event) =
                        input::mouse_move(position, host.page.get(), host.window.scale_factor())
                    {
                        view.webview.notify_input_event(event);
                        let cursor = input::cursor_icon(view.webview.cursor());
                        host.window.set_cursor_visible(cursor.is_some());
                        if let Some(cursor) = cursor {
                            host.window.set_cursor(cursor);
                        }
                    } else {
                        host.window.set_cursor_visible(true);
                        view.webview
                            .notify_input_event(servo::InputEvent::MouseLeftViewport(
                                servo::MouseLeftViewportEvent::default(),
                            ));
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                host.window.set_cursor_visible(true);
                if let Some(view) = host.active_view() {
                    view.webview
                        .notify_input_event(servo::InputEvent::MouseLeftViewport(
                            servo::MouseLeftViewportEvent::default(),
                        ));
                }
            }
            WindowEvent::MouseInput { .. } if scrollbar_capture => {
                // Finish scrollbar drags through egui even when released over
                // the document. Never turn that release into a page click.
                host.window.request_redraw();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if button == winit::event::MouseButton::Left
                    && state == ElementState::Pressed
                    && over_page
                    && !consumed
                {
                    host.gesture_start.set(Some(host.cursor.get()));
                }
                if over_page && !consumed && state == ElementState::Pressed {
                    host.page_drag.set(true);
                    host.egui.borrow().egui_ctx.memory_mut(|memory| {
                        if let Some(id) = memory.focused() {
                            memory.surrender_focus(id);
                        }
                    });
                    host.chrome.borrow_mut().address_focused = false;
                    if let Some(view) = host.active_view() {
                        view.webview.set_focused(true);
                    }
                }
                let release_is_click = if state == ElementState::Released
                    && button == winit::event::MouseButton::Left
                {
                    host.gesture_start.take().is_some_and(|start| {
                        let end = host.cursor.get();
                        over_page
                            && host.modifiers.get().is_empty()
                            && (end.x - start.x).hypot(end.y - start.y)
                                < 6.0 * host.window.scale_factor()
                    })
                } else {
                    false
                };
                if !consumed || host.page_drag.get() {
                    if let Some(view) = host.active_view() {
                        let map_button = if host.page_drag.get() {
                            input::mouse_button_captured
                        } else {
                            input::mouse_button
                        };
                        if let Some(event) = map_button(
                            state,
                            button,
                            host.cursor.get(),
                            host.page.get(),
                            host.window.scale_factor(),
                        ) {
                            let cancel =
                                servo::InputEvent::MouseButton(servo::MouseButtonEvent::new(
                                    servo::MouseButtonAction::Up,
                                    servo::MouseButton::Primary,
                                    servo::DevicePoint::new(-1.0, -1.0).into(),
                                ));
                            if !release_is_click
                                || !host.defer_user_action(false, event.clone(), Some(cancel))
                            {
                                view.webview.notify_input_event(event);
                            }
                        }
                    }
                }
                if state == ElementState::Released {
                    host.page_drag.set(false);
                }
            }

            WindowEvent::MouseWheel { delta, .. } if !consumed && (over_page || over_scrollbar) => {
                if let Some(view) = host.active_view() {
                    let cursor = if over_scrollbar {
                        let rect = host.page.get();
                        let scale = host.window.scale_factor();
                        PhysicalPosition::new(
                            (rect.left + rect.width / 2.0) as f64 * scale,
                            (rect.top + rect.height / 2.0) as f64 * scale,
                        )
                    } else {
                        host.cursor.get()
                    };
                    if let Some(event) = input::wheel(
                        delta,
                        cursor,
                        host.page.get(),
                        host.window.scale_factor(),
                        input::modifiers(host.modifiers.get()),
                    ) {
                        scrolling::dispatch(&view.webview, event, view.javascript_enabled.get());
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let command = if cfg!(target_os = "macos") {
                    host.modifiers.get().super_key()
                } else {
                    host.modifiers.get().control_key()
                };
                if command
                    && event.state == ElementState::Pressed
                    && event.logical_key == winit::keyboard::Key::Character("f".into())
                {
                    host.chrome.borrow_mut().open_find();
                    host.window.request_redraw();
                } else if !overlay_open && !host.chrome.borrow().text_input_focused() && !consumed {
                    if let Some(view) = host.active_view() {
                        if let Some(input) =
                            input::key(&event, input::modifiers(host.modifiers.get()))
                        {
                            let activation = event.state == ElementState::Pressed
                                && !event.repeat
                                && host.modifiers.get().is_empty()
                                && matches!(
                                    event.logical_key,
                                    winit::keyboard::Key::Named(
                                        winit::keyboard::NamedKey::Enter
                                            | winit::keyboard::NamedKey::Space
                                    )
                                );
                            if !host.buffer_activation_key(&input)
                                && (!activation
                                    || !host.defer_user_action(true, input.clone(), None))
                            {
                                view.webview.notify_input_event(input);
                            }
                        }
                    }
                }
            }

            _ => {}
        }
        let _ = host.window_context.make_current();
        host.servo.spin_event_loop();
        host.pump_form_typing();
        self.process_commands(event_loop);
    }
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.auxiliary.clear();
        if let Some(host) = &self.state {
            let _ = host.window_context.make_current();
            host.views.borrow_mut().clear();
            host.egui.borrow_mut().destroy();
        }
    }
}

fn paint(host: &Host) {
    host.drain_results();
    for view in host.views.borrow().values() {
        view.transfers.borrow_mut().drain();
    }
    let _ = host.window_context.make_current();
    let active_view = host.active_view();
    host.chrome
        .borrow_mut()
        .set_agent_typing(active_view.as_ref().is_some_and(|view| view.typer.active()));
    let document_urls = host
        .views
        .borrow()
        .values()
        .map(|view| view.document_url.borrow().clone())
        .filter(|url| !url.is_empty())
        .collect();
    let memory_waker = host.waker.clone();
    host.memory
        .borrow_mut()
        .request_if_due(&host.servo, document_urls, move || memory_waker.wake_up());
    if let Some(at) = host.memory.borrow().next_refresh() {
        host.egui
            .borrow()
            .egui_ctx
            .request_repaint_after(at.saturating_duration_since(std::time::Instant::now()));
    }
    if let Some(view) = &active_view {
        let resource_waker = host.waker.clone();
        telemetry::ResourceTelemetry::poll(&view.telemetry, &view.webview, move || {
            resource_waker.wake_up()
        });
        let download = if view.javascript_enabled.get() {
            Default::default()
        } else {
            host.browser.download_in_tab(host.browser.active_tab_id())
        };
        let memory_bytes = host.memory.borrow().bytes_for(&view.document_url.borrow());
        let resources = view.transfers.borrow().snapshot();
        let mut snapshot = view.telemetry.borrow().snapshot(download, memory_bytes);
        if !host.browser.loading() && !view.javascript_enabled.get() {
            snapshot.add_resources(resources);
        }
        snapshot.javascript_enabled = view.javascript_enabled.get();
        snapshot.can_go_back = view.history_step(true).is_some();
        snapshot.can_go_forward = view.history_step(false).is_some();
        if snapshot.javascript_enabled {
            snapshot.live_url = Some(view.document_url.borrow().clone());
            snapshot.live_title = view.webview.page_title();
        }
        // Public URLs can be shared by multiple live tabs; Servo's report cannot
        // distinguish their allocations, so do not misattribute combined memory.
        if snapshot.javascript_enabled
            && host
                .views
                .borrow()
                .values()
                .filter(|other| *other.document_url.borrow() == *view.document_url.borrow())
                .count()
                > 1
        {
            snapshot.memory_bytes = None;
        }
        if snapshot.main_loading || snapshot.resources_loading {
            host.egui
                .borrow()
                .egui_ctx
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        host.browser
            .set_activity_in_tab(host.browser.active_tab_id(), snapshot.clone());
        host.chrome.borrow_mut().set_telemetry(snapshot);
        let waker = host.waker.clone();
        if let Some(delay) = view
            .scrollbars
            .borrow_mut()
            .poll(&view.webview, move || waker.wake_up())
        {
            host.egui.borrow().egui_ctx.request_repaint_after(delay);
        }
    }
    type Blit = Box<dyn Fn(&glow::Context, euclid::default::Rect<i32>) + Send + Sync>;
    let frame: Arc<Mutex<Option<Blit>>> = Arc::new(Mutex::new(None));
    let callback_frame = frame.clone();
    let blit = Arc::new(
        move |info: egui::PaintCallbackInfo, painter: &egui_glow::Painter| {
            let clip = info.viewport_in_pixels();
            if let Some(render) = callback_frame.lock().unwrap().as_ref() {
                render(
                    painter.gl().as_ref(),
                    euclid::default::Rect::new(
                        euclid::default::Point2D::new(clip.left_px, clip.from_bottom_px),
                        euclid::default::Size2D::new(clip.width_px, clip.height_px),
                    ),
                );
            }
        },
    );
    host.egui.borrow_mut().run(&host.window, |ui| {
        let mut scrollbars = active_view
            .as_ref()
            .map(|view| view.scrollbars.borrow_mut());
        let rect = host.chrome.borrow_mut().show(
            ui,
            &host.browser,
            &host.cmds,
            Some(blit.clone()),
            scrollbars.as_deref_mut(),
        );
        host.page.set(rect);
        host.agent.paint_cursor(ui.ctx(), rect);
    });
    if std::mem::take(&mut host.chrome.borrow_mut().drag_requested) {
        let _ = host.window.drag_window();
    }
    if let Some(view) = active_view {
        let target = view.scrollbars.borrow_mut().take_target();
        if let Some((x, y)) = target {
            let weak = Rc::downgrade(&view);
            let waker = host.waker.clone();
            view.webview.evaluate_javascript(
                format!("window.scrollTo({{left:{x},top:{y},behavior:'instant'}});"),
                move |_| {
                    if let Some(view) = weak.upgrade() {
                        view.scrollbars.borrow().mark_dirty();
                    }
                    waker.wake_up();
                },
            );
        }
        view.webview.set_focused(
            view.typer.active()
                || (host.window.has_focus() && !host.chrome.borrow().text_input_focused()),
        );
        let scale = host.egui.borrow().egui_ctx.pixels_per_point();
        let (width, height) = chrome::page_pixel_size(host.page.get(), scale);
        let viewport = PhysicalSize::new(width, height);
        if view.viewport.replace(viewport) != viewport {
            view.webview.resize(viewport);
            view.needs_paint.set(true);
        }
        if view.needs_paint.replace(false) {
            let _ = view.offscreen.make_current();
            view.webview.paint();
        }
        // Resize replaces Servo's framebuffer. Capture its blit only afterwards.
        *frame.lock().unwrap() = view.offscreen.render_to_parent_callback();
    }
    host.window_context.prepare_for_rendering();
    egui_glow::painter::clear(
        host.window_context.glow_gl_api().as_ref(),
        host.window.inner_size().into(),
        egui::Rgba::from(
            host.egui
                .borrow()
                .egui_ctx
                .global_style()
                .visuals
                .panel_fill,
        )
        .to_array(),
    );
    host.egui.borrow_mut().paint(&host.window);
    host.window_context.present();
}

fn install_repaint_waker(ctx: &egui::Context, proxy: EventLoopProxy<UserEvent>) {
    ctx.set_request_repaint_callback(move |info| {
        if let Some(at) = std::time::Instant::now().checked_add(info.delay) {
            let _ = proxy.send_event(UserEvent::Repaint(at));
        }
    });
}

/// Hidden child-process entry. This never opens the desktop or agent API.
pub(crate) fn interaction_worker() -> Result<(), String> {
    interaction::worker_from_stdio()
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn live_history_skips_unloaded_private_documents() {
        let entries: Vec<_> = [
            "cdpage://view/1",
            "https://example.com/first",
            "about:blank",
            "cdpage://view/2",
            "https://example.com/second",
            "https://example.com/third",
        ]
        .into_iter()
        .map(|url| Url::parse(url).unwrap())
        .collect();
        assert_eq!(live_history_step(&entries, 1, true), None);
        assert_eq!(live_history_step(&entries, 4, true), Some(3));
        assert_eq!(live_history_step(&entries, 1, false), Some(3));
        assert_eq!(live_history_step(&entries, 4, false), Some(1));
        assert_eq!(live_history_step(&entries, 5, false), None);
        assert_eq!(live_history_step(&[], 0, true), None);
    }
}
