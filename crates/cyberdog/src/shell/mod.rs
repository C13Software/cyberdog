//! Desktop window. The Rust target picks the chrome: Mac, Windows, or Linux.
//! Servo paints the cleaned page under that chrome.

mod chrome;
mod input;
mod menu;
mod protocol;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use chrome::Chrome;
use cyberdog_core::{Browser, Event, Page};
use egui_glow::EguiGlow;
use euclid::Scale;
use servo::{
    DeviceIndependentPixel, DevicePixel, OffscreenRenderingContext, RenderingContext, Servo,
    ServoBuilder, WebView, WebViewBuilder, WindowRenderingContext,
};
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Window, WindowId};

use crate::shell::protocol::{is_document, present_document, remember};

#[derive(Clone, Copy, Default)]
pub(crate) struct RectPoints {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

pub(crate) enum Cmd {
    Go(String),
    Back,
    Forward,
    Reload,
    Reprocess,
    Stop,
    Js(String),
}

enum UserEvent {
    Wake,
    Browser,
}

pub fn run(browser: Arc<Browser>, initial: Option<String>) -> Result<(), String> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .map_err(|err| err.to_string())?;
    let waker = Waker(event_loop.create_proxy());
    let proxy = waker.0.clone();
    browser.add_listener(Arc::new(move |event| {
        if matches!(event, Event::Navigated { .. } | Event::Error { .. }) {
            let _ = proxy.send_event(UserEvent::Browser);
        }
    }));
    let menu = menu::install();
    let mut app = App {
        browser,
        initial,
        waker,
        menu,
        state: None,
        error: None,
    };
    event_loop
        .run_app(&mut app)
        .map_err(|err| err.to_string())?;
    match app.error.take() {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

struct App {
    browser: Arc<Browser>,
    initial: Option<String>,
    waker: Waker,
    menu: Option<menu::MacMenu>,
    state: Option<Rc<Host>>,
    error: Option<String>,
}

struct Host {
    window: Window,
    servo: Servo,
    window_context: Rc<WindowRenderingContext>,
    offscreen: Rc<OffscreenRenderingContext>,
    webview: RefCell<Option<WebView>>,
    egui: RefCell<EguiGlow>,
    browser: Arc<Browser>,
    cmds: Sender<Cmd>,
    results: Receiver<Result<(), String>>,
    pages: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    chrome: RefCell<Chrome>,
    pass_through: RefCell<HashSet<String>>,
    fingerprint: Cell<u64>,
    seq: Cell<u64>,
    page: Cell<RectPoints>,
    cursor: Cell<PhysicalPosition<f64>>,
    modifiers: Cell<winit::keyboard::ModifiersState>,
    viewport: Cell<PhysicalSize<u32>>,
}

impl Host {
    fn open(
        event_loop: &ActiveEventLoop,
        browser: Arc<Browser>,
        waker: Waker,
        initial: Option<String>,
    ) -> Result<Rc<Self>, String> {
        let attributes = window_attributes();
        let window = event_loop
            .create_window(attributes)
            .map_err(|err| err.to_string())?;
        let display = event_loop
            .display_handle()
            .map_err(|err| err.to_string())?;
        let handle = window.window_handle().map_err(|err| err.to_string())?;
        let mut size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            size = PhysicalSize::new(1180, 800);
        }
        let window_context = Rc::new(
            WindowRenderingContext::new(display, handle, size).map_err(|err| format!("{err:?}"))?,
        );
        let _ = window_context.make_current();
        let offscreen = Rc::new(window_context.offscreen_context(size));
        let _ = offscreen.make_current();

        let pages = Arc::new(Mutex::new(HashMap::new()));
        remember(
            &pages,
            "cdpage://view/0",
            b"<!DOCTYPE html><title>CyberDog</title>".to_vec(),
        );
        let registry = protocol::register(pages.clone());
        let servo = ServoBuilder::default()
            .event_loop_waker(Box::new(waker))
            .protocol_registry(registry)
            .build();
        servo.setup_logging();

        let egui = EguiGlow::new(event_loop, offscreen.glow_gl_api(), None, None, false);
        chrome::install_fonts(&egui.egui_ctx);
        chrome::install_visuals(&egui.egui_ctx);
        window.set_visible(true);

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        spawn_worker(browser.clone(), cmd_rx, done_tx);
        let js = browser.js_draft();
        let host = Rc::new(Self {
            window,
            servo,
            window_context,
            offscreen: offscreen.clone(),
            webview: RefCell::new(None),
            egui: RefCell::new(egui),
            browser: browser.clone(),
            cmds: cmd_tx.clone(),
            results: done_rx,
            pages,
            chrome: RefCell::new(Chrome::new(js)),
            pass_through: RefCell::new(HashSet::new()),
            fingerprint: Cell::new(0),
            seq: Cell::new(0),
            page: Cell::new(RectPoints::default()),
            cursor: Cell::new(PhysicalPosition::default()),
            modifiers: Cell::new(winit::keyboard::ModifiersState::empty()),
            viewport: Cell::new(PhysicalSize::new(1, 1)),
        });
        let scale = host.window.scale_factor() as f32;
        let placeholder = Url::parse("cdpage://view/0").map_err(|err| err.to_string())?;
        let webview = WebViewBuilder::new(&host.servo, offscreen)
            .url(placeholder)
            .hidpi_scale_factor(Scale::<_, DeviceIndependentPixel, DevicePixel>::new(scale))
            .delegate(host.clone())
            .build();
        *host.webview.borrow_mut() = Some(webview);
        if let Some(url) = initial {
            let _ = cmd_tx.send(Cmd::Go(url));
        }
        host.publish();
        host.servo.spin_event_loop();
        Ok(host)
    }

    fn publish(&self) {
        let Some(page) = self.browser.page() else {
            return;
        };
        let mark = fingerprint(&page);
        if mark == self.fingerprint.get() {
            return;
        }
        self.fingerprint.set(mark);
        self.pass_through.borrow_mut().clear();
        let webview = self.webview.borrow();
        let Some(webview) = webview.as_ref() else {
            return;
        };
        if is_document(&page) {
            let id = self.seq.get() + 1;
            self.seq.set(id);
            let url = format!("cdpage://view/{id}");
            remember(&self.pages, &url, present_document(&page));
            if let Ok(parsed) = Url::parse(&url) {
                webview.load(parsed);
            }
        } else if let Ok(parsed) = Url::parse(&page.url) {
            self.pass_through.borrow_mut().insert(parsed.to_string());
            webview.load(parsed);
        }
        if !page.title.is_empty() {
            self.window
                .set_title(&format!("{} — CyberDog", page.title));
        }
    }

    fn drain_results(&self) {
        let mut chrome = self.chrome.borrow_mut();
        while let Ok(result) = self.results.try_recv() {
            chrome.set_status(match result {
                Ok(()) => String::new(),
                Err(err) => err,
            });
        }
    }
}

fn fingerprint(page: &Page) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    page.url.hash(&mut hasher);
    page.html.hash(&mut hasher);
    page.content_type.hash(&mut hasher);
    page.rewritten.hash(&mut hasher);
    hasher.finish()
}

