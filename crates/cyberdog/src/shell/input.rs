//! Pointer and key events for the page rectangle. The toolbar keeps its own.

use servo::{
    Code, DevicePoint, InputEvent, Key, KeyState, KeyboardEvent, Location, Modifiers, MouseButton,
    MouseButtonAction, MouseButtonEvent, MouseMoveEvent, NamedKey, WebViewPoint, WheelDelta,
    WheelEvent, WheelMode,
};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, KeyEvent, MouseButton as WinitButton, MouseScrollDelta};
use winit::keyboard::{Key as WinitKey, KeyCode, NamedKey as WinitNamed, PhysicalKey};

use super::RectPoints;

/// The document is painted in egui's background layer. Popovers and windows
/// above it must retain their own pointer input, even inside the page rectangle.
pub(crate) fn over_chrome_overlay(ctx: &egui::Context, position: egui::Pos2) -> bool {
    ctx.layer_id_at(position)
        .is_some_and(|layer| matches!(layer.order, egui::Order::Middle | egui::Order::Foreground))
}

pub(crate) fn wheel(
    delta: MouseScrollDelta,
    cursor: PhysicalPosition<f64>,
    page: RectPoints,
    scale: f64,
    modifiers: Modifiers,
) -> Option<InputEvent> {
    let point = page_point(cursor, page, scale)?;
    let (x, y, mode) = match delta {
        // Servo's compositor scrolls in device pixels. Once converted, the
        // delta must also be labelled as pixels so DOM wheel events do not
        // advertise a value measured in dozens of lines.
        MouseScrollDelta::LineDelta(dx, dy) => (
            (dx as f64) * 40.0,
            (dy as f64) * 40.0,
            WheelMode::DeltaPixel,
        ),
        MouseScrollDelta::PixelDelta(delta) => (delta.x, delta.y, WheelMode::DeltaPixel),
    };
    Some(InputEvent::Wheel(WheelEvent::new(
        WheelDelta { x, y, z: 0.0, mode },
        point,
        modifiers,
    )))
}

pub(crate) fn mouse_move(
    cursor: PhysicalPosition<f64>,
    page: RectPoints,
    scale: f64,
) -> Option<InputEvent> {
    let point = page_point(cursor, page, scale)?;
    Some(InputEvent::MouseMove(MouseMoveEvent::new(point)))
}

pub(crate) fn mouse_button(
    state: ElementState,
    button: WinitButton,
    cursor: PhysicalPosition<f64>,
    page: RectPoints,
    scale: f64,
) -> Option<InputEvent> {
    let point = page_point(cursor, page, scale)?;
    Some(mouse_button_at(state, button, point))
}

/// A gesture that started on the page must receive its release even if the
/// pointer has since moved into the toolbar or outside the window.
pub(crate) fn mouse_button_captured(
    state: ElementState,
    button: WinitButton,
    cursor: PhysicalPosition<f64>,
    page: RectPoints,
    scale: f64,
) -> Option<InputEvent> {
    let point = page_point_unclipped(cursor, page, scale)?;
    Some(mouse_button_at(state, button, point))
}

fn mouse_button_at(state: ElementState, button: WinitButton, point: WebViewPoint) -> InputEvent {
    let action = match state {
        ElementState::Pressed => MouseButtonAction::Down,
        ElementState::Released => MouseButtonAction::Up,
    };
    let button = match button {
        WinitButton::Left => MouseButton::Primary,
        WinitButton::Right => MouseButton::Secondary,
        WinitButton::Middle => MouseButton::Auxiliary,
        WinitButton::Back => MouseButton::Back,
        WinitButton::Forward => MouseButton::Forward,
        WinitButton::Other(value) => MouseButton::Other(value),
    };
    InputEvent::MouseButton(MouseButtonEvent::new(action, button, point))
}

