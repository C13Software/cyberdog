//! The Mac menu bar. Other targets keep the system menu the window manager provides.

use std::sync::mpsc::Sender;

use cyberdog_core::Browser;
use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{AboutMetadataBuilder, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};

use super::chrome::Chrome;
use super::Cmd;

pub(crate) struct MacMenu {
    _bar: Menu,
    _subs: Vec<Submenu>,
    _items: Vec<MenuItem>,
    _predefined: Vec<PredefinedMenuItem>,
}

pub(crate) fn install() -> Option<MacMenu> {
    #[cfg(target_os = "macos")]
    {
        Some(install_mac())
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
fn install_mac() -> MacMenu {
    let bar = Menu::new();
    let app = Submenu::new("CyberDog", true);
    let file = Submenu::new("File", true);
    let view = Submenu::new("View", true);
    let history = Submenu::new("History", true);
    let bookmarks = Submenu::new("Bookmarks", true);
    let window = Submenu::new("Window", true);

    let about = PredefinedMenuItem::about(
        Some("About CyberDog"),
        Some(
            AboutMetadataBuilder::new()
                .name(Some("CyberDog"))
                .version(Some(env!("CARGO_PKG_VERSION")))
                .comments(Some(
                    "A small browser that fixes pages with FixScript.",
                ))
                .license(Some("MIT"))
                .build(),
        ),
    );
    let settings = item("settings", "Settings…", accel(Code::Comma, Modifiers::SUPER));
    let hide = PredefinedMenuItem::hide(None);
    let hide_others = PredefinedMenuItem::hide_others(None);
    let show_all = PredefinedMenuItem::show_all(None);
    let quit = PredefinedMenuItem::quit(None);
    let sep = || PredefinedMenuItem::separator();
    let s1 = sep();
    let s2 = sep();
    let s3 = sep();

    app.append_items(&[
        &about,
        &s1,
        &settings,
        &s2,
        &hide,
        &hide_others,
        &show_all,
        &s3,
        &quit,
    ])
    .expect("app menu");

    let close = PredefinedMenuItem::close_window(None);
    file.append(&close).expect("file menu");

    let reload = item("reload", "Reload", accel(Code::KeyR, Modifiers::SUPER));
    let stop = item("stop", "Stop", accel(Code::Period, Modifiers::SUPER));
    let focus = item("focus", "Open Location", accel(Code::KeyL, Modifiers::SUPER));
    let s4 = sep();
    view.append_items(&[&reload, &stop, &s4, &focus])
        .expect("view menu");

    let back = item("back", "Back", accel(Code::BracketLeft, Modifiers::SUPER));
    let forward = item("forward", "Forward", accel(Code::BracketRight, Modifiers::SUPER));
    history
        .append_items(&[&back, &forward])
        .expect("history menu");

    let bookmark = item(
        "bookmark-this",
        "Bookmark This Page",
        accel(Code::KeyD, Modifiers::SUPER),
    );
    let show_bookmarks = item(
        "bookmarks",
        "Show Bookmarks",
        accel(Code::KeyB, Modifiers::SUPER | Modifiers::ALT),
    );
    let s5 = sep();
    bookmarks
        .append_items(&[&bookmark, &s5, &show_bookmarks])
        .expect("bookmarks menu");

    let minimize = PredefinedMenuItem::minimize(None);
    let zoom = PredefinedMenuItem::maximize(None);
    window
        .append_items(&[&minimize, &zoom])
        .expect("window menu");

    bar.append_items(&[&app, &file, &view, &history, &bookmarks, &window])
        .expect("menu bar");
    bar.init_for_nsapp();

    MacMenu {
        _bar: bar,
        _subs: vec![app, file, view, history, bookmarks, window],
        _items: vec![settings, reload, stop, focus, back, forward, bookmark, show_bookmarks],
        _predefined: vec![
            about, s1, s2, hide, hide_others, show_all, s3, quit, close, s4, s5, minimize, zoom,
        ],
    }
}

#[cfg(target_os = "macos")]
fn item(id: &str, text: &str, accelerator: Option<Accelerator>) -> MenuItem {
    MenuItem::with_id(id, text, true, accelerator)
}

#[cfg(target_os = "macos")]
fn accel(code: Code, mods: Modifiers) -> Option<Accelerator> {
    Some(Accelerator::new(Some(mods), code))
}

pub(crate) fn poll(browser: &Browser, cmds: &Sender<Cmd>, chrome: &mut Chrome, close: &mut bool) {
    while let Ok(event) = MenuEvent::receiver().try_recv() {
        match event.id.as_ref() {
            "back" => {
                let _ = cmds.send(Cmd::Back);
            }
            "forward" => {
                let _ = cmds.send(Cmd::Forward);
            }
            "reload" => {
                let _ = cmds.send(Cmd::Reload);
            }
            "stop" => {
                let _ = cmds.send(Cmd::Stop);
            }
            "focus" => chrome.focus_address = true,
            "settings" => chrome.show_settings = true,
            "bookmarks" => chrome.show_bookmarks = true,
            "bookmark-this" => {
                if let Some(page) = browser.page() {
                    let _ = browser.toggle_bookmark(&page.url, &page.title);
                }
            }
            "close" => *close = true,
            _ => {}
        }
    }
}
