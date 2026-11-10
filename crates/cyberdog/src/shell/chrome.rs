//! Toolbar, bookmarks, and settings. Layout numbers change with the target OS.

use std::sync::mpsc::Sender;
use std::sync::Arc;

use cyberdog_core::Browser;
use egui::{
    epaint::PaintCallback, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Id, Margin, RichText, ScrollArea, Stroke, TextEdit, TextStyle, Vec2,
};

use super::Cmd;

#[derive(Clone, Copy)]
/// Every target compiles every layout arm. Only the host arm is constructed.
pub(crate) enum ShellKind {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Mac,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    Windows,
    #[cfg_attr(any(target_os = "macos", target_os = "windows"), allow(dead_code))]
    Linux,
}

pub(crate) fn shell_kind() -> ShellKind {
    #[cfg(target_os = "macos")]
    {
        ShellKind::Mac
    }
    #[cfg(target_os = "windows")]
    {
        ShellKind::Windows
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        ShellKind::Linux
    }
}

struct Metrics {
    toolbar_h: f32,
    status_h: f32,
    left_inset: i8,
    right_inset: i8,
    address_radius: u8,
    toolbar_bg: Color32,
}

fn metrics(kind: ShellKind) -> Metrics {
    match kind {
        ShellKind::Mac => Metrics {
            toolbar_h: 52.0,
            status_h: 22.0,
            left_inset: 78,
            right_inset: 12,
            address_radius: 8,
            toolbar_bg: Color32::from_rgb(246, 246, 246),
        },
        ShellKind::Windows => Metrics {
            toolbar_h: 40.0,
            status_h: 24.0,
            left_inset: 8,
            right_inset: 8,
            address_radius: 2,
            toolbar_bg: Color32::from_rgb(249, 249, 249),
        },
        ShellKind::Linux => Metrics {
            toolbar_h: 42.0,
            status_h: 22.0,
            left_inset: 10,
            right_inset: 10,
            address_radius: 4,
            toolbar_bg: Color32::from_rgb(237, 237, 237),
        },
    }
}

pub(crate) fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let (proportional, mono) = match shell_kind() {
        ShellKind::Mac => (
            [
                "/System/Library/Fonts/SFNS.ttf",
                "/System/Library/Fonts/SFNSRounded.ttf",
            ],
            ["/System/Library/Fonts/SFNSMono.ttf", ""],
        ),
        ShellKind::Windows => (
            ["C:/Windows/Fonts/segoeui.ttf", ""],
            ["C:/Windows/Fonts/consola.ttf", ""],
        ),
        ShellKind::Linux => (
            [
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/liberation2/LiberationSans-Regular.ttf",
            ],
            ["/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf", ""],
        ),
    };
    if let Some(bytes) = first_font(&proportional) {
        fonts
            .font_data
            .insert("ShellSans".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "ShellSans".into());
    }
    if let Some(bytes) = first_font(&mono) {
        fonts
            .font_data
            .insert("ShellMono".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "ShellMono".into());
    }
    ctx.set_fonts(fonts);
}

fn first_font(paths: &[&str]) -> Option<Vec<u8>> {
    paths
        .iter()
        .filter(|path| !path.is_empty())
        .find_map(|path| std::fs::read(path).ok())
}

pub(crate) fn install_visuals(ctx: &egui::Context) {
    let look = metrics(shell_kind());
    let mut visuals = egui::Visuals::light();
    visuals.window_fill = look.toolbar_bg;
    visuals.panel_fill = look.toolbar_bg;
    visuals.extreme_bg_color = Color32::WHITE;
    visuals.faint_bg_color = Color32::from_rgb(232, 232, 232);
    visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(28, 28, 30);
    visuals.widgets.inactive.fg_stroke.color = Color32::from_rgb(28, 28, 30);
    visuals.widgets.hovered.fg_stroke.color = Color32::from_rgb(28, 28, 30);
    visuals.selection.bg_fill = Color32::from_rgb(0, 122, 255);
    visuals.hyperlink_color = Color32::from_rgb(0, 102, 204);
    ctx.set_visuals(visuals);
    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = Vec2::new(6.0, 4.0);
    style.spacing.button_padding = Vec2::new(8.0, 4.0);
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.0));
    ctx.set_global_style(style);
}