pub(crate) fn key(event: &KeyEvent, modifiers: Modifiers) -> Option<InputEvent> {
    let state = match event.state {
        ElementState::Pressed => KeyState::Down,
        ElementState::Released => KeyState::Up,
    };
    let code = code_of(event)?;
    let key = match &event.logical_key {
        WinitKey::Named(WinitNamed::Space) => Key::Character(" ".into()),
        WinitKey::Named(named) => Key::Named(named_of(named)?),
        WinitKey::Character(text) => Key::Character(text.as_str().into()),
        _ => return None,
    };
    let location = match event.location {
        winit::keyboard::KeyLocation::Left => Location::Left,
        winit::keyboard::KeyLocation::Right => Location::Right,
        winit::keyboard::KeyLocation::Numpad => Location::Numpad,
        winit::keyboard::KeyLocation::Standard => Location::Standard,
    };
    Some(InputEvent::Keyboard(KeyboardEvent::new_without_event(
        state,
        key,
        code,
        location,
        modifiers,
        event.repeat,
        false,
    )))
}

pub(crate) fn modifiers(state: winit::keyboard::ModifiersState) -> Modifiers {
    let mut mods = Modifiers::empty();
    if state.shift_key() {
        mods.insert(Modifiers::SHIFT);
    }
    if state.control_key() {
        mods.insert(Modifiers::CONTROL);
    }
    if state.alt_key() {
        mods.insert(Modifiers::ALT);
    }
    if state.super_key() {
        mods.insert(Modifiers::META);
    }
    mods
}

/// Native menus can consume the physical key event, and a tab switch can move
/// focus before its release. Keep every live document's modifier state current.
pub(crate) fn modifier_events(
    previous: winit::keyboard::ModifiersState,
    current: winit::keyboard::ModifiersState,
) -> Vec<InputEvent> {
    [
        (
            previous.shift_key(),
            current.shift_key(),
            NamedKey::Shift,
            Code::ShiftLeft,
        ),
        (
            previous.control_key(),
            current.control_key(),
            NamedKey::Control,
            Code::ControlLeft,
        ),
        (
            previous.alt_key(),
            current.alt_key(),
            NamedKey::Alt,
            Code::AltLeft,
        ),
        (
            previous.super_key(),
            current.super_key(),
            NamedKey::Meta,
            Code::MetaLeft,
        ),
    ]
    .into_iter()
    .filter_map(|(was_pressed, pressed, key, code)| {
        (was_pressed != pressed).then(|| {
            InputEvent::Keyboard(KeyboardEvent::new_without_event(
                if pressed {
                    KeyState::Down
                } else {
                    KeyState::Up
                },
                Key::Named(key),
                code,
                Location::Left,
                modifiers(current),
                false,
                false,
            ))
        })
    })
    .collect()
}

/// `None` means the page explicitly hides the pointer.
pub(crate) fn cursor_icon(cursor: servo::Cursor) -> Option<winit::window::CursorIcon> {
    use servo::Cursor;
    use winit::window::CursorIcon;
    Some(match cursor {
        Cursor::Default => CursorIcon::Default,
        Cursor::Pointer => CursorIcon::Pointer,
        Cursor::ContextMenu => CursorIcon::ContextMenu,
        Cursor::Help => CursorIcon::Help,
        Cursor::Progress => CursorIcon::Progress,
        Cursor::Wait => CursorIcon::Wait,
        Cursor::Cell => CursorIcon::Cell,
        Cursor::Crosshair => CursorIcon::Crosshair,
        Cursor::Text => CursorIcon::Text,
        Cursor::VerticalText => CursorIcon::VerticalText,
        Cursor::Alias => CursorIcon::Alias,
        Cursor::Copy => CursorIcon::Copy,
        Cursor::Move => CursorIcon::Move,
        Cursor::NoDrop => CursorIcon::NoDrop,
        Cursor::NotAllowed => CursorIcon::NotAllowed,
        Cursor::Grab => CursorIcon::Grab,
        Cursor::Grabbing => CursorIcon::Grabbing,
        Cursor::EResize => CursorIcon::EResize,
        Cursor::NResize => CursorIcon::NResize,
        Cursor::NeResize => CursorIcon::NeResize,
        Cursor::NwResize => CursorIcon::NwResize,
        Cursor::SResize => CursorIcon::SResize,
        Cursor::SeResize => CursorIcon::SeResize,
        Cursor::SwResize => CursorIcon::SwResize,
        Cursor::WResize => CursorIcon::WResize,
        Cursor::EwResize => CursorIcon::EwResize,
        Cursor::NsResize => CursorIcon::NsResize,
        Cursor::NeswResize => CursorIcon::NeswResize,
        Cursor::NwseResize => CursorIcon::NwseResize,
        Cursor::ColResize => CursorIcon::ColResize,
        Cursor::RowResize => CursorIcon::RowResize,
        Cursor::AllScroll => CursorIcon::AllScroll,
        Cursor::ZoomIn => CursorIcon::ZoomIn,
        Cursor::ZoomOut => CursorIcon::ZoomOut,
        Cursor::None => return None,
    })
}

