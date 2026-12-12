//! Browser chrome. The page remains a separate input surface below the tabs.

use super::Cmd;
use cyberdog_core::Browser;
use egui::{
    epaint::PaintCallback, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Id, Margin, Pos2, Rect, RichText, ScrollArea, Sense, Shape, Stroke, TextEdit, TextStyle,
    Vec2,
};
use std::hash::{Hash, Hasher};
use std::sync::{mpsc::Sender, Arc};

struct PageDetails {
    fingerprint: u64,
    url: String,
    title: String,
    privacy: cyberdog_core::PrivacyMetrics,
}

#[derive(Clone, Copy)]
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
fn toolbar_inset() -> i8 {
    // AppKit owns a separate titlebar above the client toolbar.
    12
}
fn surface(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(36, 37, 40)
    } else {
        Color32::from_rgb(239, 240, 242)
    }
}
fn separator(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(63, 64, 68)
    } else {
        Color32::from_rgb(211, 213, 216)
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
    // Keep egui's system theme preference, then tune both themes consistently.
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = Vec2::new(6.0, 6.0);
            style.spacing.button_padding = Vec2::new(10.0, 5.0);
            style.spacing.interact_size = Vec2::new(28.0, 28.0);
            style.visuals.selection.bg_fill = Color32::from_rgb(0, 112, 235);
            style.visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
            style.visuals.weak_text_color = Some(match theme {
                egui::Theme::Dark => Color32::from_gray(160),
                egui::Theme::Light => Color32::from_gray(100),
            });
            style.visuals.hyperlink_color = Color32::from_rgb(0, 112, 235);
            style.visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
            style.visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
            style.visuals.widgets.active.corner_radius = CornerRadius::same(6);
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
        });
    }
}

pub(crate) struct Chrome {
    pub address: String,
    shown_url: String,
    shown_tab: u64,
    reveal_tab: bool,
    pub address_focused: bool,
    pub focus_address: bool,
    pub show_bookmarks: bool,
    pub show_settings: bool,
    pub drag_requested: bool,
    allow_draft: String,
    deny_draft: String,
    js_source: String,
    status: String,
    agent_typing: bool,
    settings_tab: usize,
    settings_message: Option<Result<String, String>>,
    settings_initialized: bool,
    history_entries_draft: usize,
    history_budget_draft: usize,
    script_name: String,
    script_source: String,
    script_original: String,
    script_original_name: String,
    pending_script: Option<String>,
    confirm_script_delete: bool,
    telemetry: Option<super::telemetry::FooterSnapshot>,
    page_details_open: bool,
    javascript_offer: Option<(u64, u64)>,
    page_details: Option<PageDetails>,
    javascript_site_draft: String,
    api_key: Option<String>,
    activity: cyberdog_core::AgentActivitySnapshot,
    activity_pending: bool,
    activity_updated: f64,
    activity_live: bool,
    activity_filter: String,
    activity_mode: String,
    activity_session: String,
    activity_errors: bool,
    find_open: bool,
    find_focus: bool,
    find_focused: bool,
    find_query: String,
    find_status: String,
    find_changed_at: Option<f64>,
}
impl Chrome {
    pub(crate) fn new(js_source: String) -> Self {
        Self {
            address: String::new(),
            shown_url: String::new(),
            shown_tab: 0,
            reveal_tab: true,
            address_focused: false,
            focus_address: false,
            show_bookmarks: false,
            show_settings: false,
            drag_requested: false,
            allow_draft: String::new(),
            deny_draft: String::new(),
            js_source,
            status: String::new(),
            agent_typing: false,
            settings_tab: 0,
            settings_message: None,
            settings_initialized: false,
            history_entries_draft: 24,
            history_budget_draft: 64,
            script_name: "example-com.fix".into(),
            script_source: String::new(),
            script_original: String::new(),
            script_original_name: "example-com.fix".into(),
            pending_script: None,
            confirm_script_delete: false,
            telemetry: None,
            page_details_open: false,
            javascript_offer: None,
            page_details: None,
            javascript_site_draft: String::new(),
            api_key: None,
            activity: Default::default(),
            activity_pending: false,
            activity_updated: f64::NEG_INFINITY,
            activity_live: true,
            activity_filter: String::new(),
            activity_mode: String::new(),
            activity_session: String::new(),
            activity_errors: false,
            find_open: false,
            find_focus: false,
            find_focused: false,
            find_query: String::new(),
            find_status: String::new(),
            find_changed_at: None,
        }
    }
    pub(crate) fn set_settings_result(
        &mut self,
        result: Result<String, String>,
        browser: &Browser,
    ) {
        if result.is_ok()
            && browser
                .script_source(&self.script_name)
                .is_ok_and(|script| script.source == self.script_source)
        {
            self.script_original = self.script_source.clone();
            self.script_original_name = self.script_name.clone();
        }
        self.settings_message = Some(result);
    }
    pub(crate) fn set_agent_activity(&mut self, snapshot: cyberdog_core::AgentActivitySnapshot) {
        self.activity = snapshot;
        self.activity_pending = false;
    }

    pub(crate) fn set_agent_typing(&mut self, typing: bool) {
        self.agent_typing = typing;
    }

    pub(crate) fn set_api_result(&mut self, result: Result<cyberdog_core::AgentApiResult, String>) {
        match result {
            Ok(result) => {
                if let Some(key) = result.key {
                    self.api_key = Some(key);
                }
                self.settings_message = Some(Ok(if result.state.enabled {
                    format!(
                        "API on at http://127.0.0.1:{} — access key required.",
                        result.state.port
                    )
                } else {
                    "API off. No agent listener is running.".into()
                }));
            }
            Err(error) => {
                self.status = error.clone();
                self.settings_message = Some(Err(error));
            }
        }
    }

