//! Native macOS menus and their application commands.
use super::{chrome::Chrome, Cmd};
use cyberdog_core::Browser;
#[cfg(target_os = "macos")]
use muda::accelerator::{Accelerator, Code, Modifiers};
#[cfg(target_os = "macos")]
use muda::AboutMetadataBuilder;
use muda::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use std::sync::mpsc::Sender;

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
    let edit = Submenu::new("Edit", true);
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
                .build(),
        ),
    );
    let settings = item("settings", "Settings…", Code::Comma, Modifiers::SUPER);
    let hide = PredefinedMenuItem::hide(None);
    let hide_others = PredefinedMenuItem::hide_others(None);
    let show_all = PredefinedMenuItem::show_all(None);
    let quit = PredefinedMenuItem::quit(None);
    let s1 = PredefinedMenuItem::separator();
    let s2 = PredefinedMenuItem::separator();
    let s3 = PredefinedMenuItem::separator();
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
    let new_tab = item("new-tab", "New Tab", Code::KeyT, Modifiers::SUPER);
    let close_tab = item("close", "Close Tab", Code::KeyW, Modifiers::SUPER);
    let close_window = item(
        "close-window",
        "Close Window",
        Code::KeyW,
        Modifiers::SUPER | Modifiers::SHIFT,
    );
    file.append_items(&[&new_tab, &close_tab, &close_window])
        .expect("file menu");
    // The window renders egui/Servo rather than Cocoa text views. Native edit
    // selectors have no responder, so deliver these actions through our host.
    let undo = item("edit-undo", "Undo", Code::KeyZ, Modifiers::SUPER);
    let redo = item(
        "edit-redo",
        "Redo",
        Code::KeyZ,
        Modifiers::SUPER | Modifiers::SHIFT,
    );
    let cut = item("edit-cut", "Cut", Code::KeyX, Modifiers::SUPER);
    let copy = item("edit-copy", "Copy", Code::KeyC, Modifiers::SUPER);
    let paste = item("edit-paste", "Paste", Code::KeyV, Modifiers::SUPER);
    let select_all = item(
        "edit-select-all",
        "Select All",
        Code::KeyA,
        Modifiers::SUPER,
    );
    let s4 = PredefinedMenuItem::separator();
    edit.append_items(&[&undo, &redo, &s4, &cut, &copy, &paste, &select_all])
        .expect("edit menu");
    let reload = item("reload", "Reload Page", Code::KeyR, Modifiers::SUPER);
    let stop = item("stop", "Stop Loading", Code::Period, Modifiers::SUPER);
    let focus = item("focus", "Open Location…", Code::KeyL, Modifiers::SUPER);
    let find = item("find", "Find in Page…", Code::KeyF, Modifiers::SUPER);
    view.append_items(&[&reload, &stop, &focus, &find])
        .expect("view menu");
    let back = item("back", "Back", Code::BracketLeft, Modifiers::SUPER);
    let forward = item("forward", "Forward", Code::BracketRight, Modifiers::SUPER);
    history
        .append_items(&[&back, &forward])
        .expect("history menu");
    let bookmark = item(
        "bookmark-this",
        "Bookmark This Page",
        Code::KeyD,
        Modifiers::SUPER,
    );
    let show_bookmarks = item(
        "bookmarks",
        "Manage Bookmarks…",
        Code::KeyB,
        Modifiers::SUPER | Modifiers::ALT,
    );
    bookmarks
        .append_items(&[&bookmark, &show_bookmarks])
        .expect("bookmarks menu");
    let minimize = PredefinedMenuItem::minimize(None);
    let zoom = PredefinedMenuItem::maximize(None);
    let previous = item(
        "previous-tab",
        "Show Previous Tab",
        Code::BracketLeft,
        Modifiers::SUPER | Modifiers::SHIFT,
    );
    let next = item(
        "next-tab",
        "Show Next Tab",
        Code::BracketRight,
        Modifiers::SUPER | Modifiers::SHIFT,
    );
    window
        .append_items(&[&minimize, &zoom, &previous, &next])
        .expect("window menu");
    bar.append_items(&[&app, &file, &edit, &view, &history, &bookmarks, &window])
        .expect("menu bar");
    bar.init_for_nsapp();
    MacMenu {
        _bar: bar,
        _subs: vec![app, file, edit, view, history, bookmarks, window],
        _items: vec![
            settings,
            new_tab,
            close_tab,
            close_window,
            reload,
            stop,
            focus,
            find,
            back,
            forward,
            bookmark,
            show_bookmarks,
            previous,
            next,
            undo,
            redo,
            cut,
            copy,
            paste,
            select_all,
        ],
        _predefined: vec![
            about,
            hide,
            hide_others,
            show_all,
            quit,
            s1,
            s2,
            s3,
            s4,
            minimize,
            zoom,
        ],
    }
}
#[cfg(target_os = "macos")]
fn item(id: &str, text: &str, code: Code, modifiers: Modifiers) -> MenuItem {
    MenuItem::with_id(
        id,
        text,
        true,
        Some(Accelerator::new(Some(modifiers), code)),
    )
}

pub(crate) fn dispatch(id: &str, browser: &Browser, cmds: &Sender<Cmd>, chrome: &mut Chrome) {
    let tab = browser.active_tab_id();
    let command = match id {
        "new-tab" => Some(Cmd::NewTab),
        "close" => Some(Cmd::CloseTab(tab)),
        "back" => Some(Cmd::Back(tab)),
        "forward" => Some(Cmd::Forward(tab)),
        "reload" => Some(Cmd::Reload(tab)),
        "stop" => Some(Cmd::Stop(tab)),
        "bookmarks" => Some(Cmd::OpenBookmarks),
        "settings" => Some(Cmd::OpenSettings),
        "find" => Some(Cmd::OpenFind),
        "focus" => {
            chrome.focus_address = true;
            None
        }
        "previous-tab" | "next-tab" => {
            let tabs = browser.tabs();
            let count = tabs.entries.len();
            let index = if id == "next-tab" {
                (tabs.index + 1) % count
            } else {
                (tabs.index + count - 1) % count
            };
            Some(Cmd::SelectTab(tabs.entries[index].id))
        }
        "bookmark-this" => {
            let tabs = browser.tabs();
            if let Some(page) = tabs.entries.get(tabs.index) {
                if let Err(err) = browser.toggle_bookmark(&page.url, &page.title) {
                    chrome.set_status(err.to_string());
                }
            }
            None
        }
        _ => None,
    };
    if let Some(command) = command {
        let _ = cmds.send(command);
    }
}
