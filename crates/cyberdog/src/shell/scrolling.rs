//! Script-free pages have no website wheel handlers to cancel scrolling. Send
//! their wheel delta straight to Servo's hit-tested compositor scroll path.
//! Live pages retain DOM wheel dispatch and preventDefault semantics.

pub(crate) fn dispatch(view: &servo::WebView, event: servo::InputEvent, javascript_enabled: bool) {
    if !javascript_enabled {
        if let servo::InputEvent::Wheel(wheel) = event {
            // This is the same conversion Servo applies after DOM wheel dispatch.
            let delta = servo::DeviceVector2D::new(-wheel.delta.x as f32, -wheel.delta.y as f32);
            view.notify_scroll_event(servo::Scroll::Delta(delta.into()), wheel.point);
            return;
        }
    }
    view.notify_input_event(event);
}
