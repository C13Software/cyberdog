//! CyberDog browser core.
//!
//! Fetches documents and form responses, runs FixScript cleanup, and owns tab
//! history and policy. The explicit JavaScript API uses a temporary context.
//! The desktop's optional live Servo view stays outside this crate.

mod activity;
mod agent;
mod agent_api;
mod agent_activity;
mod bookmarks;
mod browser;
mod dom;
mod download;
mod engine;
mod error;
mod ffi;
mod form_fill;
mod forms;
pub mod interaction_js;
mod javascript_sites;
mod js;
mod net;
mod page;
mod policy;
mod privacy;
mod render;
mod script_store;
mod scripts;
mod settings;
mod upstream;

pub use activity::PageActivity;
pub use agent::{AgentHandler, AgentReply, AgentRequest, AgentTask};
pub use agent_api::{AgentApiAction, AgentApiHandler, AgentApiResult, AgentApiState};
pub use agent_activity::{activity_now_ms, activity_site, default_activity_directory, read_recent_activity, AgentActivityEntry, AgentActivityLog, AgentActivitySnapshot};
pub use bookmarks::Bookmark;
pub use browser::{default_profile, BlockState, Browser, Listener, TabEntry, Tabs};
pub use download::{DownloadProgress, DownloadSnapshot};
pub use engine::rewrite_html;
pub use error::Error;
pub use form_fill::{FormFill, FormFillHandler, FormFillResult, FormFillTask};
pub use forms::FormSubmission;
pub use javascript_sites::JavascriptSiteRule;
pub use page::{Block, Event, Inline, LinkSnap, LiveAction, Page, Snapshot};
pub use privacy::PrivacyMetrics;
pub use render::{ReadableRenderer, Renderer};
pub use script_store::ScriptSource;
pub use scripts::ScriptInfo;
pub use settings::SearchEngine;
pub use settings::{
    BrowserOptions, ClearData, ClearDataHandler, ClearDataResult, ClearDataTask, SettingsSnapshot,
};
