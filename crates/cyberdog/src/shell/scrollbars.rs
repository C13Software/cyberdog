//! Servo does not yet draw scrollbars. These controls use its real root scroll
//! offsets and document dimensions, without enabling website JavaScript.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use egui::{Color32, CornerRadius, CursorIcon, Id, Pos2, Rect, Sense, Ui};
use servo::{JSValue, WebView};

const WIDTH: f32 = 13.0;
const MIN_THUMB: f32 = 28.0;
const QUERY_INTERVAL: Duration = Duration::from_millis(80);

pub(crate) const METRICS_SCRIPT: &str = r#"(() => {
    const e=document.scrollingElement || document.documentElement;
    return {x:window.scrollX,y:window.scrollY,width:window.innerWidth,height:window.innerHeight,
        scrollWidth:e.scrollWidth,scrollHeight:e.scrollHeight};
})()"#;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Metrics {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scroll_width: f64,
    scroll_height: f64,
}

impl Metrics {
    fn from_js(value: JSValue) -> Option<Self> {
        let JSValue::Object(mut fields) = value else {
            return None;
        };
        let mut number = |name: &str| match fields.remove(name)? {
            JSValue::Number(value)
                if value.is_finite() && (value >= 0.0 || name == "x" || name == "y") =>
            {
                Some(value)
            }
            _ => None,
        };
        let mut metrics = Self {
            x: number("x")?,
            y: number("y")?,
            width: number("width")?,
            height: number("height")?,
            scroll_width: number("scrollWidth")?,
            scroll_height: number("scrollHeight")?,
        };
        // The pinned Servo uses positive root offsets even for RTL documents.
        metrics.x = metrics.x.clamp(0.0, metrics.max_x());
        metrics.y = metrics.y.clamp(0.0, metrics.max_y());
        Some(metrics)
    }
    fn max_x(self) -> f64 {
        (self.scroll_width - self.width).max(0.0)
    }
    fn max_y(self) -> f64 {
        (self.scroll_height - self.height).max(0.0)
    }
    fn horizontal(self) -> bool {
        self.width > 0.0 && self.max_x() > 1.0
    }
    fn vertical(self) -> bool {
        self.height > 0.0 && self.max_y() > 1.0
    }
}

#[derive(Default)]
struct Probe {
    metrics: Cell<Metrics>,
    pending: Cell<bool>,
    dirty: Cell<bool>,
    revision: Cell<u64>,
    request: Cell<u64>,
}

pub(crate) struct Scrollbars {
    id: Id,
    probe: Rc<Probe>,
    queried_at: Option<Instant>,
    drag: Option<(bool, f32)>,
    capture: bool,
    full: Rect,
    target: Option<(f64, f64)>,
}

impl Scrollbars {
    pub(crate) fn new(tab_id: u64) -> Self {
        let probe = Rc::new(Probe::default());
        probe.dirty.set(true);
        Self {
            id: Id::new(("page-scrollbars", tab_id)),
            probe,
            queried_at: None,
            drag: None,
            capture: false,
            full: Rect::NOTHING,
            target: None,
        }
    }
    pub(crate) fn reset(&mut self) {
        self.probe.metrics.set(Metrics::default());
        self.probe
            .revision
            .set(self.probe.revision.get().wrapping_add(1));
        self.probe
            .request
            .set(self.probe.request.get().wrapping_add(1));
        self.probe.pending.set(false);
        self.probe.dirty.set(true);
        self.queried_at = None;
        self.drag = None;
        self.capture = false;
        self.target = None;
    }
    pub(crate) fn mark_dirty(&self) {
        self.probe.dirty.set(true);
    }
    pub(crate) fn capturing_pointer(&self) -> bool {
        self.capture
    }
    pub(crate) fn hit_test(&self, point: Pos2) -> bool {
        self.full.contains(point) && !self.content_rect(self.full).contains(point)
    }

    /// At most one query is pending. A changed frame requests a query; unchanged
    /// replies stop repainting, avoiding a permanent polling/render loop.
    pub(crate) fn poll(&mut self, view: &WebView, wake: impl Fn() + 'static) -> Option<Duration> {
        if !self.probe.dirty.get() || self.probe.pending.get() {
            return None;
        }
        if let Some(remaining) = self
            .queried_at
            .and_then(|at| QUERY_INTERVAL.checked_sub(at.elapsed()))
        {
            return Some(remaining);
        }
        self.queried_at = Some(Instant::now());
        self.probe.pending.set(true);
        self.probe.dirty.set(false);
        let probe = self.probe.clone();
        let revision = probe.revision.get();
        let request = probe.request.get().wrapping_add(1);
        probe.request.set(request);
        view.evaluate_javascript(METRICS_SCRIPT, move |result| {
            if request != probe.request.get() {
                return;
            }
            // Navigation and newer drag positions invalidate old observations.
            if revision != probe.revision.get() {
                probe.pending.set(false);
                if probe.dirty.get() {
                    wake();
                }
                return;
            }
            probe.pending.set(false);
            if let Some(metrics) = result.ok().and_then(Metrics::from_js) {
                let changed = probe.metrics.replace(metrics) != metrics;
                if changed || probe.dirty.get() {
                    wake();
                }
            }
        });
        None
    }