    pub(crate) fn text_input_focused(&self) -> bool {
        self.address_focused || self.find_focused
    }
    pub(crate) fn open_find(&mut self) {
        self.find_open = true;
        self.find_focus = true;
        self.find_status.clear();
        self.find_changed_at = Some(0.0);
    }
    pub(crate) fn set_find_result(&mut self, result: Result<String, String>) {
        if self.find_query.trim().is_empty() {
            self.find_status.clear();
            return;
        }
        self.find_status = match result {
            Ok(text) => match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(value) => {
                    let index = value["index"].as_u64().unwrap_or(0);
                    let total = value["total"].as_u64().unwrap_or(0);
                    if total == 0 {
                        "No matches".into()
                    } else {
                        format!(
                            "{index} of {total}{}",
                            if value["truncated"] == true { "+" } else { "" }
                        )
                    }
                }
                Err(_) => "Could not search this document".into(),
            },
            Err(error) => error,
        };
    }

    fn find_bar(&mut self, ui: &mut egui::Ui, cmds: &Sender<Cmd>) {
        let now = ui.input(|input| input.time);
        ui.horizontal_centered(|ui| {
            ui.label("Find in page");
            let input = ui.add(
                TextEdit::singleline(&mut self.find_query)
                    .id(Id::new("page-find"))
                    .desired_width(230.0)
                    .char_limit(256),
            );
            if self.find_focus {
                input.request_focus();
                self.find_focus = false;
            }
            self.find_focused = input.has_focus();
            if input.changed() {
                self.find_changed_at = Some(now);
                self.find_status.clear();
            }
            let previous = ui
                .button("↑")
                .on_hover_text("Previous match (Shift+Enter)")
                .clicked();
            let next = ui.button("↓").on_hover_text("Next match (Enter)").clicked();
            let enter = input.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if previous || next || enter {
                let direction = if previous || (enter && ui.input(|i| i.modifiers.shift)) {
                    -1
                } else {
                    1
                };
                let _ = cmds.send(Cmd::Find(self.find_query.clone(), direction, false));
                self.find_changed_at = None;
            }
            ui.add(egui::Label::new(&self.find_status).truncate());
            if ui.button("Done").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.find_open = false;
                self.find_focused = false;
                self.find_changed_at = None;
                input.surrender_focus();
                let _ = cmds.send(Cmd::Find(String::new(), 0, true));
            }
        });
        if let Some(changed) = self.find_changed_at {
            if now - changed >= 0.15 {
                let _ = cmds.send(Cmd::Find(self.find_query.clone(), 0, false));
                self.find_changed_at = None;
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(150));
            }
        }
    }

    pub(crate) fn set_status(&mut self, status: String) {
        self.status = status;
    }
    pub(crate) fn overlay_open(&self) -> bool {
        self.page_details_open
    }
    pub(crate) fn offer_javascript_reload(&mut self, tab: u64, generation: u64) {
        self.javascript_offer = Some((tab, generation));
    }
    pub(crate) fn set_telemetry(&mut self, snapshot: super::telemetry::FooterSnapshot) {
        self.telemetry = Some(snapshot);
    }
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        browser: &Browser,
        cmds: &Sender<Cmd>,
        blit: Option<Arc<dyn Fn(egui::PaintCallbackInfo, &egui_glow::Painter) + Send + Sync>>,
        mut scrollbars: Option<&mut super::scrollbars::Scrollbars>,
    ) -> super::RectPoints {
        if self.shown_tab != browser.active_tab_id() {
            ui.memory_mut(|memory| memory.surrender_focus(Id::new("address")));
        }
        self.sync_address(browser);
        let bg = surface(ui);
        egui::Panel::top("toolbar")
            .exact_size(52.0)
            .frame(Frame::NONE.fill(bg).inner_margin(Margin {
                left: toolbar_inset(),
                right: 12,
                top: 10,
                bottom: 10,
            }))
            .show_inside(ui, |ui| {
                let blank = Rect::from_min_max(
                    Pos2::new(ui.max_rect().left(), ui.max_rect().top() - 10.0),
                    Pos2::new(ui.max_rect().right(), ui.max_rect().top()),
                );
                if ui
                    .interact(blank, Id::new("toolbar-drag"), Sense::drag())
                    .drag_started()
                {
                    self.drag_requested = true;
                }
                self.toolbar(ui, browser, cmds);
            });
        egui::Panel::top("tabs")
            .exact_size(36.0)
            .frame(Frame::NONE.fill(bg).inner_margin(Margin {
                left: 8,
                right: 8,
                top: 3,
                bottom: 3,
            }))
            .show_inside(ui, |ui| self.tab_strip(ui, browser, cmds));
        if self.find_open {
            egui::Panel::top("find-bar")
                .exact_size(42.0)
                .frame(Frame::NONE.fill(bg).inner_margin(Margin::symmetric(12, 5)))
                .show_inside(ui, |ui| self.find_bar(ui, cmds));
        }
        egui::Panel::bottom("status")
            .exact_size(24.0)
            .frame(Frame::NONE.fill(bg).inner_margin(Margin::symmetric(12, 0)))
            .show_inside(ui, |ui| {
                ui.painter().hline(
                    ui.max_rect().x_range(),
                    ui.max_rect().top(),
                    Stroke::new(1.0_f32, separator(ui)),
                );
                self.status_line(ui, browser, cmds);
            });
        let mut page = super::RectPoints::default();
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(Color32::WHITE))
            .show_inside(ui, |ui| {
                let full = ui.max_rect();
                let rect = scrollbars
                    .as_ref()
                    .map_or(full, |bars| bars.content_rect(full));
                page = super::RectPoints {
                    left: rect.left(),
                    top: rect.top(),
                    width: rect.width(),
                    height: rect.height(),
                };
                ui.painter()
                    .rect_filled(rect, CornerRadius::ZERO, Color32::WHITE);
                if let Some(blit) = blit {
                    ui.painter().add(PaintCallback {
                        rect,
                        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                            blit(info, painter)
                        })),
                    });
                }
                if let Some(bars) = scrollbars.as_mut() {
                    bars.show(ui, full);
                }
            });
        page
    }
    fn sync_address(&mut self, browser: &Browser) {
        let tab = browser.active_tab_id();
        if tab != self.shown_tab {
            self.address_focused = false;
            self.shown_url.clear();
            self.shown_tab = tab;
            self.reveal_tab = true;
            self.status.clear();
            self.page_details_open = false;
            self.page_details = None;
        }
        if self.address_focused {
            return;
        }
        if let Some(page) = browser.page_shared() {
            let url = self
                .telemetry
                .as_ref()
                .and_then(|metrics| metrics.live_url.as_ref())
                .unwrap_or(&page.url);
            if self.shown_url != *url {
                self.address = if url == "cyberdog:home" {
                    String::new()
                } else {
                    url.clone()
                };
                self.shown_url.clone_from(url);
                self.page_details_open = false;
                self.page_details = None;
                if self.find_open {
                    self.find_status.clear();
                    self.find_changed_at = Some(0.0);
                }
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, browser: &Browser, cmds: &Sender<Cmd>) {
        let tab = browser.active_tab_id();
        let tabs = browser.tabs();
        let current = tabs.entries.iter().find(|entry| entry.id == tab);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if icon_button(
                ui,
                Icon::Back,
                "Back (⌘[)",
                current.is_some_and(|t| t.can_go_back),
                false,
            )
            .clicked()
            {
                let _ = cmds.send(Cmd::Back(tab));
            }
            if icon_button(
                ui,
                Icon::Forward,
                "Forward (⌘])",
                current.is_some_and(|t| t.can_go_forward),
                false,
            )
            .clicked()
            {
                let _ = cmds.send(Cmd::Forward(tab));
            }
            let loading = browser.loading();
            if icon_button(
                ui,
                if loading { Icon::Close } else { Icon::Reload },
                if loading {
                    "Stop loading"
                } else {
                    "Reload (⌘R)"
                },
                true,
                false,
            )
            .clicked()
            {
                let _ = cmds.send(if loading {
                    Cmd::Stop(tab)
                } else {
                    Cmd::Reload(tab)
                });
            }
            ui.add_space(5.0);
            // Reserve toolbar controls so the address never pushes them offscreen.
            let address_width = (ui.available_width() - 212.0).max(120.0);
            let field_bg = if ui.visuals().dark_mode {
                Color32::from_rgb(57, 58, 62)
            } else {
                Color32::from_rgb(253, 253, 254)
            };
            let focused = self.address_focused || self.focus_address;
            Frame::NONE
                .fill(field_bg)
                .stroke(Stroke::new(
                    if focused { 1.5_f32 } else { 1.0_f32 },
                    if focused {
                        ui.visuals().selection.bg_fill
                    } else {
                        separator(ui)
                    },
                ))
                .corner_radius(8)
                .inner_margin(Margin::symmetric(8, 5))
                .show(ui, |ui| {
                    ui.set_width(address_width - 16.0);
                    ui.horizontal_centered(|ui| {
                        let (badge_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                        if loading
                            || self
                                .telemetry
                                .as_ref()
                                .is_some_and(|metrics| metrics.resources_loading)
                        {
                            ui.put(badge_rect, egui::Spinner::new().size(14.0));
                        } else {
                            let icon = current.map_or(Icon::Globe, |page| {
                                address_icon(
                                    &page.url,
                                    browser.page_shared().is_some_and(|page| page.blocked),
                                )
                            });
                            draw_icon(
                                ui.painter(),
                                badge_rect.shrink(3.0),
                                icon,
                                ui.visuals().weak_text_color(),
                                false,
                            );
                        }
                        let badge = ui
                            .interact(badge_rect, Id::new("address-site-icon"), Sense::click())
                            .on_hover_text("Page information and activity");
                        if badge.clicked() {
                            self.page_details_open = !self.page_details_open;
                        }
                        self.page_details_popup(&badge, browser, cmds);
                        ui.add_space(4.0);
                        let mut output = TextEdit::singleline(&mut self.address)
                            .hint_text("Search or enter a website address")
                            .desired_width(ui.available_width().max(50.0))
                            .frame(Frame::NONE)
                            .margin(Margin::ZERO)
                            .id(Id::new("address"))
                            .show(ui);
                        if self.focus_address {
                            output.response.request_focus();
                            output.state.cursor.set_char_range(Some(
                                egui::text::CCursorRange::select_all(&output.galley),
                            ));
                            output.state.store(ui.ctx(), output.response.id);
                            self.focus_address = false;
                        }
                        self.address_focused = output.response.has_focus();
                        if ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && (output.response.has_focus() || output.response.lost_focus())
                        {
                            match browser.resolve_address_input(&self.address) {
                                Ok(url) => {
                                    let _ = cmds.send(Cmd::Go(tab, url));
                                }
                                Err(error) => self.status = error.to_string(),
                            }
                            output.response.surrender_focus();
                            self.address_focused = false;
                        }
                        if output.response.has_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Escape))
                        {
                            output.response.surrender_focus();
                            self.address_focused = false;
                            self.shown_url.clear();
                        }
                    });
                });
            ui.add_space(4.0);
            let javascript = browser.javascript_enabled_in_tab(tab);
            let toggle = ui
                .add_sized(
                    [40.0, 28.0],
                    egui::Button::new(RichText::new("JS").strong()).selected(javascript),
                )
                .on_hover_text(if javascript {
                    "JavaScript on for this tab — click to turn off and reload"
                } else {
                    "JavaScript off for this tab — click to turn on and reload"
                });
            toggle.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::Button,
                    true,
                    javascript,
                    "JavaScript for this tab",
                )
            });
            if toggle.clicked() {
                let _ = cmds.send(if javascript {
                    Cmd::ReloadWithoutJavascript(tab)
                } else {
                    Cmd::ReloadWithJavascript(tab)
                });
            }
            let api = browser.agent_api_state();
            let api_toggle = ui
                .add_enabled(
                    api.available,
                    egui::Button::new(RichText::new("API").strong())
                        .selected(api.enabled)
                        .min_size(Vec2::new(44.0, 28.0)),
                )
                .on_hover_text(if api.enabled {
                    "Agent API on · key required. Click to turn it off. Right-click for MCP options."
                } else {
                    "Agent API off. Click to enable key-protected access. Right-click for MCP options."
                });
            if api_toggle.clicked() {
                let _ = cmds.send(Cmd::Api(cyberdog_core::AgentApiAction::Enable(
                    !api.enabled,
                )));
            }
            api_toggle.context_menu(|ui| {
                let mut mcp = api.mcp_enabled;
                if ui.checkbox(&mut mcp, "Enable MCP tools with API").changed() {
                    let _ = cmds.send(Cmd::Api(cyberdog_core::AgentApiAction::Mcp(mcp)));
                }
                ui.label(RichText::new("MCP uses the same access key and stops when API is off.").small());
                if ui.button("API settings…").clicked() {
                    self.settings_tab = 3;
                    self.show_settings = true;
                    ui.close();
                }
                if ui.button("Agent activity…").clicked() {
                    self.settings_tab = 4;
                    self.show_settings = true;
                    ui.close();
                }
            });
            let saved = current.is_some_and(|page| browser.is_bookmarked(&page.url));
            if icon_button(
                ui,
                Icon::Star,
                if saved {
                    "Remove bookmark (⌘D)"
                } else {
                    "Bookmark this page (⌘D)"
                },
                current.is_some_and(|p| p.url != "cyberdog:home"),
                saved,
            )
            .clicked()
            {
                if let Some(page) = current {
                    if let Err(err) = browser.toggle_bookmark(&page.url, &page.title) {
                        self.status = err.to_string();
                    }
                }
            }
            if icon_button(ui, Icon::Bookmarks, "Show bookmarks (⌥⌘B)", true, false).clicked() {
                self.show_bookmarks = true;
            }
            if icon_button(ui, Icon::Settings, "Settings (⌘,)", true, false).clicked() {
                self.show_settings = true;
            }
        });
    }
    fn tab_strip(&mut self, ui: &mut egui::Ui, browser: &Browser, cmds: &Sender<Cmd>) {
        let tabs = browser.tabs();
        let strip_width = (ui.available_width() - 40.0).max(100.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ScrollArea::horizontal()
                .id_salt("tab-scroll")
                .max_width(strip_width)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        let width = (strip_width / tabs.entries.len().max(1) as f32 - 3.0)
                            .clamp(130.0, 225.0);
                        for entry in &tabs.entries {
                            let active = entry.id == tabs.active_id;
                            let (rect, response) =
                                ui.allocate_exact_size(Vec2::new(width, 29.0), Sense::click());
                            if active && self.reveal_tab {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                            let fill = if active {
                                if ui.visuals().dark_mode {
                                    Color32::from_rgb(66, 67, 71)
                                } else {
                                    Color32::WHITE
                                }
                            } else if response.hovered() {
                                ui.visuals().widgets.hovered.weak_bg_fill
                            } else {
                                Color32::TRANSPARENT
                            };
                            ui.painter().rect_filled(rect, 6, fill);
                            if active {
                                ui.painter().rect_stroke(
                                    rect.shrink(0.5),
                                    6,
                                    Stroke::new(0.5_f32, separator(ui)),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            let close_rect = Rect::from_center_size(
                                Pos2::new(rect.right() - 14.0, rect.center().y),
                                Vec2::splat(20.0),
                            );
                            let close = ui
                                .interact(
                                    close_rect,
                                    Id::new(("close-tab", entry.id)),
                                    Sense::click(),
                                )
                                .on_hover_text("Close tab (⌘W)");
                            if close.hovered() {
                                ui.painter().rect_filled(
                                    close_rect,
                                    4,
                                    ui.visuals().widgets.hovered.weak_bg_fill,
                                );
                            }
                            draw_icon(
                                ui.painter(),
                                close_rect.shrink(5.0),
                                Icon::Close,
                                ui.visuals().weak_text_color(),
                                false,
                            );
                            let title = if entry.url == "cyberdog:home" {
                                "Start Page"
                            } else if entry.title.is_empty() {
                                entry.url.as_str()
                            } else {
                                entry.title.as_str()
                            };
                            let title_rect = Rect::from_min_max(
                                rect.min + Vec2::new(11.0, 0.0),
                                Pos2::new(close_rect.left() - 4.0, rect.bottom()),
                            );
                            let painter = ui.painter().with_clip_rect(title_rect);
                            if entry.loading {
                                painter.circle_stroke(
                                    Pos2::new(title_rect.left() + 5.0, title_rect.center().y),
                                    4.0,
                                    Stroke::new(1.4_f32, ui.visuals().selection.bg_fill),
                                );
                            }
                            painter.text(
                                Pos2::new(
                                    title_rect.left() + if entry.loading { 16.0 } else { 0.0 },
                                    rect.center().y,
                                ),
                                egui::Align2::LEFT_CENTER,
                                title,
                                FontId::proportional(12.0),
                                ui.visuals().text_color(),
                            );
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, title)
                            });
                            if close.clicked() || response.clicked_by(egui::PointerButton::Middle) {
                                let _ = cmds.send(Cmd::CloseTab(entry.id));
                            } else if response.clicked() {
                                let _ = cmds.send(Cmd::SelectTab(entry.id));
                            }
                            response.on_hover_text(format!("{}\n{}", entry.title, entry.url));
                        }
                        let blank_width =
                            (strip_width - (width + 3.0) * tabs.entries.len() as f32).max(0.0);
                        if blank_width > 0.0 {
                            let (_, response) =
                                ui.allocate_exact_size(Vec2::new(blank_width, 29.0), Sense::drag());
                            if response.drag_started() {
                                self.drag_requested = true;
                            }
                        }
                    });
                });
            if icon_button(ui, Icon::Plus, "New tab (⌘T)", true, false).clicked() {
                let _ = cmds.send(Cmd::NewTab);
            }
            let available = ui.available_size();
            if available.x > 0.0 {
                let (_, response) =
                    ui.allocate_exact_size(Vec2::new(available.x, 29.0), Sense::drag());
                if response.drag_started() {
                    self.drag_requested = true;
                }
            }
        });
        self.reveal_tab = false;
        let rect = ui.max_rect();
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() + 3.0,
            Stroke::new(1.0_f32, separator(ui)),
        );
    }
    fn status_line(&mut self, ui: &mut egui::Ui, browser: &Browser, cmds: &Sender<Cmd>) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let live = self.telemetry.as_ref().is_some_and(|metrics| metrics.javascript_enabled);
            if self.javascript_offer.is_some_and(|(tab, generation)| tab != browser.active_tab_id() || browser.page_generation_in_tab(tab).is_none_or(|current| current != generation)) || live {
                self.javascript_offer = None;
            }
            if self.agent_typing {
                ui.add(egui::Label::new(RichText::new("Agent typing · click or type to take over").small()).truncate());
            } else if self.javascript_offer.is_some() {
                ui.label(RichText::new(if browser.page_shared().is_some_and(|page| page.javascript_required) { "This page needs JavaScript." } else { "This control may need JavaScript." }).small());
                if ui.small_button("Reload with JavaScript").clicked() {
                    let _ = cmds.send(Cmd::ReloadWithJavascript(browser.active_tab_id()));
                    self.javascript_offer = None;
                }
                if ui.small_button("Dismiss").clicked() { self.javascript_offer = None; }
            } else if let Some(err) = browser.last_error().or_else(|| {
                if self.status.is_empty() {
                    None
                } else {
                    Some(self.status.clone())
                }
            }) {
                ui.add(
                    egui::Label::new(
                        RichText::new(err)
                            .small()
                            .color(ui.visuals().error_fg_color),
                    )
                    .truncate(),
                );
            } else {
                if browser.loading() {
                    ui.label(RichText::new("Loading…").small());
                } else if let Some(page) = browser.page_shared() {
                    if page.blocked {
                        ui.label(
                            RichText::new("Site blocked")
                                .small()
                                .color(ui.visuals().error_fg_color),
                        );
                    } else if page.url == "cyberdog:home" {
                        ui.label(
                            RichText::new("CyberDog")
                                .small()
                                .color(ui.visuals().weak_text_color()),
                        );
                    } else {
                        ui.label(
                            RichText::new(if live {
                                "JavaScript on"
                            } else if page.rewritten {
                                "Page cleaned"
                            } else {
                                "Ready"
                            })
                            .small()
                            .color(ui.visuals().weak_text_color()),
                        );
                        if !live && !page.scripts_run.is_empty() {
                            ui.label(
                                RichText::new(format!("{} fix scripts", page.scripts_run.len()))
                                    .small()
                                    .color(ui.visuals().weak_text_color()),
                            );
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(metrics) = &self.telemetry {
                        // Right-to-left layout puts this after transfer and RAM.
                        if !metrics.main_loading && !metrics.resources_loading {
                            if let Some(milliseconds) = metrics.load_duration_ms {
                                ui.add(egui::Label::new(RichText::new(format!("Loaded in {:.2} s", milliseconds as f64 / 1000.0)).small().weak()).truncate())
                                    .on_hover_text("Time from navigation through the document's load completion, including the script-free fetch and initial resources. Later background work is excluded.");
                            }
                        }
                        let memory = metrics.memory_bytes.map(format_bytes).unwrap_or_else(|| "…".into());
                        ui.add(egui::Label::new(RichText::new(format!("RAM ≈ {memory}")).small().weak()).truncate())
                            .on_hover_text("Reported content allocations for this tab. Shared renderer and GPU allocations are excluded; this is not process RSS.");
                        let mut transfer = format!("{} loaded", format_bytes(metrics.received_bytes));
                        if metrics.main_loading || metrics.resources_loading {
                            transfer = format!("{} / {} @ {}/s",
                                format_bytes(metrics.received_bytes),
                                metrics.total_bytes.map(format_bytes).unwrap_or_else(|| "?".into()),
                                format_bytes(metrics.bytes_per_second.max(0.0) as u64));
                        }
                        if live { transfer = if metrics.resources_loading { "Loading resources".into() } else { "Page loaded".into() }; }
                        if metrics.pending_images > 0 {
                            transfer.push_str(&format!(" · {} images loading", metrics.pending_images));
                        }
                        ui.add(egui::Label::new(RichText::new(transfer).small().weak()).truncate())
                            .on_hover_text(super::telemetry::DATA_SCOPE_NOTE);
                        if !metrics.blocked_domains.is_empty() {
                            ui.add(egui::Label::new(RichText::new(format!("{} domains blocked", metrics.blocked_domains.len())).small().weak()).truncate());
                        }
                    } else {
                        ui.label(RichText::new("Page JavaScript off").small().weak());
                    }
                });
            }
        });
    }

    fn page_details_popup(
        &mut self,
        badge: &egui::Response,
        browser: &Browser,
        cmds: &Sender<Cmd>,
    ) {
        if self.page_details_open {
            if let Some(page) = browser.page_shared() {
                let mut hash = std::collections::hash_map::DefaultHasher::new();
                let live_url = self
                    .telemetry
                    .as_ref()
                    .and_then(|metrics| metrics.live_url.clone());
                let live_title = self
                    .telemetry
                    .as_ref()
                    .and_then(|metrics| metrics.live_title.clone());
                live_url.hash(&mut hash);
                live_title.hash(&mut hash);
                page.url.hash(&mut hash);
                browser
                    .page_generation_in_tab(browser.active_tab_id())
                    .hash(&mut hash);
                let fingerprint = hash.finish();
                if self
                    .page_details
                    .as_ref()
                    .is_none_or(|details| details.fingerprint != fingerprint)
                {
                    self.page_details = Some(PageDetails {
                        fingerprint,
                        url: live_url.unwrap_or_else(|| page.url.clone()),
                        title: live_title.unwrap_or_else(|| page.title.clone()),
                        privacy: page.privacy_metrics(),
                    });
                }
            }
        }
        let mut open = self.page_details_open;
        egui::Popup::from_response(badge)
            .open_bool(&mut open)
            .width(330.0)
            .show(|ui| {
                ScrollArea::vertical().id_salt("page-information-scroll")
                    .max_height((ui.ctx().content_rect().height() - 110.0).max(180.0))
                    .show(ui, |ui| {
                ui.heading("Page information");
                if let Some(page) = &self.page_details {
                    ui.label(RichText::new(&page.title).strong());
                    ui.add(egui::Label::new(RichText::new(&page.url).small().weak()).truncate());
                    ui.label(if address_icon(&page.url, false) == Icon::Lock { "Main page address uses HTTPS" } else { "Main page address does not use HTTPS" });
                    ui.separator();
                    let live = self.telemetry.as_ref().is_some_and(|metrics| metrics.javascript_enabled);
                    if let Some(metrics) = &self.telemetry {
                        let prevented_domains = metrics.prevented_domains(&page.privacy);
                        egui::Grid::new("page-activity").num_columns(2).spacing([14.0, 5.0]).show(ui, |ui| {
                            ui.label("Content RAM"); ui.label(metrics.memory_bytes.map(format_bytes).unwrap_or_else(|| "Collecting…".into())); ui.end_row();
                            ui.label("Data received"); ui.label(if live { "Unavailable in JS mode".into() } else { format_bytes(metrics.received_bytes) }); ui.end_row();
                            if !live {
                                ui.label("Known total"); ui.label(metrics.total_bytes.map(format_bytes).unwrap_or_else(|| "Unknown".into())); ui.end_row();
                                ui.label("Download speed"); ui.label(format!("{}/s", format_bytes(metrics.bytes_per_second.max(0.0) as u64))); ui.end_row();
                            }
                            ui.label("Resource requests"); ui.label(metrics.resource_requests.to_string()); ui.end_row();
                            ui.label("Images still loading"); ui.label(metrics.pending_images.to_string()); ui.end_row();
                            ui.label("Resources prevented"); ui.label(metrics.prevented_resources(&page.privacy).to_string()); ui.end_row();
                            ui.label("Network requests blocked"); ui.label(metrics.blocked_requests.to_string()); ui.end_row();
                            if !live {
                                ui.label("Removed before loading"); ui.label(page.privacy.removed_resource_urls.len().to_string()); ui.end_row();
                            }
                            ui.label("Domains with prevented loads"); ui.label(prevented_domains.len().to_string()); ui.end_row();
                        });
                        ui.label(RichText::new("RAM is a measured subtotal; shared engine and GPU memory are excluded.").small().weak()).on_hover_text(super::tab_memory::SCOPE_NOTE);
                        ui.label(RichText::new(if live { "Transfer bytes are unavailable with native JavaScript networking." } else { "Includes HTML, images, CSS and fonts. Total grows as resources are discovered." }).small().weak()).on_hover_text(super::telemetry::DATA_SCOPE_NOTE);
                        ui.label(RichText::new("Includes resource URLs removed before loading. Ads that depend on disabled scripts may never generate a request.").small().weak()).on_hover_text(super::telemetry::BLOCK_SCOPE_NOTE);
                        if !prevented_domains.is_empty() {
                            egui::CollapsingHeader::new(format!("Domains ({})", prevented_domains.len()))
                                .id_salt("prevented-page-domains").show(ui, |ui| {
                                    for domain in &prevented_domains { ui.label(RichText::new(domain).monospace().small()); }
                                });
                        }
                    }
                    ui.separator();
                    ui.label(RichText::new("JavaScript").strong());
                    if live {
                        ui.label("Website JavaScript is enabled for this tab.");
                    } else if page.privacy.source_available {
                        ui.label(format!("{} external script URLs omitted", page.privacy.external_scripts_skipped));
                        ui.label(format!("{} inline scripts removed · {} source", page.privacy.inline_scripts_removed, format_bytes(page.privacy.inline_script_bytes_removed)));
                        ui.label(RichText::new("External script sizes are unknown because they were not fetched. Inline source bytes are not a measured network saving.").small().weak());
                    } else {
                        ui.label("Original HTML script metrics unavailable");
                    }
                    if !live { ui.label("Website JavaScript is off."); }
                    let can_reload = url::Url::parse(&page.url).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && !browser.is_url_blocked(&url));
                    if ui.add_enabled(can_reload, egui::Button::new(if live { "Reload without JavaScript" } else { "Reload with JavaScript" })).clicked() {
                        let _ = cmds.send(if live { Cmd::ReloadWithoutJavascript(browser.active_tab_id()) } else { Cmd::ReloadWithJavascript(browser.active_tab_id()) });
                        ui.close();
                    }
                    ui.label(RichText::new("Reload starts the page over. This setting lasts until you turn it off or close this tab. New tabs start with JavaScript off.").small().weak());
                } else {
                    ui.label("No page information available");
                }
                });
            });
        self.page_details_open = open;
    }
    pub(crate) fn settings_contents(
        &mut self,
        ui: &mut egui::Ui,
        browser: &Browser,
        cmds: &Sender<Cmd>,
    ) {
        ui.style_mut().spacing.scroll = egui::style::ScrollStyle::solid();
        let settings = browser.settings();
        if !self.settings_initialized {
            self.history_entries_draft = settings.options.history_entries_per_tab;
            self.history_budget_draft = settings.options.history_budget_mib;
            self.settings_initialized = true;
        }
        ui.heading("Settings");
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for (index, title) in ["Browsing", "Data & memory", "Page fixes", "Agent API", "Agent activity"]
                .into_iter()
                .enumerate()
            {
                ui.selectable_value(&mut self.settings_tab, index, title);
            }
        });
        ui.separator();
        if self.settings_tab == 4 {
            self.activity_settings(ui, cmds);
            return;
        }
        if let Some(result) = &self.settings_message {
            match result {
                Ok(message) => {
                    ui.label(RichText::new(message).color(ui.visuals().text_color()));
                }
                Err(message) => {
                    ui.label(RichText::new(message).color(ui.visuals().error_fg_color));
                }
            }
            ui.add_space(6.0);
        }
        ScrollArea::vertical().id_salt(("settings-pane", self.settings_tab))
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .auto_shrink([false, false]).show(ui, |ui| match self.settings_tab {
                0 => {
                    ui.label("Pages start with JavaScript off unless a saved site rule enables it. The JS button controls the tab session.");
                    let mut options = browser.settings().options;
                    let previous = options.search_engine;
                    egui::ComboBox::from_label("Default search engine").selected_text(options.search_engine.label()).show_ui(ui, |ui| {
                        for engine in [cyberdog_core::SearchEngine::DuckduckgoHtml, cyberdog_core::SearchEngine::Google] {
                            ui.selectable_value(&mut options.search_engine, engine, engine.label());
                        }
                    });
                    if previous != options.search_engine { let _ = cmds.send(Cmd::SaveOptions(options)); }
                    self.javascript_site_settings(ui, browser, cmds);
                    ui.add_space(12.0);
                let state = browser.block_state();
                let mut enabled = state.enabled;
                if ui
                    .checkbox(&mut enabled, "Block trackers and ads")
                    .changed()
                {
                    match browser.set_blocklist_enabled(enabled) {
                    Ok(()) => { let _ = cmds.send(Cmd::Reload(browser.active_tab_id())); },
                    Err(err) => self.settings_message = Some(Err(err.to_string())),
                }
                }
                ui.label(format!("{} embedded domains", state.embedded));
                ui.label(RichText::new("Applies to page navigation, fix-script requests, images, style sheets, and fonts.").small().color(ui.visuals().weak_text_color()));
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
                            Err(err) => self.settings_message = Some(Err(err.to_string())),
                        }
                    }
                });
                for host in &state.allow {
                    ui.horizontal(|ui| {
                        ui.label(host);
                        if ui.button("Remove").clicked() {
                            if let Err(err) = browser.unallow_host(host) { self.settings_message = Some(Err(err.to_string())); }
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
                            Err(err) => self.settings_message = Some(Err(err.to_string())),
                        }
                    }
                });
                let state = browser.block_state();
                for host in &state.deny {
                    ui.horizontal(|ui| {
                        ui.label(host);
                        if ui.button("Remove").clicked() {
                            if let Err(err) = browser.undeny_host(host) { self.settings_message = Some(Err(err.to_string())); }
                        }
                    });
                }

                },
                1 => self.data_settings(ui, browser, cmds),
                2 => self.script_settings(ui, browser, cmds),
                _ => self.api_settings(ui, browser, cmds),
            });
    }

    fn javascript_site_settings(
        &mut self,
        ui: &mut egui::Ui,
        browser: &Browser,
        cmds: &Sender<Cmd>,
    ) {
        ui.add_space(8.0);
        ui.label(RichText::new("Always enable JavaScript").strong());
        ui.label(RichText::new("JavaScript turns on for matching domains and off when you leave them. A manual JS toggle applies to the tab session. Disable a matching rule before switching its page off.").small().weak());
        for mut rule in browser.javascript_sites() {
            ui.horizontal(|ui| {
                let mut changed = ui.checkbox(&mut rule.enabled, &rule.host).changed();
                changed |= ui
                    .checkbox(&mut rule.include_subdomains, "Subdomains")
                    .changed();
                if changed {
                    let _ = cmds.send(Cmd::SaveJavascriptSite(rule.clone()));
                }
                if ui.small_button("Remove").clicked() {
                    let _ = cmds.send(Cmd::DeleteJavascriptSite(rule.host.clone()));
                }
            });
        }
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.javascript_site_draft)
                    .hint_text("example.com")
                    .desired_width(220.0),
            );
            if ui.button("Add site").clicked() {
                let _ = cmds.send(Cmd::SaveJavascriptSite(cyberdog_core::JavascriptSiteRule {
                    host: self.javascript_site_draft.clone(),
                    enabled: true,
                    include_subdomains: true,
                }));
            }
        });
        ui.label(RichText::new("Rules are saved for future launches. Subdomains use the most specific matching rule; unchecked rules opt out of automatic enabling. Changes apply on navigation or reload.").small().weak());
        ui.separator();
    }

    fn api_settings(&mut self, ui: &mut egui::Ui, browser: &Browser, cmds: &Sender<Cmd>) {
        let state = browser.agent_api_state();
        ui.label(RichText::new("Agent API").strong());
        ui.label("Let an agent read pages and control this browser using an access key.");
        if ui.button("View agent activity").clicked() {self.settings_tab = 4;}
        ui.add_space(8.0);
        if !state.available {
            ui.label("API controls are unavailable in this host.");
            return;
        }
        let mut enabled = state.enabled;
        if ui.checkbox(&mut enabled, "Enable API now").changed() {
            let _ = cmds.send(Cmd::Api(cyberdog_core::AgentApiAction::Enable(enabled)));
        }
        let mut startup = state.startup_enabled;
        if ui
            .checkbox(&mut startup, "Enable API when CyberDog starts")
            .changed()
        {
            let _ = cmds.send(Cmd::Api(cyberdog_core::AgentApiAction::Startup(startup)));
        }
        ui.label(format!("Address: http://127.0.0.1:{}", state.port));
        ui.label(RichText::new("Only connections from this computer are accepted. Page data and browser controls require the access key; /health is public.").small().weak());
        ui.separator();
        ui.label(RichText::new("MCP · agent tools").strong());
        let mut mcp = state.mcp_enabled;
        if ui.checkbox(&mut mcp, "Enable MCP tools with API").changed() {
            let _ = cmds.send(Cmd::Api(cyberdog_core::AgentApiAction::Mcp(mcp)));
        }
        ui.label("Let compatible agents discover browser commands automatically. No Python or separate adapter needed.");
        if mcp {
            ui.label(format!("MCP address: http://127.0.0.1:{}/mcp", state.port));
            if !state.enabled { ui.label(RichText::new("Turn on API above to accept MCP connections.").small().weak()); }
            if ui.button("Copy MCP setup").on_hover_text("Copy a stdio MCP configuration. Replace the key placeholder in your agent settings.").clicked() {
                let command = std::env::current_exe().map(|p|p.to_string_lossy().into_owned()).unwrap_or_else(|_|"cyberdog".into());
                let config = serde_json::json!({"mcpServers":{"cyberdog":{
                    "command":command,"args":["--mcp","--port",state.port.to_string()],
                    "env":{"CYBERDOG_TOKEN":"PASTE_YOUR_CYBERDOG_API_KEY_HERE"}
                }}});
                ui.ctx().copy_text(serde_json::to_string_pretty(&config).unwrap());
                self.settings_message = Some(Ok("MCP setup copied. Add it to your agent settings and replace the key placeholder.".into()));
            }
        }
        ui.label(RichText::new("This choice is saved. MCP uses the access key below; turning API off also stops MCP access.").small().weak());
        ui.separator();
        ui.label(RichText::new("Access key").strong());
        ui.label("Share the key with your agent. It can send Authorization: Bearer <key> or X-Cyberdog-Token: <key>.");
        if state.key_from_environment {
            ui.label("This session uses CYBERDOG_TOKEN. Change it outside the app and restart to replace the key.");
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Show key").clicked() {
                let _ = cmds.send(Cmd::Api(cyberdog_core::AgentApiAction::RevealKey));
            }
            if ui
                .add_enabled(
                    !state.key_from_environment,
                    egui::Button::new("Generate new key"),
                )
                .clicked()
            {
                self.api_key = None;
                let _ = cmds.send(Cmd::Api(cyberdog_core::AgentApiAction::GenerateKey));
            }
            if let Some(key) = &self.api_key {
                if ui.button("Copy key").clicked() {
                    ui.ctx().copy_text(key.clone());
                }
            }
            if self.api_key.is_some() && ui.button("Hide key").clicked() {
                self.api_key = None;
            }
        });
        if let Some(key) = &self.api_key {
            let mut display = key.clone();
            ui.add(
                TextEdit::singleline(&mut display)
                    .interactive(false)
                    .font(TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            );
        }
        ui.label(RichText::new("Generating a new key replaces the saved key and disconnects existing agents. The key is stored in your local profile; it is never included in public API state or browser events.").small().weak());
    }

    fn activity_settings(&mut self, ui: &mut egui::Ui, cmds: &Sender<Cmd>) {
        ui.label(RichText::new("Agent activity across all sessions").strong());
        ui.label("See API and MCP work here, including browsers running headless. Times use your local timezone.");
        let now = ui.input(|input|input.time);
        let mut refresh = false;
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.activity_live,"Live updates");
            refresh = ui.add_enabled(!self.activity_pending,egui::Button::new("Refresh")).clicked();
            if ui.add_enabled(!self.activity.directory.is_empty(),egui::Button::new("Copy log folder")).clicked() {
                ui.ctx().copy_text(self.activity.directory.clone());
            }
            if self.activity_pending {ui.spinner();}
        });
        if !self.activity_pending && (refresh || (self.activity_live && now-self.activity_updated >= 1.0)) {
            self.activity_pending = cmds.send(Cmd::ReadAgentActivity).is_ok();
            self.activity_updated = now;
        }
        if self.activity_live {ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));}
        ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("activity-mode").selected_text(if self.activity_mode.is_empty(){"All modes"}else{&self.activity_mode}).show_ui(ui,|ui| {
                for (value,label) in [("","All modes"),("headless","Headless"),("visible","Visible"),("api-only","API only")] {
                    ui.selectable_value(&mut self.activity_mode,value.to_owned(),label);
                }
            });
            let mut sessions = std::collections::BTreeMap::new();
            for entry in &self.activity.entries {sessions.insert(entry.session_id.clone(),format!("{} · PID {}",entry.mode,entry.process_id));}
            let selected = sessions.get(&self.activity_session).map(String::as_str).unwrap_or(if self.activity_session.is_empty(){"All sessions"}else{"Older selected session"});
            egui::ComboBox::from_id_salt("activity-session").selected_text(selected).show_ui(ui,|ui| {
                ui.selectable_value(&mut self.activity_session,String::new(),"All sessions");
                for (id,label) in &sessions {ui.selectable_value(&mut self.activity_session,id.clone(),label).on_hover_text(id);}
            });
            ui.checkbox(&mut self.activity_errors,"Errors only");
        });
        ui.add(TextEdit::singleline(&mut self.activity_filter).hint_text("Filter actions or sites").desired_width(f32::INFINITY));
        if let Some(error) = &self.activity.error {ui.colored_label(ui.visuals().error_fg_color,error);}
        if self.activity.unreadable_files > 0 {ui.label(RichText::new(format!("{} log files could not be read.",self.activity.unreadable_files)).small());}
        let query = self.activity_filter.to_lowercase();
        let rows: Vec<_> = self.activity.entries.iter().filter(|e| {
            (self.activity_mode.is_empty()||e.mode==self.activity_mode) && (self.activity_session.is_empty()||e.session_id==self.activity_session)
                && (!self.activity_errors||matches!(e.outcome.as_deref(),Some("error"|"denied"|"interrupted")))
                && (query.is_empty()||format!("{} {} {} {}",e.operation,e.site.as_deref().unwrap_or(""),e.transport,e.target.as_deref().unwrap_or("")).to_lowercase().contains(&query))
        }).collect();
        ui.label(RichText::new(format!("{} entries · newest first{}",rows.len(),if self.activity.truncated {" · showing recent history"} else {""})).small().weak());
        ui.label(RichText::new("Keys, field values, script contents, filenames and URL paths/searches are omitted. A finished entry reports the request outcome.").small().weak());
        ui.separator();
        if rows.is_empty() {
            ui.label(if self.activity_pending {"Loading activity…"} else {"No matching activity yet. Calls from sessions using this log folder will appear here."});
            return;
        }
        let row_height = 76.0;
        ScrollArea::vertical().id_salt("agent-activity-rows").auto_shrink([false,false]).show_rows(ui,row_height,rows.len(),|ui,range| {
            for index in range {
                let entry = rows[index];
                let stamp = chrono::DateTime::from_timestamp_millis(entry.timestamp_ms as i64)
                    .map(|date|date.with_timezone(&chrono::Local).format("%m/%d %H:%M:%S").to_string()).unwrap_or_default();
                let outcome = entry.outcome.as_deref().unwrap_or("awaiting result");
                let color = match outcome {"error"|"denied"|"interrupted"=>ui.visuals().error_fg_color,"awaiting result"=>Color32::from_rgb(190,130,30),_=>ui.visuals().text_color()};
                ui.allocate_ui(Vec2::new(ui.available_width(), row_height), |ui| {
                ui.push_id((&entry.session_id,entry.request_id),|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&stamp).small().monospace());
                        ui.label(RichText::new(format!("{} · {}",entry.mode,entry.transport)).small().weak());
                        ui.label(RichText::new(outcome).small().color(color));
                        if let Some(duration) = entry.duration_ms {ui.label(RichText::new(format!("{duration} ms")).small().weak());}
                    });
                    let detail = format!("Session: {}\nProcess: {}\nRequest: {}\nTab: {}\nHTTP status: {}{}",entry.session_id,entry.process_id,entry.request_id,entry.tab_id.map_or("—".into(),|n|n.to_string()),entry.http_status.map_or("—".into(),|n|n.to_string()),if entry.phase=="finished" {""}else{"\nNo completion recorded yet. Interrupted sessions may leave an unfinished entry."});
                    ui.add(egui::Label::new(RichText::new(format!("{} {}",entry.method,entry.operation)).strong()).truncate()).on_hover_text(detail);
                    let site = entry.site.as_deref().unwrap_or("—");
                    let target = entry.target.as_ref().map_or(String::new(),|t|format!(" · {t}"));
                    ui.add(egui::Label::new(RichText::new(format!("{site}{target}")).small().weak()).truncate());
                    ui.separator();
                });
                });
            }
        });
    }

    fn data_settings(&mut self, ui: &mut egui::Ui, browser: &Browser, cmds: &Sender<Cmd>) {
        let settings = browser.settings();
        ui.label(RichText::new("Browsing data").strong());
        ui.label(
            "Choose what to clear. Bookmarks, page fixes and blocklist preferences stay saved.",
        );
        ui.add_space(8.0);
        if ui.button("Clear HTTP cache").clicked() {
            let _ = cmds.send(Cmd::ClearData(cyberdog_core::ClearData {
                cache: true,
                ..Default::default()
            }));
        }
        ui.label(RichText::new("Removes cached network responses. Currently displayed images may remain in memory.").small().weak());
        ui.add_space(8.0);
        if ui.button("Clear cookies and web storage").clicked() {
            let _ = cmds.send(Cmd::ClearData(cyberdog_core::ClearData {
                site_data: true,
                ..Default::default()
            }));
        }
        ui.label(RichText::new("Signs sites out and clears local/session storage. Open pages can create new data. IndexedDB is not covered by Servo's clearing API.").small().weak());
        ui.add_space(8.0);
        if ui.button("Clear back/forward history").clicked() {
            let _ = cmds.send(Cmd::ClearData(cyberdog_core::ClearData {
                history: true,
                ..Default::default()
            }));
        }
        ui.label(RichText::new("Keeps the currently displayed page in each tab. History is held in memory for this session.").small().weak());
        ui.separator();
        ui.label(RichText::new("Memory").strong());
        ui.label(format!(
            "{} retained pages · {} of document content",
            settings.history_entries,
            format_bytes(settings.retained_document_bytes as u64)
        ));
        if ui.button("Release background tabs").clicked() {
            let _ = cmds.send(Cmd::ClearData(cyberdog_core::ClearData {
                background_tabs: true,
                ..Default::default()
            }));
        }
        ui.label(RichText::new("Releases their renderers. Tabs stay listed and reload when selected; unsaved fields and live application state in those tabs are lost.").small().weak());
        ui.add_space(12.0);
        ui.label(RichText::new("History limits").strong());
        egui::Grid::new("history-limits")
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Pages per tab");
                ui.add(egui::DragValue::new(&mut self.history_entries_draft).range(2..=128));
                ui.end_row();
                ui.label("Saved document budget");
                ui.add(
                    egui::DragValue::new(&mut self.history_budget_draft)
                        .range(1..=512)
                        .suffix(" MiB"),
                );
                ui.end_row();
            });
        if ui.button("Save history limits").clicked() {
            let _ = cmds.send(Cmd::SaveOptions(cyberdog_core::BrowserOptions {
                history_entries_per_tab: self.history_entries_draft,
                history_budget_mib: self.history_budget_draft,
                search_engine: browser.settings().options.search_engine,
            }));
        }
        ui.label(RichText::new("Old history is evicted first. Current pages stay available even if they exceed the budget. This limits saved document payload, not total app RAM or GPU memory.").small().weak());
        if settings.current_documents_exceed_budget {
            ui.label(RichText::new("Current documents exceed this budget. Close tabs to release more retained content.").color(ui.visuals().warn_fg_color));
        }
    }

    fn load_script_editor(&mut self, browser: &Browser, name: &str) {
        if name.is_empty() {
            self.script_name = "example-com.fix".into();
            self.script_source = "// @domain example.com\n// @priority 90\nuse \"classes\";\n\nfunction adjust_document() {\n    remove_all(\".newsletter-popup\");\n}\n".into();
            self.script_original.clear();
            self.script_original_name.clear();
            self.confirm_script_delete = false;
            return;
        }
        match browser.script_source(name) {
            Ok(script) => {
                self.script_name = script.name;
                self.script_source = script.source;
                self.script_original = self.script_source.clone();
                self.script_original_name = self.script_name.clone();
                self.confirm_script_delete = false;
            }
            Err(error) => self.settings_message = Some(Err(error.to_string())),
        }
    }

    fn script_settings(&mut self, ui: &mut egui::Ui, browser: &Browser, cmds: &Sender<Cmd>) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Page fixes").strong());
            if ui.button("New fix").clicked() {
                if self.script_source != self.script_original
                    || self.script_name != self.script_original_name
                {
                    self.pending_script = Some(String::new());
                } else {
                    self.load_script_editor(browser, "");
                }
            }
        });
        ui.label("Use a domain-specific FixScript to make a page work without website JavaScript.");
        let scripts = browser.scripts();
        ui.label(
            RichText::new(format!(
                "{} bundled compatibility modules run alongside these editable fixes.",
                scripts.iter().filter(|script| !script.editable).count()
            ))
            .small()
            .weak(),
        );
        ui.add_space(8.0);
        egui::Grid::new("managed-scripts")
            .striped(true)
            .min_col_width(36.0)
            .show(ui, |ui| {
                for script in scripts.iter().filter(|script| script.editable) {
                    let mut enabled = script.enabled;
                    if ui
                        .checkbox(&mut enabled, "")
                        .on_hover_text("Enable this page fix")
                        .changed()
                    {
                        let _ = cmds.send(Cmd::EnableScript(script.name.clone(), enabled));
                    }
                    ui.allocate_ui_with_layout(
                        Vec2::new(360.0, 24.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&script.name).monospace())
                                    .truncate(),
                            )
                            .on_hover_text(script.domains.join(", "));
                        },
                    );
                    if ui.small_button("Edit").clicked() {
                        if self.script_source != self.script_original
                            || self.script_name != self.script_original_name
                        {
                            self.pending_script = Some(script.name.clone());
                        } else {
                            self.load_script_editor(browser, &script.name);
                        }
                    }
                    ui.end_row();
                    if let Some(error) = &script.error {
                        ui.label("");
                        ui.colored_label(ui.visuals().error_fg_color, error);
                        ui.end_row();
                    }
                }
            });
        if let Some(name) = self.pending_script.clone() {
            ui.separator();
            ui.label("Replace unsaved editor changes?");
            ui.horizontal(|ui| {
                if ui.button("Discard and continue").clicked() {
                    self.load_script_editor(browser, &name);
                    self.pending_script = None;
                }
                if ui.button("Keep editing").clicked() {
                    self.pending_script = None;
                }
            });
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Filename");
            if ui
                .add(
                    TextEdit::singleline(&mut self.script_name)
                        .hint_text("example-com.fix")
                        .desired_width(240.0),
                )
                .changed()
            {
                self.confirm_script_delete = false;
            }
            if ui.button("Save and load").clicked() {
                let _ = cmds.send(Cmd::SaveScript(
                    self.script_name.clone(),
                    self.script_source.clone(),
                ));
                self.settings_message = Some(Ok("Compiling and saving…".into()));
            }
        });
        ui.label(RichText::new("Local .fix filenames use letters, digits, hyphens or underscores. Add an @domain directive to limit where a fix runs.").small().weak());
        ScrollArea::vertical()
            .id_salt("fix-editor-scroll")
            .max_height(220.0)
            .show(ui, |ui| {
                ui.add(
                    TextEdit::multiline(&mut self.script_source)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(10),
                );
            });
        if self.script_source != self.script_original
            || self.script_name != self.script_original_name
        {
            ui.label(RichText::new("Unsaved editor changes").small());
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Apply fixes to current page").clicked() {
                let _ = cmds.send(Cmd::Reprocess(browser.active_tab_id()));
            }
            if ui.button("Reload scripts from disk").clicked() {
                let _ = cmds.send(Cmd::ReloadScripts);
            }
        });
        if scripts
            .iter()
            .any(|script| script.name == self.script_name && script.customized)
        {
            if ui
                .button("Remove custom script / restore bundled version")
                .clicked()
            {
                self.confirm_script_delete = true;
            }
            if self.confirm_script_delete {
                ui.label(format!(
                    "Remove the saved custom copy of {}?",
                    self.script_name
                ));
                ui.horizontal(|ui| {
                    if ui.button("Remove saved copy").clicked() {
                        let _ = cmds.send(Cmd::DeleteScript(self.script_name.clone()));
                        self.confirm_script_delete = false;
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_script_delete = false;
                    }
                });
            }
        }
        ui.label(RichText::new("Invalid scripts leave the last working copy intact. Saves and enable/disable changes take effect on the next navigation or reprocess.").small().weak());
        ui.add_space(12.0);
        ui.collapsing("Advanced: one-shot JavaScript", |ui| {
            ui.label("Runs once in a separate throwaway engine. Use the toolbar JS button for a live site session.");
            ui.add(TextEdit::multiline(&mut self.js_source).code_editor().desired_width(f32::INFINITY).desired_rows(6));
            ui.horizontal(|ui| {
                if ui.button("Run once").clicked() { let _ = cmds.send(Cmd::Js(browser.active_tab_id(), self.js_source.clone())); }
                if ui.button("Save draft").clicked() {
                    self.settings_message = Some(browser.set_js_draft(&self.js_source).map(|_| "Draft saved".into()).map_err(|error| error.to_string()));
                }
            });
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Icon {
    Back,
    Forward,
    Reload,
    Close,
    Plus,
    Star,
    Bookmarks,
    Settings,
    Globe,
    Lock,
}

fn address_icon(url: &str, blocked: bool) -> Icon {
    if !blocked && url::Url::parse(url).is_ok_and(|url| url.scheme() == "https") {
        Icon::Lock
    } else {
        Icon::Globe
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let (value, unit) = if bytes < 1024 * 1024 {
        (bytes as f64 / 1024.0, "KiB")
    } else if bytes < 1024 * 1024 * 1024 {
        (bytes as f64 / (1024.0 * 1024.0), "MiB")
    } else {
        (bytes as f64 / (1024.0 * 1024.0 * 1024.0), "GiB")
    };
    format!("{value:.1} {unit}")
}
fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    enabled: bool,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::splat(28.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let color = if selected {
        Color32::from_rgb(0, 112, 235)
    } else if !enabled {
        ui.visuals().weak_text_color().gamma_multiply(0.45)
    } else {
        ui.visuals().text_color().gamma_multiply(0.85)
    };
    if enabled && (response.hovered() || response.is_pointer_button_down_on()) {
        ui.painter()
            .rect_filled(rect, 6, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    draw_icon(ui.painter(), rect.shrink(6.0), icon, color, selected);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response.on_hover_text(label)
}
fn draw_icon(p: &egui::Painter, r: Rect, icon: Icon, color: Color32, filled: bool) {
    let c = r.center();
    let s = Stroke::new(1.55_f32, color);
    let pt = |x: f32, y: f32| Pos2::new(r.left() + x * r.width(), r.top() + y * r.height());
    match icon {
        Icon::Back => {
            p.line(vec![pt(0.65, 0.1), pt(0.25, 0.5), pt(0.65, 0.9)], s);
        }
        Icon::Forward => {
            p.line(vec![pt(0.35, 0.1), pt(0.75, 0.5), pt(0.35, 0.9)], s);
        }
        Icon::Close => {
            p.line_segment([pt(0.2, 0.2), pt(0.8, 0.8)], s);
            p.line_segment([pt(0.8, 0.2), pt(0.2, 0.8)], s);
        }
        Icon::Plus => {
            p.line_segment([pt(0.5, 0.12), pt(0.5, 0.88)], s);
            p.line_segment([pt(0.12, 0.5), pt(0.88, 0.5)], s);
        }
        Icon::Reload => {
            let points = (0..25)
                .map(|i| {
                    let t = 0.25 + i as f32 / 24.0 * 5.0;
                    c + Vec2::new(t.cos(), t.sin()) * r.width() * 0.39
                })
                .collect();
            p.line(points, s);
            p.line(vec![pt(0.95, 0.08), pt(0.92, 0.48), pt(0.54, 0.4)], s);
        }
        Icon::Star => {
            let points = (0..10)
                .map(|i| {
                    let a = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
                    let d = r.width() * if i % 2 == 0 { 0.49 } else { 0.22 };
                    c + Vec2::new(a.cos(), a.sin()) * d
                })
                .collect::<Vec<_>>();
            if filled {
                for index in 0..points.len() {
                    p.add(Shape::convex_polygon(
                        vec![c, points[index], points[(index + 1) % points.len()]],
                        color,
                        Stroke::NONE,
                    ));
                }
            } else {
                p.add(Shape::closed_line(points, s));
            }
        }
        Icon::Bookmarks => {
            p.line(
                vec![
                    pt(0.5, 0.2),
                    pt(0.2, 0.08),
                    pt(0.02, 0.13),
                    pt(0.02, 0.87),
                    pt(0.2, 0.82),
                    pt(0.5, 0.95),
                    pt(0.8, 0.82),
                    pt(0.98, 0.87),
                    pt(0.98, 0.13),
                    pt(0.8, 0.08),
                    pt(0.5, 0.2),
                    pt(0.5, 0.95),
                ],
                s,
            );
        }
        Icon::Settings => {
            for y in [0.2, 0.5, 0.8] {
                p.line_segment([pt(0.04, y), pt(0.96, y)], s);
            }
            for (x, y) in [(0.3, 0.2), (0.7, 0.5), (0.4, 0.8)] {
                p.circle_filled(pt(x, y), 2.5, color);
            }
        }
        Icon::Globe => {
            p.circle_stroke(c, r.width() * 0.46, Stroke::new(1.15_f32, color));
            p.line_segment([pt(0.04, 0.5), pt(0.96, 0.5)], Stroke::new(1.0_f32, color));
            // closed_line adds the closing edge itself. Repeating the first
            // point at TAU leaves a tiny floating-point edge whose miter can
            // spike well outside the icon, looking like a misplaced divider.
            let points = (0..24)
                .map(|i| {
                    let a = i as f32 / 24.0 * std::f32::consts::TAU;
                    c + Vec2::new(a.cos() * r.width() * 0.21, a.sin() * r.height() * 0.46)
                })
                .collect();
            p.add(Shape::closed_line(points, Stroke::new(1.0_f32, color)));
        }
        Icon::Lock => {
            p.rect_stroke(
                Rect::from_min_max(pt(0.18, 0.42), pt(0.82, 0.94)),
                2,
                Stroke::new(1.2_f32, color),
                egui::StrokeKind::Inside,
            );
            let shackle = (0..=16)
                .map(|i| {
                    let angle = std::f32::consts::PI * (1.0 + i as f32 / 16.0);
                    pt(0.5 + angle.cos() * 0.22, 0.42 + angle.sin() * 0.32)
                })
                .collect();
            p.add(Shape::line(shackle, Stroke::new(1.2_f32, color)));
            p.circle_filled(pt(0.5, 0.65), 0.85, color);
        }
    }
}
pub(crate) fn page_pixel_size(page: super::RectPoints, scale: f32) -> (u32, u32) {
    (
        (page.width * scale).round().max(1.0) as u32,
        (page.height * scale).round().max(1.0) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn browser() -> Arc<Browser> {
        static SERIAL: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "cyberdog-chrome-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        Browser::open(&path).unwrap()
    }

    fn frame(
        ctx: &egui::Context,
        chrome: &mut Chrome,
        browser: &Browser,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let (tx, _) = std::sync::mpsc::channel();
        ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                focused: true,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 480.0))),
                events,
                ..Default::default()
            },
            |ui| {
                chrome.show(ui, browser, &tx, None, None);
            },
        )
    }

    #[test]
    #[ignore = "renders UI review artifacts with software OpenGL"]
    fn render_settings_review_artifacts() {
        use glow::HasContext;
        use servo::RenderingContext;
        use std::io::Write;
        let browser = browser();
        let activity_dir = std::env::temp_dir().join(format!("cyberdog-activity-ui-{}",std::process::id()));
        let activity_log = cyberdog_core::AgentActivityLog::open(&activity_dir,"headless").unwrap();
        for (operation,outcome,duration) in [("cyberdog_navigate","ok",75),("cyberdog_observe","ok",31),("cyberdog_set","ok",33),("cyberdog_click","error",2),("cyberdog_observe","in progress",0)] {
            let mut entry = activity_log.entry("MCP","POST",operation,Some(1));
            entry.site=Some("https://example.com".into());
            if outcome!="in progress" {entry.phase="finished".into();entry.outcome=Some(outcome.into());entry.duration_ms=Some(duration);entry.http_status=Some(if outcome=="error" {409}else{200});}
            activity_log.record(&entry);
        }
        browser.set_agent_activity(Ok(activity_log));
        browser.set_agent_api_state(cyberdog_core::AgentApiState {
            available: true,
            enabled: true,
            mcp_enabled: true,
            port: 8731,
            startup_enabled: true,
            ..Default::default()
        });
        let (tx, _) = std::sync::mpsc::channel();
        let size = winit::dpi::PhysicalSize::new(650, 680);
        let context = super::super::interaction::PreviewContext::new(size).unwrap();
        context.make_current().unwrap();
        let gl = context.glow_gl_api();
        let mut painter = egui_glow::Painter::new(gl.clone(), "", None, false).unwrap();
        let output_dir = std::env::var("CYBERDOG_REVIEW_DIR")
            .unwrap_or_else(|_| "/tmp/cyberdog-ui-review".into());
        std::fs::create_dir_all(&output_dir).unwrap();
        for (theme_name, theme) in [("light", egui::Theme::Light), ("dark", egui::Theme::Dark)] {
            for tab in 0..5 {
                let ctx = egui::Context::default();
                install_fonts(&ctx);
                install_visuals(&ctx);
                ctx.set_theme(theme);
                let mut chrome = Chrome::new(String::new());
                chrome.settings_tab = tab;
                if tab==4 {chrome.activity_live=false;chrome.set_agent_activity(browser.agent_activity(500));}
                chrome.load_script_editor(&browser, "wordpress.fix");
                for frame in 0..3 {
                    let output = ctx.run_ui(
                        egui::RawInput {
                            time: Some(frame as f64 / 60.0),
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(650.0, 680.0),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            egui::CentralPanel::default()
                                .frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(24))
                                .show_inside(ui, |ui| {
                                    chrome.settings_contents(ui, &browser, &tx);
                                });
                        },
                    );
                    let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
                    context.prepare_for_rendering();
                    egui_glow::painter::clear(
                        &gl,
                        [650, 680],
                        egui::Rgba::from(ctx.global_style().visuals.panel_fill).to_array(),
                    );
                    painter.paint_and_update_textures(
                        [650, 680],
                        output.pixels_per_point,
                        &primitives,
                        &output.textures_delta,
                    );
                }
                let mut rgba = vec![0u8; 650 * 680 * 4];
                unsafe {
                    gl.read_pixels(
                        0,
                        0,
                        650,
                        680,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut rgba)),
                    );
                }
                let path = format!("{output_dir}/settings-{tab}-{theme_name}.ppm");
                let mut file = std::fs::File::create(&path).unwrap();
                write!(file, "P6\n650 680\n255\n").unwrap();
                for y in (0..680).rev() {
                    for x in 0..650 {
                        let offset = (y * 650 + x) * 4;
                        file.write_all(&rgba[offset..offset + 3]).unwrap();
                    }
                }
                println!("UI_REVIEW {path}");
            }
        }
        painter.destroy();
        drop(browser);
        std::fs::remove_dir_all(activity_dir).unwrap();
    }

    #[test]
    #[ignore = "repeatable CPU benchmark; run with --ignored --nocapture"]
    fn benchmark_chrome_large_document() {
        let browser = browser();
        let path =
            std::env::temp_dir().join(format!("cyberdog-chrome-bench-{}.html", std::process::id()));
        let row = "<p>A long article with text, links and enough content to expose unnecessary copying during scrolling.</p>";
        std::fs::write(
            &path,
            format!(
                "<!doctype html><title>Scroll benchmark</title><main>{}</main>",
                row.repeat(12000)
            ),
        )
        .unwrap();
        browser
            .navigate(url::Url::from_file_path(&path).unwrap().as_str())
            .unwrap();
        let _ = std::fs::remove_file(path);
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        for index in 0..12 {
            let _ = frame(&ctx, &mut chrome, &browser, index as f64 / 60.0, vec![]);
        }
        let mut milliseconds = Vec::new();
        for index in 12..252 {
            let start = std::time::Instant::now();
            let _ = frame(&ctx, &mut chrome, &browser, index as f64 / 60.0, vec![]);
            milliseconds.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        milliseconds.sort_by(f64::total_cmp);
        println!(
            "CHROME_BENCH {}",
            serde_json::json!({
                "frames": milliseconds.len(), "document_payload_bytes": browser.settings().retained_document_bytes,
                "median_ms": milliseconds[120], "p95_ms": milliseconds[228], "max_ms": milliseconds[239],
                "scope": "egui browser chrome CPU time; excludes Servo rendering and compositor"
            })
        );
    }

    #[test]
    fn toolbar_javascript_toggle_sends_both_mode_commands_and_fits() {
        let browser = browser();
        browser.set_renderer_available(true);
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut time = 0.0;
        for enabled in [false, true] {
            browser
                .set_javascript_in_tab(browser.active_tab_id(), enabled)
                .unwrap();
            for _ in 0..2 {
                let _ = frame(&ctx, &mut chrome, &browser, time, vec![]);
                time += 0.1;
            }
            let output = frame(&ctx, &mut chrome, &browser, time, vec![]);
            time += 0.1;
            let rect = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.job.text == "JS" => {
                        let rect = text.visual_bounding_rect();
                        assert!(shape.clip_rect.contains_rect(rect));
                        Some(rect)
                    }
                    _ => None,
                })
                .expect("visible JS toolbar button");
            let pos = rect.center();
            for pressed in [true, false] {
                let _ = ctx.run_ui(
                    egui::RawInput {
                        time: Some(time),
                        focused: true,
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 480.0))),
                        events: vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| {
                        chrome.show(ui, &browser, &tx, None, None);
                    },
                );
                time += 0.1;
            }
            let command = rx.try_recv().expect("toggle command");
            assert!(matches!(
                (enabled, command),
                (false, Cmd::ReloadWithJavascript(_)) | (true, Cmd::ReloadWithoutJavascript(_))
            ));
            assert!(!chrome.drag_requested);
        }
    }

    #[test]
    fn footer_text_is_centered_and_fully_inside_the_status_bar() {
        let browser = browser();
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        for i in 0..2 {
            let _ = frame(&ctx, &mut chrome, &browser, i as f64, Vec::new());
        }
        let output = frame(&ctx, &mut chrome, &browser, 2.0, Vec::new());
        let mut found = 0;
        for shape in output.shapes {
            if let Shape::Text(text) = shape.shape {
                if matches!(
                    text.galley.job.text.as_str(),
                    "CyberDog" | "Page JavaScript off"
                ) {
                    found += 1;
                    let bounds = text.visual_bounding_rect();
                    assert!((bounds.center().y - 468.0).abs() < 2.0, "{bounds:?}");
                    assert!(
                        bounds.top() > 456.0 && bounds.bottom() < 480.0,
                        "{bounds:?}"
                    );
                    assert!(
                        shape.clip_rect.contains_rect(bounds),
                        "{bounds:?} clipped by {:?}",
                        shape.clip_rect
                    );
                }
            }
        }
        assert_eq!(found, 2);
    }

    #[test]
    fn find_bar_keeps_focus_and_actions_inside_the_minimum_window() {
        let browser = browser();
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        let _ = frame(&ctx, &mut chrome, &browser, 0.0, vec![]);
        chrome.open_find();
        let _ = frame(&ctx, &mut chrome, &browser, 0.1, vec![]);
        let output = frame(
            &ctx,
            &mut chrome,
            &browser,
            0.2,
            vec![egui::Event::Text("apple vision pro".into())],
        );
        assert!(chrome.text_input_focused());
        assert_eq!(chrome.find_query, "apple vision pro");
        let input = ctx.read_response(Id::new("page-find")).unwrap().rect;
        assert!(input.bottom() < 145.0 && input.left() > 0.0 && input.right() < 720.0);
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.job.text=="Done" && shape.clip_rect.contains_rect(text.visual_bounding_rect()))));
        let _ = frame(
            &ctx,
            &mut chrome,
            &browser,
            0.3,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
        );
        assert!(!chrome.find_open && !chrome.find_focused);
    }

    #[test]
    fn globe_stroke_stays_inside_its_icon_at_display_scales() {
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
            let ctx = egui::Context::default();
            let rect = Rect::from_center_size(egui::pos2(132.5, 26.5), Vec2::splat(14.0));
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                draw_icon(ui.painter(), rect, Icon::Globe, Color32::WHITE, false);
            });
            let primitives = ctx.tessellate(output.shapes, scale);
            let mut vertices = 0;
            for primitive in primitives {
                if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                    for vertex in mesh.vertices {
                        vertices += 1;
                        assert!(
                            rect.expand(2.0).contains(vertex.pos),
                            "Globe stroke escapes its icon at scale {scale}: {:?} outside {rect:?}",
                            vertex.pos
                        );
                    }
                }
            }
            assert!(vertices > 0);
        }
    }

    #[test]
    fn address_text_and_site_icon_have_separate_hit_regions_and_double_click_selects_text() {
        let browser = browser();
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        for i in 0..2 {
            let _ = frame(&ctx, &mut chrome, &browser, i as f64 * 0.01, Vec::new());
        }
        chrome.address = "https://example.com/testing".into();
        let _ = frame(&ctx, &mut chrome, &browser, 0.05, Vec::new());
        let text = ctx.read_response(Id::new("address")).unwrap().rect;
        let badge = ctx
            .read_response(Id::new("address-site-icon"))
            .unwrap()
            .rect;
        assert!(
            text.left() >= badge.right() + 4.0,
            "text {text:?} overlaps badge {badge:?}"
        );
        let pos = Pos2::new(text.left() + 15.0, text.center().y);
        for (time, pressed) in [(0.10, true), (0.12, false), (0.20, true), (0.22, false)] {
            let _ = frame(
                &ctx,
                &mut chrome,
                &browser,
                time,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
            assert!(!chrome.drag_requested);
        }
        let state = TextEdit::load_state(&ctx, Id::new("address")).unwrap();
        let selection = state.cursor.char_range().unwrap();
        assert_ne!(selection.primary.index, selection.secondary.index);
    }

    #[test]
    fn dragging_a_toolbar_button_does_not_request_window_movement() {
        let browser = browser();
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        for i in 0..2 {
            let _ = frame(&ctx, &mut chrome, &browser, i as f64 * 0.01, Vec::new());
        }
        let start = Pos2::new(90.0, 26.0);
        let end = start + Vec2::new(30.0, 4.0);
        for (time, events) in [
            (
                0.10,
                vec![
                    egui::Event::PointerMoved(start),
                    egui::Event::PointerButton {
                        pos: start,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Default::default(),
                    },
                ],
            ),
            (0.20, vec![egui::Event::PointerMoved(end)]),
            (
                0.30,
                vec![egui::Event::PointerButton {
                    pos: end,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
            ),
        ] {
            let _ = frame(&ctx, &mut chrome, &browser, time, events);
            assert!(!chrome.drag_requested);
        }
    }

    #[test]
    fn only_an_unblocked_https_page_gets_a_connection_lock() {
        assert_eq!(address_icon("https://example.com/path", false), Icon::Lock);
        for url in [
            "http://example.com/",
            "file:///tmp/page.html",
            "cyberdog:home",
            "invalid",
        ] {
            assert_eq!(address_icon(url, false), Icon::Globe);
        }
        assert_eq!(address_icon("https://example.com/", true), Icon::Globe);
    }

    #[test]
    fn minimum_window_keeps_page_visible_with_many_tabs() {
        let browser = browser();
        for _ in 0..24 {
            browser.new_tab();
        }
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut page = super::super::RectPoints::default();
        for _ in 0..3 {
            let _ = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 480.0))),
                    ..Default::default()
                },
                |ui| page = chrome.show(ui, &browser, &tx, None, None),
            );
        }
        assert!(
            page.width >= 710.0,
            "tab overflow must not widen or cover the page: {}",
            page.width
        );
        assert!(
            page.height >= 360.0,
            "chrome must leave a useful page at minimum window size: {}",
            page.height
        );
        assert!(page.top >= 80.0 && page.top < 100.0);
        assert!(page.top + page.height <= 480.0);
    }

    #[test]
    fn tab_switch_discards_unsubmitted_address_and_updates_location() {
        let browser = browser();
        let mut chrome = Chrome::new(String::new());
        chrome.sync_address(&browser);
        chrome.address = "an unfinished address".into();
        chrome.address_focused = true;
        browser.new_tab();
        chrome.sync_address(&browser);
        assert!(chrome.address.is_empty());
        assert!(!chrome.address_focused);
    }

    #[test]
    fn transfer_and_ram_metrics_fit_the_minimum_width_footer() {
        let browser = browser();
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        chrome.set_telemetry(super::super::telemetry::FooterSnapshot {
            memory_bytes: Some(170 * 1024 * 1024),
            received_bytes: 25 * 1024 * 1024,
            total_bytes: Some(150 * 1024 * 1024),
            bytes_per_second: 10.0 * 1024.0 * 1024.0,
            resources_loading: true,
            blocked_domains: vec!["blocked.example".into()],
            ..Default::default()
        });
        for time in [0.0, 0.1] {
            let _ = frame(&ctx, &mut chrome, &browser, time, vec![]);
        }
        let output = frame(&ctx, &mut chrome, &browser, 0.2, vec![]);
        let mut metrics = Vec::new();
        for shape in output.shapes {
            if let Shape::Text(text) = shape.shape {
                let label = &text.galley.job.text;
                if label.starts_with("RAM")
                    || label.contains(" @ ")
                    || label.contains("domains blocked")
                {
                    let bounds = text.visual_bounding_rect();
                    assert!(shape.clip_rect.contains_rect(bounds), "{label}: {bounds:?}");
                    assert!(bounds.left() >= 0.0 && bounds.right() <= 720.0);
                    assert!(bounds.top() > 456.0 && bounds.bottom() < 480.0);
                    metrics.push(label.clone());
                }
            }
        }
        assert_eq!(metrics.len(), 3, "{metrics:?}");
    }

    #[test]
    fn completed_load_time_follows_transfer_and_ram_at_minimum_width() {
        let browser = browser();
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        chrome.set_telemetry(super::super::telemetry::FooterSnapshot {
            memory_bytes: Some(170 * 1024 * 1024),
            received_bytes: 8 * 1024 * 1024,
            load_duration_ms: Some(1234),
            ..Default::default()
        });
        let _ = frame(&ctx, &mut chrome, &browser, 0.0, vec![]);
        let output = frame(&ctx, &mut chrome, &browser, 0.1, vec![]);
        let mut labels = Vec::new();
        for shape in output.shapes {
            if let Shape::Text(text) = shape.shape {
                let label = &text.galley.job.text;
                if label.starts_with("RAM")
                    || label.ends_with("loaded")
                    || label.starts_with("Loaded in")
                {
                    let bounds = text.visual_bounding_rect();
                    assert!(shape.clip_rect.contains_rect(bounds), "{label}: {bounds:?}");
                    labels.push((label.clone(), bounds.left()));
                }
            }
        }
        labels.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(labels.len(), 3, "{labels:?}");
        assert!(labels[0].0.ends_with("loaded"));
        assert!(labels[1].0.starts_with("RAM"));
        assert_eq!(labels[2].0, "Loaded in 1.23 s");
    }

    #[test]
    fn javascript_offer_expires_when_its_document_is_superseded() {
        let browser = browser();
        let ctx = egui::Context::default();
        let mut chrome = Chrome::new(String::new());
        let id = browser.active_tab_id();
        let (generation, _) = browser.interaction_snapshot_in_tab(id).unwrap();
        chrome.offer_javascript_reload(id, generation);
        let _ = frame(&ctx, &mut chrome, &browser, 0.0, vec![]);
        assert!(chrome.javascript_offer.is_some());
        browser.stop_in_tab(id);
        let _ = frame(&ctx, &mut chrome, &browser, 0.1, vec![]);
        assert!(chrome.javascript_offer.is_none());
    }

    #[test]
    fn settings_actions_are_reachable_at_minimum_window_height() {
        let browser = browser();
        browser.set_agent_api_state(cyberdog_core::AgentApiState {
            available: true, enabled: true, mcp_enabled: true, port: 8731,
            ..Default::default()
        });
        for (tab, action) in [
            (1, "Save history limits"),
            (2, "Apply fixes to current page"),
            (3, "Copy MCP setup"),
            (3, "Show key"),
        ] {
            let ctx = egui::Context::default();
            install_visuals(&ctx);
            let mut chrome = Chrome::new(String::new());
            chrome.settings_tab = tab;
            chrome.load_script_editor(&browser, "wordpress.fix");
            let (tx, _) = std::sync::mpsc::channel();
            let mut reached = false;
            for index in 0..18 {
                let pointer = egui::pos2(610.0, 300.0);
                let events = if index > 2 {
                    vec![
                        egui::Event::PointerMoved(pointer),
                        egui::Event::MouseWheel {
                            phase: egui::TouchPhase::Move,
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, -80.0),
                            modifiers: Default::default(),
                        },
                    ]
                } else {
                    vec![]
                };
                let output = ctx.run_ui(
                    egui::RawInput {
                        time: Some(index as f64 * 0.1),
                        events,
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(650.0, 460.0))),
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default()
                            .frame(Frame::new().inner_margin(24))
                            .show_inside(ui, |ui| {
                                chrome.settings_contents(ui, &browser, &tx);
                            });
                    },
                );
                reached |= output.shapes.iter().any(|shape| match &shape.shape {
                    Shape::Text(text) if text.galley.job.text == action => {
                        shape.clip_rect.contains_rect(text.visual_bounding_rect())
                    }
                    _ => false,
                });
            }
            assert!(reached, "Scrolling must reveal {action} at 650 × 460");
        }
    }

    #[test]
    fn activity_list_scrolls_to_old_entries_and_filters_errors_at_minimum_height() {
        let browser=browser();
        let dir=std::env::temp_dir().join(format!("cyberdog-activity-scroll-{}",std::process::id()));
        let log=cyberdog_core::AgentActivityLog::open(&dir,"headless").unwrap();
        let mut entries=Vec::new();
        for index in 0..60 {
            let mut entry=log.entry("MCP","POST",&format!("call-{index}"),Some(1));
            entry.phase="finished".into();entry.outcome=Some(if index==59 {"error"}else{"ok"}.into());
            entries.push(entry);
        }
        let ctx=egui::Context::default();install_visuals(&ctx);
        let mut chrome=Chrome::new(String::new());chrome.settings_tab=4;chrome.activity_live=false;
        chrome.set_agent_activity(cyberdog_core::AgentActivitySnapshot{entries,..Default::default()});
        let (tx,_)=std::sync::mpsc::channel();
        let mut reached=false;
        for index in 0..30 {
            let events=if index>2 {vec![egui::Event::PointerMoved(egui::pos2(600.0,380.0)),egui::Event::MouseWheel {
                phase:egui::TouchPhase::Move,unit:egui::MouseWheelUnit::Point,delta:egui::vec2(0.0,-300.0),modifiers:Default::default()
            }]}else{vec![]};
            let output=ctx.run_ui(egui::RawInput{time:Some(index as f64*0.1),events,screen_rect:Some(Rect::from_min_size(Pos2::ZERO,Vec2::new(650.0,460.0))),..Default::default()},|ui| {
                egui::CentralPanel::default().frame(Frame::new().inner_margin(24)).show_inside(ui,|ui|chrome.settings_contents(ui,&browser,&tx));
            });
            reached |= output.shapes.iter().any(|shape|matches!(&shape.shape,Shape::Text(text) if text.galley.job.text=="POST call-59"&&shape.clip_rect.contains_rect(text.visual_bounding_rect())));
        }
        assert!(reached,"Old activity must remain reachable in a small window");
        chrome.activity_errors=true;
        chrome.activity_mode="headless".into();
        for index in 0..3 {
            let output=ctx.run_ui(egui::RawInput{time:Some(4.0+index as f64*0.1),screen_rect:Some(Rect::from_min_size(Pos2::ZERO,Vec2::new(650.0,460.0))),..Default::default()},|ui| {
                egui::CentralPanel::default().frame(Frame::new().inner_margin(24)).show_inside(ui,|ui|chrome.settings_contents(ui,&browser,&tx));
            });
            if index==2 {
                let titles:Vec<_>=output.shapes.iter().filter_map(|shape|match &shape.shape {Shape::Text(text) if text.galley.job.text.starts_with("POST call-")=>Some(text.galley.job.text.as_str()),_=>None}).collect();
                assert_eq!(titles,vec!["POST call-59"]);
            }
        }
        drop(log);std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn page_popover_owns_wheel_input_over_the_document_and_scrolls_to_its_actions() {
        let browser = browser();
        let ctx = egui::Context::default();
        install_visuals(&ctx);
        let mut chrome = Chrome::new(String::new());
        chrome.set_telemetry(Default::default());
        let _ = frame(&ctx, &mut chrome, &browser, 0.0, vec![]);
        chrome.page_details_open = true;
        for time in [0.1, 0.2, 0.3] {
            let _ = frame(&ctx, &mut chrome, &browser, time, vec![]);
        }
        let output = frame(&ctx, &mut chrome, &browser, 0.4, vec![]);
        let pointer = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text == "Resources prevented" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("popover metrics rendered");
        assert!(pointer.y > 90.0, "test must overlap the page");
        assert!(super::super::input::over_chrome_overlay(&ctx, pointer));
        assert!(!super::super::input::over_chrome_overlay(
            &ctx,
            egui::pos2(700.0, 430.0)
        ));
        let _ = frame(
            &ctx,
            &mut chrome,
            &browser,
            0.5,
            vec![
                egui::Event::PointerMoved(pointer),
                egui::Event::MouseWheel {
                    phase: egui::TouchPhase::Move,
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -1000.0),
                    modifiers: Default::default(),
                },
            ],
        );
        for time in [0.6, 0.8, 1.0] {
            let _ = frame(&ctx, &mut chrome, &browser, time, vec![]);
        }
        let output = frame(&ctx, &mut chrome, &browser, 1.2, vec![]);
        assert!(chrome.page_details_open);
        assert!(
            output.shapes.iter().any(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text == "Reload with JavaScript" =>
                    shape.clip_rect.contains_rect(text.visual_bounding_rect()),
                _ => false,
            }),
            "scroll must reveal the reload action"
        );
    }
}
