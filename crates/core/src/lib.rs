//! CyberDog browser core.
//!
//! Fix scripts run in the Rust interpreter. JavaScript exists only as a
//! temporary context that is destroyed after it returns. The readable renderer
//! is the default [`Renderer`]; Servo can replace it later without becoming a
//! dependency of this crate.

mod bookmarks;
mod browser;
mod dom;
mod engine;
mod error;
mod ffi;
mod js;
mod net;
mod page;
mod policy;
mod render;
mod scripts;

pub use bookmarks::Bookmark;
pub use browser::{default_profile, BlockState, Browser, Listener, TabEntry, Tabs};
pub use engine::rewrite_html;
pub use error::Error;
pub use page::{Block, Event, Inline, LinkSnap, Page, Snapshot};
pub use render::{ReadableRenderer, Renderer};
pub use scripts::ScriptInfo;