pub(crate) fn page_point(
    cursor: PhysicalPosition<f64>,
    page: RectPoints,
    scale: f64,
) -> Option<WebViewPoint> {
    let point = page_point_unclipped(cursor, page, scale)?;
    let device_point = point.as_device_point(euclid::Scale::new(1.0));
    if device_point.x < 0.0
        || device_point.y < 0.0
        || device_point.x >= page.width * scale as f32
        || device_point.y >= page.height * scale as f32
    {
        return None;
    }
    Some(point)
}

fn page_point_unclipped(
    cursor: PhysicalPosition<f64>,
    page: RectPoints,
    scale: f64,
) -> Option<WebViewPoint> {
    if !scale.is_finite()
        || scale <= 0.0
        || !cursor.x.is_finite()
        || !cursor.y.is_finite()
        || !page.left.is_finite()
        || !page.top.is_finite()
        || !page.width.is_finite()
        || !page.height.is_finite()
        || page.width <= 0.0
        || page.height <= 0.0
    {
        return None;
    }
    let scale = scale as f32;
    let cursor_x = cursor.x as f32;
    let cursor_y = cursor.y as f32;
    let left = page.left * scale;
    let top = page.top * scale;
    Some(DevicePoint::new(cursor_x - left, cursor_y - top).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> RectPoints {
        RectPoints {
            left: 12.0,
            top: 86.0,
            width: 800.0,
            height: 600.0,
        }
    }

    #[test]
    fn retina_pointer_coordinates_are_relative_device_pixels() {
        let point = page_point(PhysicalPosition::new(64.0, 232.0), page(), 2.0).unwrap();
        let point = point.as_device_point(euclid::Scale::new(1.0));
        assert_eq!(point, DevicePoint::new(40.0, 60.0));
    }

    #[test]
    fn toolbar_and_outside_viewport_do_not_receive_page_input() {
        for position in [
            (100.0, 170.0),
            (20.0, 200.0),
            (1624.0, 200.0),
            (100.0, 1372.0),
        ] {
            assert!(
                page_point(PhysicalPosition::new(position.0, position.1), page(), 2.0).is_none()
            );
        }
        assert!(page_point(PhysicalPosition::new(24.0, 172.0), page(), 2.0).is_some());
    }

    #[test]
    fn uninitialized_or_invalid_geometry_does_not_dispatch_input() {
        let cursor = PhysicalPosition::new(100.0, 200.0);
        assert!(page_point(cursor, RectPoints::default(), 1.0).is_none());
        assert!(page_point(cursor, page(), 0.0).is_none());
        assert!(page_point(cursor, page(), f64::NAN).is_none());
        assert!(page_point(PhysicalPosition::new(f64::NAN, 200.0), page(), 1.0).is_none());
    }

    #[test]
    fn captured_mouse_release_reaches_page_after_pointer_leaves() {
        let cursor = PhysicalPosition::new(100.0, 20.0);
        assert!(mouse_button(
            ElementState::Released,
            WinitButton::Left,
            cursor,
            page(),
            2.0
        )
        .is_none());
        let Some(InputEvent::MouseButton(event)) = mouse_button_captured(
            ElementState::Released,
            WinitButton::Left,
            cursor,
            page(),
            2.0,
        ) else {
            panic!("missing captured release")
        };
        assert!(matches!(event.action, MouseButtonAction::Up));
        let point = event.point.as_device_point(euclid::Scale::new(1.0));
        assert_eq!(point, DevicePoint::new(76.0, -152.0));
    }

    #[test]
    fn wheel_uses_device_pixels_and_shift_rotates_vertical_movement() {
        let cursor = PhysicalPosition::new(100.0, 200.0);
        let Some(InputEvent::Wheel(event)) = wheel(
            MouseScrollDelta::LineDelta(0.0, -3.0),
            cursor,
            page(),
            1.0,
            Modifiers::empty(),
        ) else {
            panic!("missing wheel event")
        };
        assert_eq!(event.delta.y, -120.0);
        assert!(matches!(event.delta.mode, WheelMode::DeltaPixel));

        let Some(InputEvent::Wheel(event)) = wheel(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, -24.5)),
            cursor,
            page(),
            1.0,
            Modifiers::SHIFT,
        ) else {
            panic!("missing shift-wheel event")
        };
        assert_eq!(event.delta.x, -24.5);
        assert_eq!(event.delta.y, 0.0);
    }

    #[test]
    fn physical_and_logical_modifier_keys_are_not_dropped() {
        for (physical, expected) in [
            (KeyCode::SuperLeft, Code::MetaLeft),
            (KeyCode::SuperRight, Code::MetaRight),
            (KeyCode::ShiftLeft, Code::ShiftLeft),
            (KeyCode::ShiftRight, Code::ShiftRight),
            (KeyCode::ControlLeft, Code::ControlLeft),
            (KeyCode::ControlRight, Code::ControlRight),
            (KeyCode::AltLeft, Code::AltLeft),
            (KeyCode::AltRight, Code::AltRight),
        ] {
            assert_eq!(
                code_from_physical(PhysicalKey::Code(physical)),
                Some(expected)
            );
        }
        assert_eq!(named_of(&WinitNamed::Super), Some(NamedKey::Meta));
        assert_eq!(named_of(&WinitNamed::Shift), Some(NamedKey::Shift));
        assert_eq!(named_of(&WinitNamed::Control), Some(NamedKey::Control));
        assert_eq!(named_of(&WinitNamed::Alt), Some(NamedKey::Alt));
    }

    #[test]
    fn releasing_command_and_shift_clears_modifiers_in_every_release_event() {
        use winit::keyboard::ModifiersState;
        let previous = ModifiersState::SUPER | ModifiersState::SHIFT;
        let events = modifier_events(previous, ModifiersState::empty());
        assert_eq!(events.len(), 2);
        for event in events {
            let InputEvent::Keyboard(event) = event else {
                panic!("expected keyboard release")
            };
            assert_eq!(event.event.state, KeyState::Up);
            assert!(event.event.modifiers.is_empty());
        }
        assert!(modifier_events(previous, previous).is_empty());
    }
}