    pub(crate) fn content_rect(&self, full: Rect) -> Rect {
        let metrics = self.probe.metrics.get();
        Rect::from_min_max(
            full.min,
            Pos2::new(
                (full.right() - if metrics.vertical() { WIDTH } else { 0.0 }).max(full.left()),
                (full.bottom() - if metrics.horizontal() { WIDTH } else { 0.0 }).max(full.top()),
            ),
        )
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, full: Rect) {
        self.full = full;
        if !ui.input(|input| input.pointer.primary_down()) {
            self.capture = false;
            self.drag = None;
        }
        let content = self.content_rect(full);
        let metrics = self.probe.metrics.get();
        if metrics.vertical() {
            let track = Rect::from_min_max(
                Pos2::new(content.right(), full.top()),
                Pos2::new(full.right(), content.bottom()),
            );
            self.axis(
                ui,
                track,
                true,
                metrics.height,
                metrics.scroll_height,
                metrics.y,
            );
        }
        if metrics.horizontal() {
            let track = Rect::from_min_max(
                Pos2::new(full.left(), content.bottom()),
                Pos2::new(content.right(), full.bottom()),
            );
            self.axis(
                ui,
                track,
                false,
                metrics.width,
                metrics.scroll_width,
                metrics.x,
            );
        }
        if metrics.horizontal() && metrics.vertical() {
            ui.painter().rect_filled(
                Rect::from_min_max(content.max, full.max),
                0.0,
                ui.visuals().panel_fill,
            );
        }
    }

    fn axis(
        &mut self,
        ui: &mut Ui,
        track: Rect,
        vertical: bool,
        viewport: f64,
        document: f64,
        offset: f64,
    ) {
        let length = if vertical {
            track.height()
        } else {
            track.width()
        };
        let origin = if vertical { track.top() } else { track.left() };
        let (start, size) = thumb_geometry(length, viewport, document, offset);
        let thumb = if vertical {
            Rect::from_min_max(
                Pos2::new(track.left(), origin + start),
                Pos2::new(track.right(), origin + start + size),
            )
        } else {
            Rect::from_min_max(
                Pos2::new(origin + start, track.top()),
                Pos2::new(origin + start + size, track.bottom()),
            )
        };
        let response = ui
            .interact(track, self.id.with(vertical), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::Default);
        if response.is_pointer_button_down_on() {
            self.capture = true;
            if self.drag.is_none() {
                if let Some(pointer) = response.interact_pointer_pos() {
                    let position = if vertical { pointer.y } else { pointer.x };
                    if thumb.contains(pointer) {
                        self.drag = Some((vertical, position - origin - start));
                    } else if ui.input(|input| input.pointer.primary_pressed()) {
                        let next = offset
                            + if position < origin + start {
                                -viewport * 0.9
                            } else {
                                viewport * 0.9
                            };
                        self.queue_axis(vertical, next);
                    }
                }
            }
        }
        if let Some((axis, grab)) = self.drag {
            if axis == vertical {
                if let Some(pointer) = ui.input(|input| input.pointer.interact_pos()) {
                    let position = if vertical { pointer.y } else { pointer.x };
                    self.queue_axis(
                        vertical,
                        offset_for_thumb(
                            position - origin - grab,
                            length,
                            size,
                            viewport,
                            document,
                        ),
                    );
                }
            }
        }
        let dark = ui.visuals().dark_mode;
        let track_color = if dark {
            Color32::from_gray(36)
        } else {
            Color32::from_gray(245)
        };
        let active = response.hovered() || self.drag.is_some_and(|(axis, _)| axis == vertical);
        let shade = if dark {
            if active {
                164
            } else {
                115
            }
        } else if active {
            120
        } else {
            162
        };
        ui.painter().rect_filled(track, 0.0, track_color);
        ui.painter().rect_filled(
            thumb.shrink(3.0),
            CornerRadius::same(5),
            Color32::from_gray(shade),
        );
    }

