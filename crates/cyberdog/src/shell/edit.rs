//! Route native Edit commands to the focused egui field or Servo document.

use std::cell::RefCell;

use egui_glow::EguiGlow;

pub(crate) fn apply(egui: &mut EguiGlow, id: &str) -> bool {
    let paste = if id == "edit-paste" {
        egui.egui_winit.clipboard_text()
    } else {
        None
    };
    let Some(events) = egui_events(id, paste) else {
        return false;
    };
    egui.egui_winit.egui_input_mut().events.extend(events);
    egui.egui_ctx.request_repaint();
    true
}

fn egui_events(id: &str, paste: Option<String>) -> Option<Vec<egui::Event>> {
    let mut modifiers = egui::Modifiers {
        command: true,
        mac_cmd: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    };
    let key = match id {
        "edit-cut" => return Some(vec![egui::Event::Cut]),
        "edit-copy" => return Some(vec![egui::Event::Copy]),
        "edit-paste" => return Some(paste.map(egui::Event::Paste).into_iter().collect()),
        "edit-select-all" => egui::Key::A,
        "edit-undo" => egui::Key::Z,
        "edit-redo" => {
            modifiers.shift = true;
            egui::Key::Z
        }
        _ => return None,
    };
    Some(
        [true, false]
            .into_iter()
            .map(|pressed| egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers,
            })
            .collect(),
    )
}

pub(crate) fn page_events(id: &str) -> Option<Vec<servo::InputEvent>> {
    use servo::{
        ClipboardAction, Code, InputEvent, Key, KeyState, KeyboardEvent, Location, Modifiers,
    };
    let mut modifiers = if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CONTROL
    };
    let (character, code) = match id {
        "edit-cut" => return Some(vec![InputEvent::EditingAction(ClipboardAction::Cut)]),
        "edit-copy" => return Some(vec![InputEvent::EditingAction(ClipboardAction::Copy)]),
        "edit-paste" => return Some(vec![InputEvent::EditingAction(ClipboardAction::Paste)]),
        "edit-select-all" => ("a", Code::KeyA),
        "edit-undo" => ("z", Code::KeyZ),
        "edit-redo" => {
            modifiers.insert(Modifiers::SHIFT);
            ("z", Code::KeyZ)
        }
        _ => return None,
    };
    Some(
        [KeyState::Down, KeyState::Up]
            .into_iter()
            .map(|state| {
                InputEvent::Keyboard(KeyboardEvent::new_without_event(
                    state,
                    Key::Character(character.into()),
                    code,
                    Location::Standard,
                    modifiers,
                    false,
                    false,
                ))
            })
            .collect(),
    )
}

/// Separate from the egui state because Servo may request clipboard access
/// while the host is already borrowing egui to process an input event.
pub(crate) struct PageClipboard(RefCell<egui_winit::clipboard::Clipboard>);

impl PageClipboard {
    pub(crate) fn new() -> Self {
        Self(RefCell::new(egui_winit::clipboard::Clipboard::new(None)))
    }
}

impl servo::ClipboardDelegate for PageClipboard {
    fn clear(&self, _: servo::WebView) {
        self.0.borrow_mut().set_text(String::new());
    }

    fn get_text(&self, _: servo::WebView, request: servo::StringRequest) {
        let text = self.0.borrow_mut().get();
        if let Some(text) = text {
            request.success(text);
        } else {
            request.failure("No text is available on the clipboard".into());
        }
    }

    fn set_text(&self, _: servo::WebView, text: String) {
        self.0.borrow_mut().set_text(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit_frame(
        ctx: &egui::Context,
        text: &mut String,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            events,
            focused: true,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500.0, 200.0),
            )),
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let response = ui.add(egui::TextEdit::singleline(text).id(egui::Id::new("title")));
                response.request_focus();
            });
        })
    }

    #[test]
    fn native_select_all_then_paste_replaces_the_focused_title() {
        let ctx = egui::Context::default();
        let mut text = "Original bookmark title".to_owned();
        let _ = edit_frame(&ctx, &mut text, Vec::new());
        let _ = edit_frame(
            &ctx,
            &mut text,
            egui_events("edit-select-all", None).unwrap(),
        );
        let _ = edit_frame(
            &ctx,
            &mut text,
            egui_events("edit-paste", Some("Revised title 乔什".into())).unwrap(),
        );
        assert_eq!(text, "Revised title 乔什");
    }

    #[test]
    fn native_cut_removes_selected_text_and_copies_it() {
        let ctx = egui::Context::default();
        let mut text = "Selected bookmark".to_owned();
        let _ = edit_frame(&ctx, &mut text, Vec::new());
        let _ = edit_frame(
            &ctx,
            &mut text,
            egui_events("edit-select-all", None).unwrap(),
        );
        let output = edit_frame(&ctx, &mut text, egui_events("edit-cut", None).unwrap());
        assert!(text.is_empty());
        assert!(output.platform_output.commands.iter().any(|command| {
            matches!(command, egui::OutputCommand::CopyText(value) if value == "Selected bookmark")
        }));
    }
}