pub(crate) struct Chrome {
    pub address: String,
    shown_url: String,
    pub address_focused: bool,
    pub focus_address: bool,
    pub show_bookmarks: bool,
    pub show_settings: bool,
    bookmark_query: String,
    draft_title: String,
    draft_url: String,
    draft_folder: String,
    editing: Option<u64>,
    allow_draft: String,
    deny_draft: String,
    js_source: String,
    status: String,
}

impl Chrome {
    pub(crate) fn new(js_source: String) -> Self {
        Self {
            address: String::new(),
            shown_url: String::new(),
            address_focused: false,
            focus_address: false,
            show_bookmarks: false,
            show_settings: false,
            bookmark_query: String::new(),
            draft_title: String::new(),
            draft_url: String::new(),
            draft_folder: "Bookmarks".into(),
            editing: None,
            allow_draft: String::new(),
            deny_draft: String::new(),
            js_source,
            status: String::new(),
        }
    }

    pub(crate) fn set_status(&mut self, status: String) {
        self.status = status;
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        browser: &Browser,
        cmds: &Sender<Cmd>,
        blit: Option<Arc<dyn Fn(egui::PaintCallbackInfo, &egui_glow::Painter) + Send + Sync>>,
    ) -> super::RectPoints {
        let ctx = ui.ctx().clone();
        self.sync_address(browser);
        if browser.loading() {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
        let look = metrics(shell_kind());
        egui::Panel::top("toolbar")
            .exact_size(look.toolbar_h)
            .frame(
                Frame::NONE
                    .fill(look.toolbar_bg)
                    .inner_margin(Margin {
                        left: look.left_inset,
                        right: look.right_inset,
                        top: 8,
                        bottom: 6,
                    }),
            )
            .show_inside(ui, |ui| {
                self.toolbar(ui, browser, cmds);
            });
        egui::Panel::bottom("status")
            .exact_size(look.status_h)
            .frame(
                Frame::NONE
                    .fill(look.toolbar_bg)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(214, 214, 214)))
                    .inner_margin(Margin::symmetric(12, 2)),
            )
            .show_inside(ui, |ui| {
                self.status_line(ui, browser);
            });
        let mut page = super::RectPoints::default();
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(Color32::WHITE))
            .show_inside(ui, |ui| {
                let rect = ui.max_rect();
                page = super::RectPoints {
                    left: rect.min.x,
                    top: rect.min.y,
                    width: rect.width(),
                    height: rect.height(),
                };
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::WHITE);
                if let Some(blit) = blit {
                    ui.painter().add(PaintCallback {
                        rect,
                        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                            blit(info, painter);
                        })),
                    });
                }
            });
        self.bookmark_window(&ctx, browser, cmds);
        self.settings_window(&ctx, browser, cmds);
        page
    }

    fn sync_address(&mut self, browser: &Browser) {
        if self.address_focused {
            return;
        }
        if let Some(page) = browser.page() {
            if page.url != self.shown_url {
                self.address = page.url.clone();
                self.shown_url = page.url;
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, browser: &Browser, cmds: &Sender<Cmd>) {
        let look = metrics(shell_kind());
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui.button("‹").on_hover_text("Back").clicked() {
                let _ = cmds.send(Cmd::Back);
            }
            if ui.button("›").on_hover_text("Forward").clicked() {
                let _ = cmds.send(Cmd::Forward);
            }
            if browser.loading() {
                if ui.button("×").on_hover_text("Stop").clicked() {
                    let _ = cmds.send(Cmd::Stop);
                }
            } else if ui.button("↻").on_hover_text("Reload").clicked() {
                let _ = cmds.send(Cmd::Reload);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Settings").clicked() {
                    self.show_settings = !self.show_settings;
                }
                if ui.button("Bookmarks").clicked() {
                    self.show_bookmarks = !self.show_bookmarks;
                }
                let saved = browser
                    .page()
                    .is_some_and(|page| browser.is_bookmarked(&page.url));
                let star = if saved { "★" } else { "☆" };
                if ui.button(star).on_hover_text("Bookmark this page").clicked() {
                    if let Some(page) = browser.page() {
                        let _ = browser.toggle_bookmark(&page.url, &page.title);
                    }
                }
                if ui.button("Allow").on_hover_text("Allow this site").clicked() {
                    self.allow_current(browser, cmds);
                }
                let frame = Frame::NONE
                    .fill(Color32::WHITE)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(198, 198, 200)))
                    .corner_radius(CornerRadius::same(look.address_radius))
                    .inner_margin(Margin::symmetric(8, 3));
                frame.show(ui, |ui| {
                    let response = ui.add(
                        TextEdit::singleline(&mut self.address)
                            .hint_text("Search or enter address")
                            .desired_width(ui.available_width())
                            .frame(Frame::NONE)
                            .id(Id::new("address")),
                    );
                    if self.focus_address {
                        response.request_focus();
                        self.focus_address = false;
                    }
                    self.address_focused = response.has_focus();
                    let submit = response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if submit || ui.input(|input| input.key_pressed(egui::Key::Enter) && response.has_focus())
                    {
                        let url = self.address.clone();
                        let _ = cmds.send(Cmd::Go(url));
                    }
                });
            });
        });
    }

    fn allow_current(&mut self, browser: &Browser, cmds: &Sender<Cmd>) {
        let Some(page) = browser.page() else {
            return;
        };
        let Ok(url) = url::Url::parse(&page.url) else {
            return;
        };
        let Some(host) = url.host_str() else {
            return;
        };
        match browser.allow_host(host) {
            Ok(()) => {
                self.status = format!("allowed {host}");
                let _ = cmds.send(Cmd::Reload);
            }
            Err(err) => self.status = err.to_string(),
        }
    }

    fn status_line(&mut self, ui: &mut egui::Ui, browser: &Browser) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if browser.loading() {
                ui.label(RichText::new("Loading").small().strong());
            }
            if let Some(page) = browser.page() {
                if page.rewritten {
                    ui.label(RichText::new("Rewritten").small().strong());
                }
                if page.blocked {
                    ui.label(RichText::new("Blocked").small().strong());
                }
                if !page.title.is_empty() {
                    ui.label(RichText::new(&page.title).small());
                }
                if !page.scripts_run.is_empty() {
                    ui.label(
                        RichText::new(format!("{} scripts", page.scripts_run.len())).small(),
                    );
                }
            }
            if !self.status.is_empty() {
                ui.label(RichText::new(&self.status).small());
            } else if let Some(error) = browser.last_error() {
                ui.label(RichText::new(error).small().color(Color32::from_rgb(176, 48, 32)));
            }
        });
    }

    fn bookmark_window(&mut self, ctx: &egui::Context, browser: &Browser, cmds: &Sender<Cmd>) {
        if !self.show_bookmarks {
            return;
        }
        let mut open = true;
        egui::Window::new("Bookmarks")
            .open(&mut open)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Search");
                    ui.add(TextEdit::singleline(&mut self.bookmark_query).desired_width(240.0));
                });
                let items = browser.bookmarks(&self.bookmark_query);
                ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                    for item in items {
                        ui.horizontal(|ui| {
                            if ui.button("Open").clicked() {
                                let _ = cmds.send(Cmd::Go(item.url.clone()));
                            }
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&item.title).strong());
                                ui.label(
                                    RichText::new(format!("{} · {}", item.folder, item.url))
                                        .small(),
                                );
                            });
                            if ui.button("Edit").clicked() {
                                self.editing = Some(item.id);
                                self.draft_title = item.title.clone();
                                self.draft_url = item.url.clone();
                                self.draft_folder = item.folder.clone();
                            }
                            if ui.button("Delete").clicked() {
                                let _ = browser.remove_bookmark(item.id);
                            }
                        });
                        ui.separator();
                    }
                });
                ui.label(if self.editing.is_some() {
                    "Edit bookmark"
                } else {
                    "Add bookmark"
                });
                ui.horizontal(|ui| {
                    ui.label("Title");
                    ui.add(TextEdit::singleline(&mut self.draft_title).desired_width(280.0));
                });
                ui.horizontal(|ui| {
                    ui.label("URL");
                    ui.add(TextEdit::singleline(&mut self.draft_url).desired_width(280.0));
                });
                ui.horizontal(|ui| {
                    ui.label("Folder");
                    ui.add(TextEdit::singleline(&mut self.draft_folder).desired_width(200.0));
                });
                if ui.button("Save bookmark").clicked() {
                    let result = if let Some(id) = self.editing {
                        browser.update_bookmark(
                            id,
                            &self.draft_title,
                            &self.draft_url,
                            &self.draft_folder,
                        )
                    } else {
                        browser.add_bookmark(&self.draft_title, &self.draft_url, &self.draft_folder)
                    };
                    self.status = match result {
                        Ok(_) => {
                            self.editing = None;
                            self.draft_title.clear();
                            self.draft_url.clear();
                            "bookmark saved".into()
                        }
                        Err(err) => err.to_string(),
                    };
                }
            });
        self.show_bookmarks = open;
    }

    fn settings_window(&mut self, ctx: &egui::Context, browser: &Browser, cmds: &Sender<Cmd>) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let mut save_js = false;
        egui::Window::new("Settings")
            .open(&mut open)
            .default_width(520.0)
            .show(ctx, |ui| {
                ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                    let state = browser.block_state();
                    let mut enabled = state.enabled;
                    if ui
                        .checkbox(&mut enabled, "Block trackers and ads")
                        .changed()
                    {
                        let _ = browser.set_blocklist_enabled(enabled);
                    }
                    ui.label(format!("{} embedded domains", state.embedded));
                    ui.separator();
                    ui.label(RichText::new("Allow").strong());
                    ui.horizontal(|ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.allow_draft)
                                .hint_text("example.com")
                                .desired_width(220.0),
                        );
                        if ui.button("Allow").clicked() {
                            match browser.allow_host(&self.allow_draft) {
                                Ok(()) => self.allow_draft.clear(),
                                Err(err) => self.status = err.to_string(),
                            }
                        }
                    });
                    for host in &state.allow {
                        ui.horizontal(|ui| {
                            ui.label(host);
                            if ui.button("Remove").clicked() {
                                let _ = browser.unallow_host(host);
                            }
                        });
                    }
                    ui.label(RichText::new("Extra blocks").strong());
                    ui.horizontal(|ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.deny_draft)
                                .hint_text("tracker.example")
                                .desired_width(220.0),
                        );
                        if ui.button("Block").clicked() {
                            match browser.deny_host(&self.deny_draft) {
                                Ok(()) => self.deny_draft.clear(),
                                Err(err) => self.status = err.to_string(),
                            }
                        }
                    });
                    let state = browser.block_state();
                    for host in &state.deny {
                        ui.horizontal(|ui| {
                            ui.label(host);
                            if ui.button("Remove").clicked() {
                                let _ = browser.undeny_host(host);
                            }
                        });
                    }
                    ui.separator();
                    ui.label(RichText::new("Fix scripts").strong());
                    for script in browser.scripts() {
                        let domains = if script.domains.is_empty() {
                            "library".into()
                        } else {
                            script.domains.join(", ")
                        };
                        ui.label(format!("{} · {} · {domains}", script.name, script.priority));
                        if let Some(error) = &script.error {
                            ui.label(RichText::new(error).small().color(Color32::from_rgb(176, 48, 32)));
                        }
                    }
                    if ui.button("Run fix scripts again").clicked() {
                        let _ = cmds.send(Cmd::Reprocess);
                    }
                    ui.separator();
                    ui.label(RichText::new("Last-resort JavaScript").strong());
                    ui.label("Runs once in a throwaway engine, then the engine is destroyed.");
                    ui.add(
                        TextEdit::multiline(&mut self.js_source)
                            .desired_width(f32::INFINITY)
                            .desired_rows(8),
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Run once").clicked() {
                            save_js = true;
                            let _ = cmds.send(Cmd::Js(self.js_source.clone()));
                        }
                        if ui.button("Save draft").clicked() {
                            save_js = true;
                        }
                    });
                });
            });
        if save_js {
            if let Err(err) = browser.set_js_draft(&self.js_source) {
                self.status = err.to_string();
            }
        }
        if !open {
            let _ = browser.set_js_draft(&self.js_source);
        }
        self.show_settings = open;
    }
}

pub(crate) fn page_pixel_size(page: super::RectPoints, scale: f32) -> (u32, u32) {
    let width = (page.width * scale).round().max(1.0) as u32;
    let height = (page.height * scale).round().max(1.0) as u32;
    (width, height)
}