fn named_of(key: &WinitNamed) -> Option<NamedKey> {
    Some(match key {
        WinitNamed::Super | WinitNamed::Meta => NamedKey::Meta,
        WinitNamed::Shift => NamedKey::Shift,
        WinitNamed::Control => NamedKey::Control,
        WinitNamed::Alt => NamedKey::Alt,
        WinitNamed::AltGraph => NamedKey::AltGraph,
        WinitNamed::CapsLock => NamedKey::CapsLock,
        WinitNamed::Enter => NamedKey::Enter,
        WinitNamed::Backspace => NamedKey::Backspace,
        WinitNamed::Tab => NamedKey::Tab,
        WinitNamed::Escape => NamedKey::Escape,
        WinitNamed::ArrowDown => NamedKey::ArrowDown,
        WinitNamed::ArrowUp => NamedKey::ArrowUp,
        WinitNamed::ArrowLeft => NamedKey::ArrowLeft,
        WinitNamed::ArrowRight => NamedKey::ArrowRight,
        WinitNamed::Delete => NamedKey::Delete,
        WinitNamed::Home => NamedKey::Home,
        WinitNamed::End => NamedKey::End,
        WinitNamed::PageUp => NamedKey::PageUp,
        WinitNamed::PageDown => NamedKey::PageDown,
        _ => return None,
    })
}