    fn queue_axis(&mut self, vertical: bool, offset: f64) {
        let mut metrics = self.probe.metrics.get();
        if vertical {
            metrics.y = offset.clamp(0.0, metrics.max_y());
        } else {
            metrics.x = offset.clamp(0.0, metrics.max_x());
        }
        self.probe.metrics.set(metrics);
        self.probe
            .revision
            .set(self.probe.revision.get().wrapping_add(1));
        self.target = Some((metrics.x, metrics.y));
    }
    pub(crate) fn take_target(&mut self) -> Option<(f64, f64)> {
        self.target.take()
    }
}

fn thumb_geometry(track: f32, viewport: f64, document: f64, offset: f64) -> (f32, f32) {
    let size = (track * (viewport / document.max(viewport).max(1.0)) as f32)
        .clamp(MIN_THUMB.min(track), track);
    let range = (document - viewport).max(0.0);
    let position = if range > 0.0 {
        (offset / range).clamp(0.0, 1.0) as f32 * (track - size)
    } else {
        0.0
    };
    (position, size)
}

fn offset_for_thumb(position: f32, track: f32, thumb: f32, viewport: f64, document: f64) -> f64 {
    let travel = track - thumb;
    if travel <= 0.0 {
        return 0.0;
    }
    (position / travel).clamp(0.0, 1.0) as f64 * (document - viewport).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thumb_size_position_and_drag_follow_real_document_extent() {
        assert_eq!(thumb_geometry(600.0, 600.0, 2400.0, 0.0), (0.0, 150.0));
        assert_eq!(thumb_geometry(600.0, 600.0, 2400.0, 900.0), (225.0, 150.0));
        assert_eq!(offset_for_thumb(450.0, 600.0, 150.0, 600.0, 2400.0), 1800.0);
        assert_eq!(offset_for_thumb(-100.0, 600.0, 150.0, 600.0, 2400.0), 0.0);
        assert_eq!(offset_for_thumb(999.0, 600.0, 150.0, 600.0, 2400.0), 1800.0);
    }
    #[test]
    fn short_pages_have_no_gutter_and_navigation_discards_old_scrollbars() {
        let mut bars = Scrollbars::new(1);
        let full = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        assert_eq!(bars.content_rect(full), full);
        bars.probe.metrics.set(Metrics {
            width: 800.0,
            height: 600.0,
            scroll_width: 1600.0,
            scroll_height: 2400.0,
            ..Default::default()
        });
        assert_eq!(bars.content_rect(full).size(), egui::vec2(787.0, 587.0));
        bars.reset();
        assert_eq!(bars.content_rect(full), full);
    }
    #[test]
    fn malformed_metrics_cannot_create_a_scrollbar_or_nonfinite_scroll_target() {
        assert!(Metrics::from_js(JSValue::Null).is_none());
        let mut fields = std::collections::HashMap::new();
        for name in ["x", "y", "width", "height", "scrollWidth", "scrollHeight"] {
            fields.insert(name.into(), JSValue::Number(f64::NAN));
        }
        assert!(Metrics::from_js(JSValue::Object(fields)).is_none());
    }

    #[test]
    fn dragging_the_thumb_tracks_scroll_and_keeps_capture_outside_the_gutter() {
        let mut bars = Scrollbars::new(1);
        bars.probe.metrics.set(Metrics {
            width: 800.0,
            height: 600.0,
            scroll_width: 800.0,
            scroll_height: 2400.0,
            ..Default::default()
        });
        let context = egui::Context::default();
        let full = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut frame = |events| {
            let _ = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(full),
                    events,
                    ..Default::default()
                },
                |ui| bars.show(ui, full),
            );
        };
        frame(Vec::new());
        let start = egui::pos2(793.0, 75.0);
        frame(vec![
            egui::Event::PointerMoved(start),
            egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        assert!(bars.capturing_pointer());
        bars.take_target();
        let end = egui::pos2(600.0, 525.0);
        let _ = context.run_ui(
            egui::RawInput {
                screen_rect: Some(full),
                events: vec![egui::Event::PointerMoved(end)],
                ..Default::default()
            },
            |ui| bars.show(ui, full),
        );
        assert!(bars.capturing_pointer());
        assert_eq!(bars.take_target(), Some((0.0, 1800.0)));
        let _ = context.run_ui(
            egui::RawInput {
                screen_rect: Some(full),
                events: vec![egui::Event::PointerButton {
                    pos: end,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| bars.show(ui, full),
        );
        assert!(!bars.capturing_pointer());
    }
}