fn spawn_worker(browser: Arc<Browser>, rx: Receiver<Cmd>, done: Sender<Result<(), String>>) {
    std::thread::Builder::new()
        .name("cyberdog-nav".into())
        .spawn(move || {
            while let Ok(cmd) = rx.recv() {
                let result = match cmd {
                    Cmd::Go(url) => browser.navigate(&url).map(|_| ()),
                    Cmd::Back => browser.back().map(|_| ()),
                    Cmd::Forward => browser.forward().map(|_| ()),
                    Cmd::Reload => browser.reload().map(|_| ()),
                    Cmd::Reprocess => browser.reprocess().map(|_| ()),
                    Cmd::Stop => {
                        browser.stop();
                        Ok(())
                    }
                    Cmd::Js(source) => browser.run_js(&source, 2000).map(|_| ()),
                };
                if done.send(result.map_err(|err| err.to_string())).is_err() {
                    break;
                }
            }
        })
        .expect("navigation thread");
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
        attributes
            .with_titlebar_transparent(true)
            .with_fullsize_content_view(true)
            .with_title_hidden(true)
            .with_movable_by_window_background(true)
    }
    #[cfg(not(target_os = "macos"))]
    attributes
}

#[derive(Clone)]
struct Waker(EventLoopProxy<UserEvent>);

impl servo::EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn servo::EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        let _ = self.0.send_event(UserEvent::Wake);
    }
}

impl servo::WebViewDelegate for Host {
    fn notify_new_frame_ready(&self, _webview: WebView) {
        self.window.request_redraw();
    }

    fn request_navigation(&self, _webview: WebView, request: servo::NavigationRequest) {
        let url = request.url.clone();
        if url.scheme() == "cdpage" || self.pass_through.borrow().contains(url.as_str()) {
            request.allow();
            return;
        }
        if let Some(page) = self.browser.page() {
            if same_document(&page.url, &url) {
                request.allow();
                return;
            }
        }
        request.deny();
        let _ = self.cmds.send(Cmd::Go(url.to_string()));
    }
}