fn code_of(event: &KeyEvent) -> Option<Code> {
    code_from_physical(event.physical_key)
}

fn code_from_physical(physical_key: PhysicalKey) -> Option<Code> {
    let PhysicalKey::Code(code) = physical_key else {
        return None;
    };
    Some(match code {
        KeyCode::SuperLeft => Code::MetaLeft,
        KeyCode::SuperRight => Code::MetaRight,
        KeyCode::Meta => Code::MetaLeft,
        KeyCode::ShiftLeft => Code::ShiftLeft,
        KeyCode::ShiftRight => Code::ShiftRight,
        KeyCode::ControlLeft => Code::ControlLeft,
        KeyCode::ControlRight => Code::ControlRight,
        KeyCode::AltLeft => Code::AltLeft,
        KeyCode::AltRight => Code::AltRight,
        KeyCode::CapsLock => Code::CapsLock,
        KeyCode::KeyA => Code::KeyA,
        KeyCode::KeyB => Code::KeyB,
        KeyCode::KeyC => Code::KeyC,
        KeyCode::KeyD => Code::KeyD,
        KeyCode::KeyE => Code::KeyE,
        KeyCode::KeyF => Code::KeyF,
        KeyCode::KeyG => Code::KeyG,
        KeyCode::KeyH => Code::KeyH,
        KeyCode::KeyI => Code::KeyI,
        KeyCode::KeyJ => Code::KeyJ,
        KeyCode::KeyK => Code::KeyK,
        KeyCode::KeyL => Code::KeyL,
        KeyCode::KeyM => Code::KeyM,
        KeyCode::KeyN => Code::KeyN,
        KeyCode::KeyO => Code::KeyO,
        KeyCode::KeyP => Code::KeyP,
        KeyCode::KeyQ => Code::KeyQ,
        KeyCode::KeyR => Code::KeyR,
        KeyCode::KeyS => Code::KeyS,
        KeyCode::KeyT => Code::KeyT,
        KeyCode::KeyU => Code::KeyU,
        KeyCode::KeyV => Code::KeyV,
        KeyCode::KeyW => Code::KeyW,
        KeyCode::KeyX => Code::KeyX,
        KeyCode::KeyY => Code::KeyY,
        KeyCode::KeyZ => Code::KeyZ,
        KeyCode::Digit0 => Code::Digit0,
        KeyCode::Digit1 => Code::Digit1,
        KeyCode::Digit2 => Code::Digit2,
        KeyCode::Digit3 => Code::Digit3,
        KeyCode::Digit4 => Code::Digit4,
        KeyCode::Digit5 => Code::Digit5,
        KeyCode::Digit6 => Code::Digit6,
        KeyCode::Digit7 => Code::Digit7,
        KeyCode::Digit8 => Code::Digit8,
        KeyCode::Digit9 => Code::Digit9,
        KeyCode::Enter => Code::Enter,
        KeyCode::Backspace => Code::Backspace,
        KeyCode::Space => Code::Space,
        KeyCode::Tab => Code::Tab,
        KeyCode::Escape => Code::Escape,
        KeyCode::ArrowUp => Code::ArrowUp,
        KeyCode::ArrowDown => Code::ArrowDown,
        KeyCode::ArrowLeft => Code::ArrowLeft,
        KeyCode::ArrowRight => Code::ArrowRight,
        KeyCode::Delete => Code::Delete,
        KeyCode::Home => Code::Home,
        KeyCode::End => Code::End,
        KeyCode::PageUp => Code::PageUp,
        KeyCode::PageDown => Code::PageDown,
        KeyCode::Minus => Code::Minus,
        KeyCode::Equal => Code::Equal,
        KeyCode::BracketLeft => Code::BracketLeft,
        KeyCode::BracketRight => Code::BracketRight,
        KeyCode::Backslash => Code::Backslash,
        KeyCode::Semicolon => Code::Semicolon,
        KeyCode::Quote => Code::Quote,
        KeyCode::Comma => Code::Comma,
        KeyCode::Period => Code::Period,
        KeyCode::Slash => Code::Slash,
        KeyCode::Backquote => Code::Backquote,
        _ => return None,
    })
}
