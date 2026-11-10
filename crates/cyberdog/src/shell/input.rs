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

pub(crate) fn wheel(
    delta: MouseScrollDelta,
    cursor: PhysicalPosition<f64>,
    page: RectPoints,
    scale: f64,
    modifiers: Modifiers,
) -> Option<InputEvent> {
    let point = page_point(cursor, page, scale)?;
    let (x, y, mode) = match delta {
        MouseScrollDelta::LineDelta(dx, dy) => ((dx as f64) * 76.0, (dy as f64) * 76.0, WheelMode::DeltaLine),
        MouseScrollDelta::PixelDelta(delta) => (delta.x, delta.y, WheelMode::DeltaPixel),
    };
    Some(InputEvent::Wheel(WheelEvent::new(
        WheelDelta {
            x,
            y,
            z: 0.0,
            mode,
        },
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
    Some(InputEvent::MouseButton(MouseButtonEvent::new(
        action, button, point,
    )))
}

pub(crate) fn key(event: &KeyEvent, modifiers: Modifiers) -> Option<InputEvent> {
    let state = match event.state {
        ElementState::Pressed => KeyState::Down,
        ElementState::Released => KeyState::Up,
    };
    let code = code_of(event)?;
    let key = match &event.logical_key {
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

fn page_point(cursor: PhysicalPosition<f64>, page: RectPoints, scale: f64) -> Option<WebViewPoint> {
    if page.width <= 0.0 || page.height <= 0.0 {
        return None;
    }
    let scale = scale as f32;
    let cursor_x = cursor.x as f32;
    let cursor_y = cursor.y as f32;
    let left = page.left * scale;
    let top = page.top * scale;
    let right = left + page.width * scale;
    let bottom = top + page.height * scale;
    if cursor_x < left || cursor_y < top || cursor_x >= right || cursor_y >= bottom {
        return None;
    }
    Some(DevicePoint::new(cursor_x - left, cursor_y - top).into())
}

fn named_of(key: &WinitNamed) -> Option<NamedKey> {
    Some(match key {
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
    let PhysicalKey::Code(code) = event.physical_key else {
        return None;
    };
    Some(match code {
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
