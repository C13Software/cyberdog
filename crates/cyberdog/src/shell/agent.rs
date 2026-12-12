//! Live renderer bridge shared by visible and hidden windows.
use super::Host;
use cyberdog_core::{AgentReply, AgentRequest, AgentTask};
use serde_json::{json, Value};
use servo::{
    Code, InputEvent, InputEventId, JSValue, Key, KeyState, KeyboardEvent, Location, Modifiers,
    MouseButton, MouseButtonAction, MouseButtonEvent, MouseMoveEvent, NamedKey,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub(crate) const DOM: &str = include_str!("agent/dom.js");
pub(crate) fn script(request: &AgentRequest, serial: u64) -> String {
    format!(
        "({DOM})({}, {serial})",
        serde_json::to_string(request).unwrap()
    )
}
#[derive(Clone)]
struct Snapshot {
    id: u64,
    tab: u64,
    generation: u64,
    url: String,
    viewport: winit::dpi::PhysicalSize<u32>,
}
struct Pending {
    task: AgentTask,
    snapshot: Snapshot,
    started: Instant,
    input: Option<InputEventId>,
    files_sent: bool,
    file_query: bool,
    observation: Option<Value>,
    png: Option<Vec<u8>>,
}
#[derive(Clone, Copy)]
struct Cursor {
    x: f32,
    y: f32,
    clicked: bool,
    at: Instant,
}
#[derive(Default)]
pub(crate) struct Agent {
    serial: Cell<u64>,
    snapshot: RefCell<Option<Snapshot>>,
    pending: RefCell<Option<Pending>>,
    result: RefCell<Option<Result<Value, String>>>,
    cursor: Cell<Option<Cursor>>,
    captured: RefCell<Option<(u64, Result<servo::RgbaImage, String>)>>,
}
fn decode(value: Result<JSValue, impl std::fmt::Debug>) -> Result<Value, String> {
    match value {
        Ok(JSValue::String(value)) => {
            let result: Value = serde_json::from_str(&value).map_err(|e| e.to_string())?;
            if !result.is_object() {
                return Err("Renderer returned an invalid observation".into());
            }
            if let Some(error) = result.get("error").and_then(Value::as_str) {
                Err(error.to_owned())
            } else {
                Ok(result)
            }
        }
        other => Err(format!("Renderer inspection failed: {other:?}")),
    }
}
impl Agent {
    pub(crate) fn busy(&self) -> bool {
        self.pending.borrow().is_some()
    }
    pub(crate) fn cancel(&self, message: &str) {
        self.cursor.set(None);
        self.snapshot.borrow_mut().take();
        self.result.borrow_mut().take();
        self.captured.borrow_mut().take();
        if let Some(pending) = self.pending.borrow_mut().take() {
            pending.task.cancelled.store(true, Ordering::SeqCst);
            let _ = pending.task.reply.send(Err(message.into()));
        }
    }
    fn current(host: &Host, snapshot: &Snapshot) -> bool {
        host.browser.active_tab_id() == snapshot.tab
            && host
                .browser
                .document_is_current_in_tab(snapshot.tab, snapshot.generation)
            && host.views.borrow().get(&snapshot.tab).is_some_and(|view| {
                *view.document_url.borrow() == snapshot.url
                    && view.viewport.get() == snapshot.viewport
                    && view.webview.load_status() == servo::LoadStatus::Complete
            })
    }
    pub(crate) fn start(self: &Rc<Self>, host: &Rc<Host>, task: AgentTask) {
        let fail = |message: &str| {
            let _ = task.reply.send(Err(message.into()));
        };
        if task.cancelled.load(Ordering::SeqCst) {
            return;
        }
        if self.busy() {
            fail("Another agent action is in progress");
            return;
        }
        let Some(view) = host.active_view() else {
            fail("No active renderer");
            return;
        };
        if task.tab_id != host.browser.active_tab_id()
            || view.typer.active()
            || host.chrome.borrow().overlay_open()
        {
            fail("Tab changed, typing is in progress, or browser overlay is open");
            return;
        }
        let serial = self.serial.get() + 1;
        self.serial.set(serial);
        let snapshot = Snapshot {
            id: serial,
            tab: task.tab_id,
            generation: view.generation.get(),
            url: view.document_url.borrow().clone(),
            viewport: view.viewport.get(),
        };
        if !Self::current(host, &snapshot) {
            fail("Page is still loading; retry observation when ready");
            return;
        }
        if let Some(id) = task.request.snapshot_id() {
            if !self
                .snapshot
                .borrow()
                .as_ref()
                .is_some_and(|s| s.id == id && Self::current(host, s))
            {
                fail("Stale snapshot or human input; observe again");
                return;
            }
        }
        let source = match &task.request {
            AgentRequest::Find { query, direction } => {
                super::find::script(query, *direction, false)
            }
            _ => script(&task.request, serial),
        };
        *self.pending.borrow_mut() = Some(Pending {
            task,
            snapshot,
            started: Instant::now(),
            input: None,
            files_sent: false,
            file_query: false,
            observation: None,
            png: None,
        });
        let weak = Rc::downgrade(self);
        let waker = host.waker.clone();
        view.webview.evaluate_javascript(source, move |value| {
            if let Some(agent) = weak.upgrade() {
                if agent.pending.borrow().as_ref().is_some_and(|p| {
                    p.snapshot.id == serial && !p.task.cancelled.load(Ordering::SeqCst)
                }) {
                    *agent.result.borrow_mut() = Some(decode(value));
                    waker.wake_up();
                }
            }
        });
    }
    fn finish(&self, result: Result<AgentReply, String>) {
        if let Some(pending) = self.pending.borrow_mut().take() {
            let _ = pending.task.reply.send(result);
        }
    }
    pub(crate) fn input_handled(&self, id: InputEventId) {
        let pending = self.pending.borrow();
        if pending.as_ref().is_some_and(|p| {
            p.input == Some(id) && !matches!(p.task.request, AgentRequest::Files { .. })
        }) {
            drop(pending);
            self.finish(Ok(AgentReply {
                data: json!({"ok":true,"dispatched":true,"observe_again":true}),
                png: None,
            }));
        }
    }
    pub(crate) fn file_picker(&self, mut picker: servo::FilePicker) {
        let mut pending = self.pending.borrow_mut();
        if let Some(p) = pending.as_mut() {
            if !p.task.cancelled.load(Ordering::SeqCst) && !p.files_sent {
                if let AgentRequest::Files { paths, .. } = &p.task.request {
                    if picker.allow_select_multiple() || paths.len() <= 1 {
                        picker.select(paths);
                        picker.submit();
                        p.files_sent = true;
                        return;
                    }
                }
            }
        }
        picker.dismiss();
    }
    pub(crate) fn pump(self: &Rc<Self>, host: &Rc<Host>) {
        if self.pending.borrow().as_ref().is_some_and(|p| {
            p.task.cancelled.load(Ordering::SeqCst) || p.started.elapsed() > Duration::from_secs(18)
        }) {
            self.cancel("Agent action expired; observe before retrying");
            return;
        }
        if let Some((serial, image)) = self.captured.borrow_mut().take() {
            let current = self
                .pending
                .borrow()
                .as_ref()
                .is_some_and(|p| p.snapshot.id == serial && Self::current(host, &p.snapshot));
            if !current {
                self.finish(Err("Page changed during screenshot; observe again".into()));
                return;
            }
            let view = host.active_view().unwrap();
            let png = match image.and_then(|image| self.encode_image(image)) {
                Ok(png) => png,
                Err(e) => {
                    self.finish(Err(e));
                    return;
                }
            };
            if let Some(p) = self.pending.borrow_mut().as_mut() {
                p.png = Some(png);
            }
            let weak = Rc::downgrade(self);
            let waker = host.waker.clone();
            view.webview.evaluate_javascript(
                format!("({DOM})({{action:'validate',snapshot_id:{serial}}},0)"),
                move |value| {
                    if let Some(a) = weak.upgrade() {
                        if a.pending
                            .borrow()
                            .as_ref()
                            .is_some_and(|p| p.snapshot.id == serial)
                        {
                            *a.result.borrow_mut() = Some(decode(value));
                            waker.wake_up();
                        }
                    }
                },
            );
            return;
        }
        let query_files = self
            .pending
            .borrow()
            .as_ref()
            .is_some_and(|p| p.files_sent && !p.file_query);
        if query_files {
            let pending = self.pending.borrow();
            let p = pending.as_ref().unwrap();
            let serial = p.snapshot.id;
            let paths = match &p.task.request {
                AgentRequest::Files { paths, .. } => paths,
                _ => unreachable!(),
            };
            let names: Vec<_> = paths
                .iter()
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
                .collect();
            let source=format!("JSON.stringify((()=>{{const e=window.__cyberdogAgentFile;const names={};const ready=e?.isConnected&&e.files?.length===names.length&&Array.from(e.files).every((f,i)=>f.name===names[i]);return {{file_ready:ready}}}})())",serde_json::to_string(&names).unwrap());
            drop(pending);
            if let Some(p) = self.pending.borrow_mut().as_mut() {
                p.file_query = true;
            }
            let weak = Rc::downgrade(self);
            let waker = host.waker.clone();
            if let Some(view) = host.active_view() {
                view.webview.evaluate_javascript(source, move |value| {
                    if let Some(a) = weak.upgrade() {
                        if a.pending
                            .borrow()
                            .as_ref()
                            .is_some_and(|p| p.snapshot.id == serial)
                        {
                            *a.result.borrow_mut() = Some(decode(value));
                            waker.wake_up();
                        }
                    }
                });
            }
        }
        let result = self.result.borrow_mut().take();
        let Some(result) = result else {
            return;
        };
        let mut value = match result {
            Ok(v) => v,
            Err(e) => {
                self.finish(Err(e));
                return;
            }
        };
        if value.get("validated").and_then(Value::as_bool) == Some(true) {
            let pending = self.pending.borrow_mut().take();
            if let Some(mut p) = pending {
                let response = if Self::current(host, &p.snapshot) {
                    *self.snapshot.borrow_mut() = Some(p.snapshot);
                    p.observation
                        .take()
                        .map(|data| AgentReply {
                            data,
                            png: p.png.take(),
                        })
                        .ok_or_else(|| "No pending screenshot observation".to_string())
                } else {
                    Err("Page changed during screenshot; observe again".into())
                };
                let _ = p.task.reply.send(response);
            }
            return;
        }
        if let Some(ready) = value.get("file_ready").and_then(Value::as_bool) {
            if ready {
                self.finish(Ok(AgentReply{data:json!({"ok":true,"files_selected":true,"observe_again":true,"submission_requested":false}),png:None}));
            } else {
                if let Some(p) = self.pending.borrow_mut().as_mut() {
                    p.file_query = false;
                }
                host.egui
                    .borrow()
                    .egui_ctx
                    .request_repaint_after(Duration::from_millis(20));
            }
            return;
        }
        let pending = self.pending.borrow();
        let Some(p) = pending.as_ref() else {
            return;
        };
        if !Self::current(host, &p.snapshot) {
            drop(pending);
            self.cancel("Document changed during action; observe again");
            return;
        }
        let view = host.active_view().unwrap();
        let request = p.task.request.clone();
        let snapshot = p.snapshot.clone();
        drop(pending);
        match request {
            AgentRequest::Observe { screenshot } => {
                if value["url"].as_str().map(|s| s.split('#').next())
                    != Some(snapshot.url.split('#').next())
                {
                    self.finish(Err("Renderer is changing documents; observe again".into()));
                    return;
                }
                value["tab_id"] = json!(snapshot.tab);
                value["generation"] = json!(snapshot.generation);
                value["url"] = json!(if view.javascript_enabled.get() {
                    snapshot.url.clone()
                } else {
                    host.browser
                        .page_in_tab(snapshot.tab)
                        .map(|p| p.url.clone())
                        .unwrap_or_default()
                });
                value["headless"] = json!(host.headless);
                value["agent_cursor"] = self
                    .cursor
                    .get()
                    .filter(|c| c.at.elapsed() < Duration::from_secs(5))
                    .map(|c| json!({"x":c.x,"y":c.y,"clicked":c.clicked}))
                    .unwrap_or(Value::Null);
                value["javascript_enabled"] = json!(view.javascript_enabled.get());
                value["viewport"]["image_width"] = json!(snapshot.viewport.width);
                value["viewport"]["image_height"] = json!(snapshot.viewport.height);
                if screenshot {
                    if snapshot.viewport.width as u64 * snapshot.viewport.height as u64
                        > 16 * 1024 * 1024
                    {
                        self.finish(Err("Screenshot exceeds 16 megapixels".into()));
                        return;
                    }
                    if let Some(p) = self.pending.borrow_mut().as_mut() {
                        p.observation = Some(value);
                    }
                    let weak = Rc::downgrade(self);
                    let waker = host.waker.clone();
                    let serial = snapshot.id;
                    view.webview.take_screenshot(None, move |image| {
                        if let Some(a) = weak.upgrade() {
                            if a.pending
                                .borrow()
                                .as_ref()
                                .is_some_and(|p| p.snapshot.id == serial)
                            {
                                *a.captured.borrow_mut() = Some((
                                    serial,
                                    image.map_err(|e| format!("Screenshot failed: {e:?}")),
                                ));
                                waker.wake_up();
                            }
                        }
                    });
                } else {
                    *self.snapshot.borrow_mut() = Some(snapshot);
                    self.finish(Ok(AgentReply {
                        data: value,
                        png: None,
                    }));
                }
            }
            _ => {
                self.snapshot.borrow_mut().take();
                if let Some(point) = value.get("point") {
                    self.cursor.set(Some(Cursor {
                        x: point["x"].as_f64().unwrap_or(0.) as f32,
                        y: point["y"].as_f64().unwrap_or(0.) as f32,
                        clicked: matches!(
                            request,
                            AgentRequest::Click { .. }
                                | AgentRequest::Set { .. }
                                | AgentRequest::Files { .. }
                        ),
                        at: Instant::now(),
                    }));
                }
                if let Some(kind) = value.get("kind").and_then(Value::as_str) {
                    let point = servo::DevicePoint::new(
                        value["point"]["x"].as_f64().unwrap_or(0.) as f32,
                        value["point"]["y"].as_f64().unwrap_or(0.) as f32,
                    );
                    view.webview.set_focused(true);
                    host.chrome.borrow_mut().address_focused = false;
                    let last = match kind {
                        "click" | "files" => {
                            view.webview.notify_input_event(InputEvent::MouseMove(
                                MouseMoveEvent::new(point.into()),
                            ));
                            view.webview.notify_input_event(InputEvent::MouseButton(
                                MouseButtonEvent::new(
                                    MouseButtonAction::Down,
                                    MouseButton::Primary,
                                    point.into(),
                                ),
                            ));
                            Some(view.webview.notify_input_event(InputEvent::MouseButton(
                                MouseButtonEvent::new(
                                    MouseButtonAction::Up,
                                    MouseButton::Primary,
                                    point.into(),
                                ),
                            )))
                        }
                        "move" => Some(view.webview.notify_input_event(InputEvent::MouseMove(
                            MouseMoveEvent::new(point.into()),
                        ))),
                        "scroll" => {
                            let dx = value["delta_x"].as_f64().unwrap_or(0.);
                            let dy = value["delta_y"].as_f64().unwrap_or(0.);
                            // Servo wheel events use the opposite sign to content scroll offsets.
                            super::scrolling::dispatch(
                                &view.webview,
                                InputEvent::Wheel(servo::WheelEvent::new(
                                    servo::WheelDelta {
                                        x: -dx,
                                        y: -dy,
                                        z: 0.,
                                        mode: servo::WheelMode::DeltaPixel,
                                    },
                                    point.into(),
                                    Modifiers::empty(),
                                )),
                                view.javascript_enabled.get(),
                            );
                            None
                        }
                        "key" => {
                            let name = value["key"].as_str().unwrap_or("");
                            let Some((key, code)) = key(name) else {
                                self.finish(Err("Unsupported key; use Tab, Shift+Tab, Enter, Escape, arrows, Home, End, PageUp, PageDown, Backspace, Delete, or Space".into()));
                                return;
                            };
                            let modifiers = if name == "Shift+Tab" {
                                Modifiers::SHIFT
                            } else {
                                Modifiers::empty()
                            };
                            view.webview.notify_input_event(InputEvent::Keyboard(
                                KeyboardEvent::new_without_event(
                                    KeyState::Down,
                                    key.clone(),
                                    code,
                                    Location::Standard,
                                    modifiers,
                                    false,
                                    false,
                                ),
                            ));
                            Some(view.webview.notify_input_event(InputEvent::Keyboard(
                                KeyboardEvent::new_without_event(
                                    KeyState::Up,
                                    key,
                                    code,
                                    Location::Standard,
                                    modifiers,
                                    false,
                                    false,
                                ),
                            )))
                        }
                        _ => None,
                    };
                    if let Some(p) = self.pending.borrow_mut().as_mut() {
                        p.input = last;
                    }
                    if last.is_none() {
                        self.finish(Ok(AgentReply {
                            data: json!({"ok":true,"dispatched":true,"observe_again":true}),
                            png: None,
                        }));
                    }
                } else {
                    self.finish(Ok(AgentReply {
                        data: value,
                        png: None,
                    }));
                }
                view.needs_paint.set(true);
                view.scrollbars.borrow().mark_dirty();
                host.window.request_redraw();
            }
        }
    }
    fn encode_image(&self, image: servo::RgbaImage) -> Result<Vec<u8>, String> {
        let size = winit::dpi::PhysicalSize::new(image.width(), image.height());
        if size.width as u64 * size.height as u64 > 16 * 1024 * 1024 {
            return Err("Screenshot exceeds 16 megapixels".into());
        }
        let mut pixels = image.into_raw();
        if let Some(cursor) = self
            .cursor
            .get()
            .filter(|c| c.at.elapsed() < Duration::from_secs(5))
        {
            for y in 0..22 {
                for x in 0..15 {
                    if x <= y / 2 {
                        let px = cursor.x as i32 + x;
                        let py = cursor.y as i32 + y;
                        if px >= 0 && py >= 0 && px < size.width as i32 && py < size.height as i32 {
                            let offset = (py as usize * size.width as usize + px as usize) * 4;
                            pixels[offset..offset + 4].copy_from_slice(if cursor.clicked {
                                &[255, 183, 65, 255]
                            } else {
                                &[35, 211, 189, 255]
                            });
                        }
                    }
                }
            }
        }
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, size.width, size.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            encoder
                .write_header()
                .map_err(|e| e.to_string())?
                .write_image_data(&pixels)
                .map_err(|e| e.to_string())?;
        }
        Ok(bytes)
    }
    pub(crate) fn paint_cursor(&self, ctx: &egui::Context, page: super::RectPoints) {
        let Some(c) = self
            .cursor
            .get()
            .filter(|c| c.at.elapsed() < Duration::from_secs(5))
        else {
            return;
        };
        let scale = ctx.pixels_per_point();
        let p = egui::pos2(page.left + c.x / scale, page.top + c.y / scale);
        let painter = ctx
            .layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("agent-cursor"),
            ))
            .with_clip_rect(egui::Rect::from_min_size(
                egui::pos2(page.left, page.top),
                egui::vec2(page.width, page.height),
            ));
        let color = if c.clicked {
            egui::Color32::from_rgb(255, 183, 65)
        } else {
            egui::Color32::from_rgb(35, 211, 189)
        };
        painter.add(egui::Shape::convex_polygon(
            vec![
                p,
                p + egui::vec2(2., 22.),
                p + egui::vec2(8., 15.),
                p + egui::vec2(16., 13.),
            ],
            color,
            egui::Stroke::new(1.5_f32, egui::Color32::BLACK),
        ));
        painter.text(
            p + egui::vec2(20., 16.),
            egui::Align2::LEFT_TOP,
            "Agent",
            egui::FontId::proportional(11.),
            color,
        );
        if c.clicked && c.at.elapsed() < Duration::from_millis(600) {
            painter.circle_stroke(p, 12., egui::Stroke::new(2_f32, color));
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}
fn key(name: &str) -> Option<(Key, Code)> {
    let (key, code) = match name {
        "Tab" | "Shift+Tab" => (NamedKey::Tab, Code::Tab),
        "Enter" => (NamedKey::Enter, Code::Enter),
        "Escape" => (NamedKey::Escape, Code::Escape),
        "ArrowUp" => (NamedKey::ArrowUp, Code::ArrowUp),
        "ArrowDown" => (NamedKey::ArrowDown, Code::ArrowDown),
        "ArrowLeft" => (NamedKey::ArrowLeft, Code::ArrowLeft),
        "ArrowRight" => (NamedKey::ArrowRight, Code::ArrowRight),
        "Home" => (NamedKey::Home, Code::Home),
        "End" => (NamedKey::End, Code::End),
        "PageUp" => (NamedKey::PageUp, Code::PageUp),
        "PageDown" => (NamedKey::PageDown, Code::PageDown),
        "Backspace" => (NamedKey::Backspace, Code::Backspace),
        "Delete" => (NamedKey::Delete, Code::Delete),
        "Space" => return Some((Key::Character(" ".into()), Code::Space)),
        _ => return None,
    };
    Some((Key::Named(key), code))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn human_cancellation_revokes_observation_and_pending_action() {
        let agent = Agent::default();
        let snapshot = Snapshot {
            id: 1,
            tab: 1,
            generation: 2,
            url: "https://example.test/".into(),
            viewport: winit::dpi::PhysicalSize::new(800, 600),
        };
        *agent.snapshot.borrow_mut() = Some(snapshot.clone());
        let (reply, receive) = std::sync::mpsc::sync_channel(1);
        let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        *agent.pending.borrow_mut() = Some(Pending {
            task: AgentTask {
                tab_id: 1,
                request: AgentRequest::Move {
                    snapshot_id: 1,
                    x: 20.,
                    y: 30.,
                },
                cancelled: cancelled.clone(),
                reply,
            },
            snapshot,
            started: Instant::now(),
            input: None,
            files_sent: false,
            file_query: false,
            observation: None,
            png: None,
        });
        agent.cancel("Human input");
        assert!(cancelled.load(Ordering::SeqCst));
        assert!(agent.snapshot.borrow().is_none());
        assert!(!agent.busy());
        assert_eq!(receive.recv().unwrap().err().unwrap(), "Human input");
    }
}
