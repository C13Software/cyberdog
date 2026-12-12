//! Bookmark management for a real secondary desktop window.

use std::collections::BTreeMap;
use std::sync::mpsc::Sender;

use cyberdog_core::{Bookmark, Browser};
use egui::{Color32, Frame, Id, Margin, RichText, ScrollArea, Sense, TextEdit, Vec2};

use super::Cmd;

#[derive(Default)]
pub(crate) struct BookmarkManager {
    query: String,
    focus_search: bool,
    folder: Option<String>,
    selected: Option<u64>,
    draft: Option<Draft>,
    confirm_delete: Option<u64>,
    error: Option<String>,
    notice: String,
}

struct Draft {
    id: Option<u64>,
    title: String,
    url: String,
    folder: String,
}

impl BookmarkManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, browser: &Browser, cmds: &Sender<Cmd>) {
        if ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
            self.focus_search = true;
        }
        if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.draft = None;
            self.confirm_delete = None;
            self.error = None;
        }
        let all = browser.bookmarks("");
        let mut folders = BTreeMap::<String, usize>::new();
        for bookmark in &all {
            *folders.entry(bookmark.folder.clone()).or_default() += 1;
        }
        if self
            .folder
            .as_ref()
            .is_some_and(|folder| !folders.contains_key(folder))
        {
            self.folder = None;
        }
        if self
            .selected
            .is_some_and(|id| !all.iter().any(|item| item.id == id))
        {
            self.selected = None;
            self.confirm_delete = None;
        }

        egui::Panel::top("bookmarks-heading")
            .exact_size(58.0)
            .frame(Frame::NONE.inner_margin(Margin::symmetric(18, 10)))
            .show_inside(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.heading("Bookmarks");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Add Bookmark").clicked() {
                            self.new_draft(browser);
                        }
                    });
                });
            });

        egui::Panel::left("bookmark-folders")
            .exact_size(154.0)
            .frame(
                Frame::NONE
                    .fill(ui.visuals().faint_bg_color)
                    .inner_margin(Margin::symmetric(10, 14)),
            )
            .show_inside(ui, |ui| {
                ui.label(RichText::new("LIBRARY").small().weak().strong());
                ui.add_space(8.0);
                if ui
                    .selectable_label(
                        self.folder.is_none(),
                        format!("All Bookmarks  {}", all.len()),
                    )
                    .clicked()
                {
                    self.folder = None;
                }
                ui.add_space(18.0);
                ui.label(RichText::new("FOLDERS").small().weak().strong());
                ui.add_space(6.0);
                ScrollArea::vertical()
                    .id_salt("bookmark-folder-scroll")
                    .show(ui, |ui| {
                        for (folder, count) in &folders {
                            let selected = self.folder.as_ref() == Some(folder);
                            if ui
                                .add(
                                    egui::Button::selectable(
                                        selected,
                                        format!("{folder}  {count}"),
                                    )
                                    .truncate(),
                                )
                                .clicked()
                            {
                                self.folder = Some(folder.clone());
                            }
                        }
                    });
            });

        egui::CentralPanel::default()
            .frame(Frame::NONE.inner_margin(Margin::symmetric(18, 14)))
            .show_inside(ui, |ui| {
                let search = ui.add(
                    TextEdit::singleline(&mut self.query)
                        .id(Id::new("bookmark-search"))
                        .hint_text("Search bookmarks")
                        .desired_width(f32::INFINITY)
                        .margin(Vec2::new(9.0, 7.0)),
                );
                if self.focus_search {
                    search.request_focus();
                    self.focus_search = false;
                }
                ui.add_space(10.0);

                // Reserve a stable editor area so a large collection never pushes
                // its controls below the bottom of the window.
                if self.draft.is_some() {
                    egui::Panel::bottom("bookmark-editor")
                        .exact_size(208.0)
                        .frame(Frame::NONE.inner_margin(Margin::symmetric(0, 10)))
                        .show_inside(ui, |ui| self.editor(ui, browser));
                } else {
                    egui::Panel::bottom("bookmark-actions")
                        .exact_size(if self.confirm_delete.is_some() {
                            94.0
                        } else {
                            64.0
                        })
                        .frame(Frame::NONE.inner_margin(Margin::symmetric(0, 8)))
                        .show_inside(ui, |ui| self.actions(ui, browser, cmds, &all));
                }

                let items: Vec<_> = browser
                    .bookmarks(&self.query)
                    .into_iter()
                    .filter(|item| {
                        self.folder
                            .as_ref()
                            .is_none_or(|folder| &item.folder == folder)
                    })
                    .collect();
                if items.is_empty() {
                    ui.add_space(32.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(if all.is_empty() {
                                "Keep your favorite pages close."
                            } else {
                                "No matching bookmarks"
                            })
                            .size(16.0)
                            .strong(),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(if all.is_empty() {
                                "Add a bookmark here, or use the star in the browser toolbar."
                            } else {
                                "Try another search or folder."
                            })
                            .weak(),
                        );
                    });
                } else {
                    ScrollArea::vertical()
                        .id_salt("bookmark-list")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for item in &items {
                                self.row(ui, item, browser, cmds);
                            }
                        });
                }
            });
    }

    fn row(&mut self, ui: &mut egui::Ui, item: &Bookmark, browser: &Browser, cmds: &Sender<Cmd>) {
        let selected = self.selected == Some(item.id);
        let fill = if selected {
            ui.visuals().selection.bg_fill.gamma_multiply(0.17)
        } else {
            Color32::TRANSPARENT
        };
        let row = Frame::NONE
            .fill(fill)
            .corner_radius(6.0)
            .inner_margin(Margin::symmetric(10, 9))
            .show(ui, |ui| {
                ui.set_min_width((ui.available_width() - 2.0).max(1.0));
                ui.add(egui::Label::new(RichText::new(&item.title).strong()).truncate());
                ui.add(egui::Label::new(RichText::new(&item.url).small().weak()).truncate());
            });
        let response = ui.interact(
            row.response.rect,
            Id::new(("bookmark", item.id)),
            Sense::click(),
        );
        if response.clicked() {
            self.selected = Some(item.id);
            self.confirm_delete = None;
        }
        if response.double_clicked() {
            self.open(item, browser, cmds, false);
        }
        response.context_menu(|ui| {
            if ui.button("Open").clicked() {
                self.open(item, browser, cmds, false);
                ui.close();
            }
            if ui.button("Open in New Tab").clicked() {
                self.open(item, browser, cmds, true);
                ui.close();
            }
            ui.separator();
            if ui.button("Edit Bookmark").clicked() {
                self.edit(item);
                ui.close();
            }
            if ui.button("Delete Bookmark…").clicked() {
                self.selected = Some(item.id);
                self.confirm_delete = Some(item.id);
                ui.close();
            }
        });
        ui.add_space(3.0);
    }

    fn actions(
        &mut self,
        ui: &mut egui::Ui,
        browser: &Browser,
        cmds: &Sender<Cmd>,
        all: &[Bookmark],
    ) {
        ui.separator();
        let selected = all.iter().find(|item| Some(item.id) == self.selected);
        if let Some(id) = self.confirm_delete {
            ui.label("Delete this bookmark? This cannot be undone.");
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    self.confirm_delete = None;
                }
                if ui
                    .button(RichText::new("Delete Bookmark").color(Color32::from_rgb(205, 55, 52)))
                    .clicked()
                {
                    match browser.remove_bookmark(id) {
                        Ok(()) => {
                            self.confirm_delete = None;
                            self.selected = None;
                            self.error = None;
                            self.notice = "Bookmark deleted".into();
                        }
                        Err(err) => self.error = Some(err.to_string()),
                    }
                }
            });
        } else {
            ui.horizontal(|ui| {
                ui.add_enabled_ui(selected.is_some(), |ui| {
                    if ui.button("Open").clicked() {
                        if let Some(item) = selected {
                            self.open(item, browser, cmds, false);
                        }
                    }
                    if ui.button("New Tab").clicked() {
                        if let Some(item) = selected {
                            self.open(item, browser, cmds, true);
                        }
                    }
                    if ui.button("Edit").clicked() {
                        if let Some(item) = selected {
                            self.edit(item);
                        }
                    }
                    if ui.button("Delete…").clicked() {
                        self.confirm_delete = self.selected;
                    }
                });
            });
        }
        self.feedback(ui);
    }

    fn new_draft(&mut self, browser: &Browser) {
        let page = browser.page();
        self.draft = Some(Draft {
            id: None,
            title: page
                .as_ref()
                .map(|page| page.title.clone())
                .unwrap_or_default(),
            url: page
                .as_ref()
                .filter(|page| !page.url.starts_with("cyberdog:"))
                .map(|page| page.url.clone())
                .unwrap_or_default(),
            folder: self.folder.clone().unwrap_or_else(|| "Bookmarks".into()),
        });
        self.confirm_delete = None;
        self.error = None;
        self.notice.clear();
    }

    fn edit(&mut self, item: &Bookmark) {
        self.selected = Some(item.id);
        self.draft = Some(Draft {
            id: Some(item.id),
            title: item.title.clone(),
            url: item.url.clone(),
            folder: item.folder.clone(),
        });
        self.confirm_delete = None;
        self.error = None;
        self.notice.clear();
    }

    fn editor(&mut self, ui: &mut egui::Ui, browser: &Browser) {
        ui.separator();
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        ui.label(
            RichText::new(if draft.id.is_some() {
                "Edit Bookmark"
            } else {
                "Add Bookmark"
            })
            .strong(),
        );
        egui::Grid::new("bookmark-fields")
            .num_columns(2)
            .spacing([10.0, 7.0])
            .show(ui, |ui| {
                ui.label("Title");
                ui.add(
                    TextEdit::singleline(&mut draft.title)
                        .desired_width(f32::INFINITY)
                        .hint_text("Page title"),
                );
                ui.end_row();
                ui.label("Address");
                ui.add(
                    TextEdit::singleline(&mut draft.url)
                        .desired_width(f32::INFINITY)
                        .hint_text("https://example.com"),
                );
                ui.end_row();
                ui.label("Folder");
                ui.add(
                    TextEdit::singleline(&mut draft.folder)
                        .desired_width(f32::INFINITY)
                        .hint_text("Bookmarks"),
                );
                ui.end_row();
            });
        ui.add_space(8.0);
        let mut save = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            cancel = ui.button("Cancel").clicked();
            save = ui.button(RichText::new("Save Bookmark").strong()).clicked();
        });
        if cancel {
            self.draft = None;
            self.error = None;
        } else if save {
            self.save(browser);
        }
        self.feedback(ui);
    }

    fn save(&mut self, browser: &Browser) {
        let Some(draft) = self.draft.as_ref() else {
            return;
        };
        let url = match bookmark_url(&draft.url) {
            Ok(url) => url,
            Err(message) => {
                self.error = Some(message);
                return;
            }
        };
        let result = if let Some(id) = draft.id {
            browser.update_bookmark(id, &draft.title, &url, &draft.folder)
        } else {
            browser.add_bookmark(&draft.title, &url, &draft.folder)
        };
        match result {
            Ok(item) => {
                self.selected = Some(item.id);
                self.folder = None;
                self.query.clear();
                self.draft = None;
                self.error = None;
                self.notice = "Bookmark saved".into();
            }
            Err(err) => self.error = Some(err.to_string()),
        }
    }

    fn open(&mut self, item: &Bookmark, browser: &Browser, cmds: &Sender<Cmd>, new_tab: bool) {
        let tab_id = if new_tab {
            browser.new_tab()
        } else {
            browser.active_tab_id()
        };
        match cmds.send(Cmd::Go(tab_id, item.url.clone())) {
            Ok(()) => {
                self.error = None;
                self.notice = format!("Opened {}", item.title);
            }
            Err(_) => self.error = Some("The browser window is no longer available.".into()),
        }
    }

    fn feedback(&self, ui: &mut egui::Ui) {
        if let Some(error) = &self.error {
            ui.label(
                RichText::new(error)
                    .small()
                    .color(ui.visuals().error_fg_color),
            );
        } else if !self.notice.is_empty() {
            ui.label(RichText::new(&self.notice).small().weak());
        }
    }
}