fn same_document(current: &str, next: &Url) -> bool {
    let Ok(current) = Url::parse(current) else {
        return false;
    };
    current.scheme() == next.scheme()
        && current.host_str() == next.host_str()
        && current.port() == next.port()
        && current.path() == next.path()
        && current.query() == next.query()
        && current.fragment() != next.fragment()
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let _ = self.menu.as_ref();
        if self.state.is_some() {
            return;
        }
        match Host::open(
            event_loop,
            self.browser.clone(),
            self.waker.clone(),
            self.initial.take(),
        ) {
            Ok(host) => self.state = Some(host),
            Err(err) => {
                self.error = Some(err);
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        let Some(host) = self.state.clone() else {
            return;
        };
        host.drain_results();
        if matches!(event, UserEvent::Browser) {
            host.publish();
        }
        host.servo.spin_event_loop();
        host.window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(host) = self.state.clone() else {
            return;
        };
        host.servo.spin_event_loop();
        let mut close = false;
        menu::poll(
            &host.browser,
            &host.cmds,
            &mut host.chrome.borrow_mut(),
            &mut close,
        );
        if close {
            event_loop.exit();
            return;
        }
        let response = host
            .egui
            .borrow_mut()
            .on_window_event(&host.window, &event);
        if response.repaint {
            host.window.request_redraw();
        }
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => paint(&host),
            WindowEvent::Resized(size) => {
                if size.width > 0 && size.height > 0 {
                    host.window_context.resize(size);
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                if let Some(webview) = host.webview.borrow().as_ref() {
                    webview.set_hidpi_scale_factor(Scale::new(scale_factor as f32));
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                host.modifiers.set(modifiers.state());
            }
            WindowEvent::CursorMoved { position, .. } => {
                host.cursor.set(position);
                if !response.consumed {
                    if let Some(webview) = host.webview.borrow().as_ref() {
                        if let Some(event) = input::mouse_move(
                            position,
                            host.page.get(),
                            host.window.scale_factor(),
                        ) {
                            webview.notify_input_event(event);
                        }
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let on_page = input::mouse_move(
                    host.cursor.get(),
                    host.page.get(),
                    host.window.scale_factor(),
                )
                .is_some();
                if on_page && state == ElementState::Pressed {
                    host.egui.borrow().egui_ctx.memory_mut(|memory| {
                        if let Some(focused) = memory.focused() {
                            memory.surrender_focus(focused);
                        }
                    });
                    host.chrome.borrow_mut().address_focused = false;
                    if let Some(webview) = host.webview.borrow().as_ref() {
                        webview.set_focused(true);
                    }
                }
                if !response.consumed {
                    if let Some(webview) = host.webview.borrow().as_ref() {
                        if let Some(event) = input::mouse_button(
                            state,
                            button,
                            host.cursor.get(),
                            host.page.get(),
                            host.window.scale_factor(),
                        ) {
                            webview.notify_input_event(event);
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if !response.consumed {
                    if let Some(webview) = host.webview.borrow().as_ref() {
                        if let Some(event) = input::wheel(
                            delta,
                            host.cursor.get(),
                            host.page.get(),
                            host.window.scale_factor(),
                            input::modifiers(host.modifiers.get()),
                        ) {
                            webview.notify_input_event(event);
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let typing = host.chrome.borrow().address_focused || response.consumed;
                if !typing {
                    if let Some(webview) = host.webview.borrow().as_ref() {
                        if let Some(mapped) =
                            input::key(&event, input::modifiers(host.modifiers.get()))
                        {
                            webview.notify_input_event(mapped);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn paint(host: &Host) {
    host.drain_results();
    let page = {
        let mut egui = host.egui.borrow_mut();
        let mut chrome = host.chrome.borrow_mut();
        let blit = host.offscreen.render_to_parent_callback().map(|render| {
            Arc::new(move |info: egui::PaintCallbackInfo, painter: &egui_glow::Painter| {
                let clip = info.viewport_in_pixels();
                let target = euclid::default::Rect::new(
                    euclid::default::Point2D::new(clip.left_px, clip.from_bottom_px),
                    euclid::default::Size2D::new(clip.width_px, clip.height_px),
                );
                render(painter.gl().as_ref(), target);
            })
                as Arc<dyn Fn(egui::PaintCallbackInfo, &egui_glow::Painter) + Send + Sync>
        });
        // The blit handle is cloned because this closure can run more than once.
        egui.run(&host.window, |ui| {
            let rect = chrome.show(ui, &host.browser, &host.cmds, blit.clone());
            host.page.set(rect);
        });
        host.page.get()
    };
    let scale = host.egui.borrow().egui_ctx.pixels_per_point();
    let (width, height) = chrome::page_pixel_size(page, scale);
    let viewport = PhysicalSize::new(width, height);
    if viewport != host.viewport.get() && width > 0 && height > 0 {
        host.viewport.set(viewport);
        if let Some(webview) = host.webview.borrow().as_ref() {
            webview.resize(viewport);
        }
    }
    let _ = host.offscreen.make_current();
    if let Some(webview) = host.webview.borrow().as_ref() {
        webview.paint();
    }
    host.offscreen.parent_context().prepare_for_rendering();
    host.egui.borrow_mut().paint(&host.window);
    host.offscreen.parent_context().present();
    if host.egui.borrow().egui_ctx.has_requested_repaint() || host.browser.loading() {
        host.window.request_redraw();
    }
}