fn bookmark_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Enter an address for this bookmark.".into());
    }
    let address = if !raw.contains(':') {
        format!("https://{raw}")
    } else {
        raw.to_string()
    };
    let url =
        url::Url::parse(&address).map_err(|_| "Enter a valid web or file address.".to_string())?;
    match url.scheme() {
        "http" | "https" | "file" => Ok(url.to_string()),
        "cyberdog" if url.path() == "home" => Ok(url.to_string()),
        _ => Err("Use an http, https, or file address.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        std::env::temp_dir().join(format!(
            "cyberdog-bookmark-ui-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ))
    }

    #[test]
    fn bookmark_addresses_accept_web_and_local_pages() {
        assert_eq!(
            bookmark_url(" example.com ").unwrap(),
            "https://example.com/"
        );
        assert_eq!(
            bookmark_url("https://example.com/read?q=one#part").unwrap(),
            "https://example.com/read?q=one#part"
        );
        assert_eq!(
            bookmark_url("file:///tmp/guide.html").unwrap(),
            "file:///tmp/guide.html"
        );
        assert!(bookmark_url(" ").is_err());
        assert!(bookmark_url("javascript:alert(1)").is_err());
        assert!(bookmark_url("https://").is_err());
    }

    #[test]
    fn invalid_edit_keeps_draft_and_saved_bookmark_until_correction() {
        let path = profile("edit");
        let browser = Browser::open(&path).unwrap();
        let original = browser
            .add_bookmark("Original", "https://example.com/", "Work")
            .unwrap();
        let mut manager = BookmarkManager::new();
        manager.edit(&original);
        let draft = manager.draft.as_mut().unwrap();
        draft.title = "Updated".into();
        draft.url = " ".into();
        manager.save(&browser);
        assert!(manager.error.is_some());
        assert_eq!(manager.draft.as_ref().unwrap().title, "Updated");
        assert_eq!(browser.bookmarks("")[0].title, "Original");
        assert_eq!(browser.bookmarks("")[0].url, original.url);

        manager.draft.as_mut().unwrap().url = "example.org".into();
        manager.save(&browser);
        assert!(manager.error.is_none());
        assert!(manager.draft.is_none());
        assert_eq!(manager.selected, Some(original.id));
        assert_eq!(browser.bookmarks("")[0].url, "https://example.org/");
        drop(browser);
        let reopened = Browser::open(&path).unwrap();
        assert_eq!(reopened.bookmarks("")[0].title, "Updated");
        drop(reopened);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn editor_actions_stay_visible_at_minimum_window_size() {
        let path = profile("layout");
        let browser = Browser::open(&path).unwrap();
        for index in 0..30 {
            browser
                .add_bookmark(
                    &format!("A long saved page title {index}"),
                    &format!("https://example.com/article/{index}"),
                    "A folder with a very long name",
                )
                .unwrap();
        }
        let mut manager = BookmarkManager::new();
        manager.new_draft(&browser);
        let (commands, _) = std::sync::mpsc::channel();
        let context = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(650.0, 460.0));
        for _ in 0..2 {
            let output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| manager.show(ui, &browser, &commands),
            );
            let save = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.job.text == "Save Bookmark" => {
                        Some((text.visual_bounding_rect(), clipped.clip_rect))
                    }
                    _ => None,
                })
                .expect("Save Bookmark must remain painted below a long collection");
            assert!(
                screen.contains_rect(save.0),
                "Save button outside window: {:?}",
                save.0
            );
            assert!(
                save.1.contains_rect(save.0),
                "Save button clipped: {:?}",
                save
            );
        }
        drop(browser);
        std::fs::remove_dir_all(path).unwrap();
    }
}
