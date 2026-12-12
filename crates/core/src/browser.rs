use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::bookmarks::{Bookmark, Bookmarks};
use crate::download::{DownloadProgress, DownloadSnapshot};
use crate::engine::{self, welcome_page};
use crate::error::Error;
use crate::js;
use crate::net::{Loader, NetLoader};
use crate::page::{Event, Page, Snapshot};
use crate::policy::{host_input, Policy};
use crate::render::render_document;
use crate::scripts::{parse_user_url, ScriptInfo, ScriptPack};
use cyberdog_blocklist::BlockList;

pub type Listener = Arc<dyn Fn(&Event) + Send + Sync>;

#[derive(Clone, Debug, Serialize)]
pub struct BlockState {
    pub enabled: bool,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub embedded: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct TabEntry {
    pub id: u64,
    pub javascript_enabled: bool,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub url: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Tabs {
    pub active_id: u64,
    pub index: usize,
    pub entries: Vec<TabEntry>,
}

#[derive(Serialize, Deserialize)]
struct SettingsFile {
    blocklist_enabled: bool,
    #[serde(default)]
    options: crate::BrowserOptions,
}

struct Inner {
    profile: PathBuf,
    javascript_sites: Vec<crate::JavascriptSiteRule>,
    options: crate::BrowserOptions,
    script_info: Vec<ScriptInfo>,
    policy: Policy,
    bookmarks: Bookmarks,
    tabs: Vec<Tab>,
    active: usize,
    next_tab: u64,
    js_draft: String,
}

struct Tab {
    id: u64,
    javascript_enabled: bool,
    // Explicit human/agent opt-in is distinct from an automatic host rule.
    javascript_manual: bool,
    activity: Option<(u64, crate::PageActivity)>,
    history: Vec<Arc<Page>>,
    cursor: usize,
    generation: u64,
    stop: Arc<AtomicBool>,
    loading: bool,
    last_error: Option<String>,
    download: Arc<DownloadProgress>,
}

impl Tab {
    fn new(id: u64) -> Self {
        Self {
            id,
            javascript_enabled: false,
            javascript_manual: false,
            activity: None,
            history: vec![Arc::new(welcome_page())],
            cursor: 0,
            generation: 0,
            stop: Arc::new(AtomicBool::new(false)),
            loading: false,
            last_error: None,
            download: Arc::new(DownloadProgress::default()),
        }
    }

    fn cancel(&mut self) {
        self.download.finish();
        self.stop.store(true, Ordering::SeqCst);
        self.generation += 1;
        self.loading = false;
    }
}

impl Inner {
    fn tab(&self, id: u64) -> Result<&Tab, Error> {
        self.tabs
            .iter()
            .find(|tab| tab.id == id)
            .ok_or_else(|| Error::msg("tab not found"))
    }

    fn tab_mut(&mut self, id: u64) -> Result<&mut Tab, Error> {
        self.tabs
            .iter_mut()
            .find(|tab| tab.id == id)
            .ok_or_else(|| Error::msg("tab not found"))
    }
}

/// Work for the script thread. `ScriptPack` holds `RefCell`s, so it stays on
/// that thread. Globals persist for the life of the browser.
enum ScriptJob {
    Shutdown,
    Manage {
        change: crate::script_store::ScriptChange,
        reply: Sender<Result<Vec<ScriptInfo>, Error>>,
    },
    Form {
        submission: crate::FormSubmission,
        policy: Policy,
        loader: Arc<dyn Loader>,
        stop: Arc<AtomicBool>,
        reply: Sender<Result<Page, Error>>,
    },
    Browse {
        url: Url,
        policy: Policy,
        loader: Arc<dyn Loader>,
        stop: Arc<AtomicBool>,
        reply: Sender<Result<Page, Error>>,
    },
    Adjust {
        html: String,
        url: Url,
        policy: Policy,
        loader: Arc<dyn Loader>,
        stop: Arc<AtomicBool>,
        reply: Sender<Result<Page, Error>>,
    },
}

impl ScriptJob {
    fn run(self, pack: &mut ScriptPack) {
        match self {
            Self::Shutdown => {}
            Self::Manage { change, reply } => {
                let result = crate::script_store::apply(&pack.profile, change).map(|()| {
                    *pack = ScriptPack::load(&pack.profile);
                    pack.info()
                });
                let _ = reply.send(result);
            }
            Self::Form {
                submission,
                policy,
                loader,
                stop,
                reply,
            } => {
                let result = (|| {
                    let (fetched, post_result) = loader.submit_form(&submission, &stop, &policy)?;
                    if stop.load(Ordering::SeqCst) {
                        return Err(Error::msg("stopped"));
                    }
                    let mut page = if fetched.textual
                        && crate::net::should_run_scripts(&fetched.content_type, &fetched.body)
                    {
                        engine::adjust_html(
                            &fetched.body,
                            &fetched.url,
                            pack,
                            &policy,
                            &loader,
                            &stop,
                            fetched.status,
                            &fetched.content_type,
                        )?
                    } else {
                        engine::raw_page(&submission.url, fetched, vec![], vec![])
                    };
                    page.requested_url = submission.url;
                    page.post_result = post_result;
                    Ok(page)
                })();
                let _ = reply.send(result);
            }
            Self::Browse {
                url,
                policy,
                loader,
                stop,
                reply,
            } => {
                let _ = reply.send(engine::browse(url, pack, &policy, &loader, &stop));
            }
            Self::Adjust {
                html,
                url,
                policy,
                loader,
                stop,
                reply,
            } => {
                let _ = reply.send(engine::adjust_html(
                    &html,
                    &url,
                    pack,
                    &policy,
                    &loader,
                    &stop,
                    200,
                    "text/html",
                ));
            }
        }
    }
}

enum HistoryMode {
    Push,
    Replace,
}

pub struct Browser {
    inner: Mutex<Inner>,
    loader: Arc<dyn Loader>,
    script_tx: Sender<ScriptJob>,
    script_thread: ThreadId,
    script_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
    shutting_down: AtomicBool,
    shutdown_lock: Mutex<()>,
    shutdown_wait: Condvar,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_listener: AtomicU64,
    renderer_available: AtomicBool,
    form_fill_handler: Mutex<Option<crate::FormFillHandler>>,
    agent_handler: Mutex<Option<crate::AgentHandler>>,
    script_management: Mutex<()>,
    clear_data_handler: Mutex<Option<crate::ClearDataHandler>>,
    agent_api_state: Mutex<crate::AgentApiState>,
    agent_api_handler: Mutex<Option<crate::AgentApiHandler>>,
    agent_activity: Mutex<Option<Arc<crate::AgentActivityLog>>>,
    agent_activity_error: Mutex<Option<String>>,
}

impl Browser {
    pub fn open(profile: &Path) -> Result<Arc<Self>, Error> {
        fs::create_dir_all(profile)?;
        fs::create_dir_all(profile.join("scripts"))?;
        let settings = load_settings(&profile.join("settings.json"));
        let allow = Arc::new(
            load_lines(&profile.join("allowlist"))
                .into_iter()
                .filter_map(|line| host_input(&line))
                .collect(),
        );
        let extra = Arc::new(
            load_lines(&profile.join("blocklist-extra"))
                .into_iter()
                .filter_map(|line| host_input(&line))
                .collect::<HashSet<_>>(),
        );
        let js_draft = fs::read_to_string(profile.join("js-draft.js")).unwrap_or_default();
        let bookmarks = Bookmarks::load(&profile.join("bookmarks.json"))?;
        let javascript_sites = crate::javascript_sites::load(profile)?;
        let (script_tx, script_rx) = mpsc::channel::<ScriptJob>();
        let (ready_tx, ready_rx) = mpsc::channel();
        let profile_for_scripts = profile.to_path_buf();
        let script_handle = std::thread::Builder::new()
            .name("cyberdog-scripts".into())
            .spawn(move || {
                let mut pack = ScriptPack::load(&profile_for_scripts);
                let _ = ready_tx.send(pack.info());
                while let Ok(job) = script_rx.recv() {
                    if matches!(job, ScriptJob::Shutdown) {
                        break;
                    }
                    job.run(&mut pack);
                }
            })
            .map_err(|err| Error::msg(err.to_string()))?;
        let script_thread = script_handle.thread().id();
        let script_info = ready_rx
            .recv()
            .map_err(|_| Error::msg("script thread stopped"))?;
        let inner = Inner {
            profile: profile.to_path_buf(),
            javascript_sites,
            options: if settings.options.validate().is_ok() {
                settings.options
            } else {
                Default::default()
            },
            script_info,
            policy: Policy {
                enabled: settings.blocklist_enabled,
                list: Arc::new(BlockList::embedded().clone()),
                extra,
                allow,
            },
            bookmarks,
            tabs: vec![Tab::new(1)],
            active: 0,
            next_tab: 2,
            js_draft,
        };
        Ok(Arc::new(Self {
            inner: Mutex::new(inner),
            loader: Arc::new(NetLoader::new()?),
            script_tx,
            script_thread,
            script_handle: Mutex::new(Some(script_handle)),
            shutting_down: AtomicBool::new(false),
            shutdown_lock: Mutex::new(()),
            shutdown_wait: Condvar::new(),
            listeners: Mutex::new(Vec::new()),
            next_listener: AtomicU64::new(1),
            renderer_available: AtomicBool::new(false),
            form_fill_handler: Mutex::new(None),
            agent_handler: Mutex::new(None),
            script_management: Mutex::new(()),
            clear_data_handler: Mutex::new(None),
            agent_api_state: Mutex::new(Default::default()),
            agent_api_handler: Mutex::new(None),
            agent_activity: Mutex::new(None),
            agent_activity_error: Mutex::new(None),
        }))
    }

    pub fn request_shutdown(&self) {
        let lock = self.shutdown_lock.lock().unwrap();
        let first = !self.shutting_down.swap(true, Ordering::SeqCst);
        self.shutdown_wait.notify_all();
        drop(lock);
        if first {
            for tab in &mut self.inner.lock().unwrap().tabs {
                tab.cancel();
            }
            self.emit(Event::ShutdownRequested);
        }
    }

    pub fn set_agent_activity(&self, log: Result<Arc<crate::AgentActivityLog>, String>) {
        match log {
            Ok(log) => { *self.agent_activity.lock().unwrap() = Some(log); *self.agent_activity_error.lock().unwrap() = None; }
            Err(error) => { *self.agent_activity_error.lock().unwrap() = Some(error); }
        }
    }
    pub fn agent_activity_log(&self) -> Option<Arc<crate::AgentActivityLog>> { self.agent_activity.lock().unwrap().clone() }
    pub fn agent_activity_context(&self) -> (u64,Option<String>) {
        let inner = self.inner.lock().unwrap();
        let tab = &inner.tabs[inner.active];
        let url = tab.activity.as_ref().filter(|(_,a)|tab.javascript_enabled&&a.javascript_enabled).and_then(|(_,a)|a.live_url.as_deref())
            .or_else(||tab.history.get(tab.cursor).map(|p|p.url.as_str()));
        (tab.id,url.and_then(crate::activity_site))
    }
    pub fn agent_activity(&self, limit: usize) -> crate::AgentActivitySnapshot {
        self.agent_activity_log().map_or_else(||crate::AgentActivitySnapshot {
            error:Some(self.agent_activity_error.lock().unwrap().clone().unwrap_or_else(||"Activity logging is not configured in this host".into())),..Default::default()
        }, |log| log.snapshot(limit))
    }

    pub fn wait_for_shutdown(&self) {
        let mut lock = self.shutdown_lock.lock().unwrap();
        while !self.shutting_down.load(Ordering::SeqCst) {
            lock = self.shutdown_wait.wait(lock).unwrap();
        }
    }

    pub fn active_tab_id(&self) -> u64 {
        let inner = self.inner.lock().unwrap();
        inner.tabs[inner.active].id
    }

    pub fn agent_api_state(&self) -> crate::AgentApiState {
        self.agent_api_state.lock().unwrap().clone()
    }
    pub fn set_agent_api_state(&self, state: crate::AgentApiState) {
        *self.agent_api_state.lock().unwrap() = state;
        self.emit_tabs();
    }
    pub fn set_agent_api_handler(&self, handler: crate::AgentApiHandler) {
        *self.agent_api_handler.lock().unwrap() = Some(handler);
    }
    pub fn control_agent_api(
        &self,
        action: crate::AgentApiAction,
    ) -> Result<crate::AgentApiResult, Error> {
        let handler = self
            .agent_api_handler
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| Error::msg("API controls are not available in this host"))?;
        handler(action)
    }

    /// Live website scripts require the desktop renderer, not the one-shot JS engine.
    pub fn set_renderer_available(&self, available: bool) {
        self.renderer_available.store(available, Ordering::SeqCst);
    }

    pub fn renderer_available(&self) -> bool {
        self.renderer_available.load(Ordering::SeqCst)
    }

    pub fn javascript_enabled_in_tab(&self, id: u64) -> bool {
        self.inner
            .lock()
            .unwrap()
            .tab(id)
            .is_ok_and(|tab| tab.javascript_enabled)
    }

    pub fn javascript_sites(&self) -> Vec<crate::JavascriptSiteRule> {
        self.inner.lock().unwrap().javascript_sites.clone()
    }

    /// Decide permissions for a destination, never inherit an automatic rule
    /// from the previous document. Used before native main-frame fetches too.
    pub fn javascript_allowed_in_tab(&self, id: u64, url: &Url) -> bool {
        let inner = self.inner.lock().unwrap();
        self.renderer_available()
            && matches!(url.scheme(), "http" | "https")
            && !inner.policy.blocks(url)
            && inner.tab(id).is_ok_and(|tab| {
                tab.javascript_manual
                    || crate::javascript_sites::matching(&inner.javascript_sites, url)
                        .is_some_and(|rule| rule.enabled)
            })
    }

    /// Record a refused native form without issuing a GET or replaying its body.
    pub fn reject_live_form_in_tab(&self, id: u64, destination: &str) -> Result<Page, Error> {
        let url = parse_user_url(destination)?;
        let (generation, _, _) = self.begin(id)?;
        let message = "This form was not submitted because the destination is outside this site's automatic JavaScript permission. Add the destination domain in Settings → Browsing, then return to the form and submit again.";
        let html = format!("<!doctype html><title>Form not submitted</title><h1>Form not submitted</h1><p>{message}</p>");
        let mut page = Page::new(
            url.as_str(),
            url.as_str(),
            "Form not submitted",
            &html,
            &html,
            0,
            "text/html",
            false,
            vec![],
            false,
            vec![],
            vec![message.into()],
        );
        page.post_result = true;
        let result = self.commit(id, generation, page, HistoryMode::Push);
        self.finish(id, generation, result)
    }

    pub fn javascript_site_for_url(&self, url: &str) -> Option<crate::JavascriptSiteRule> {
        crate::javascript_sites::matching(
            &self.inner.lock().unwrap().javascript_sites,
            &Url::parse(url).ok()?,
        )
    }

    pub fn javascript_site_in_tab(&self, id: u64) -> Option<crate::JavascriptSiteRule> {
        let inner = self.inner.lock().unwrap();
        let tab = inner.tab(id).ok()?;
        let page = &tab.history[tab.cursor];
        let url = tab
            .activity
            .as_ref()
            .filter(|(_, activity)| tab.javascript_enabled && activity.javascript_enabled)
            .and_then(|(_, activity)| activity.live_url.as_deref())
            .unwrap_or(&page.url);
        crate::javascript_sites::matching(&inner.javascript_sites, &Url::parse(url).ok()?)
    }

    pub fn save_javascript_site(
        &self,
        mut rule: crate::JavascriptSiteRule,
    ) -> Result<Vec<crate::JavascriptSiteRule>, Error> {
        rule.host = crate::javascript_sites::normalize_host(&rule.host)?;
        let rules = {
            let mut inner = self.inner.lock().unwrap();
            let mut rules = inner.javascript_sites.clone();
            rules.retain(|saved| saved.host != rule.host);
            rules.push(rule);
            rules.sort_by(|a, b| a.host.cmp(&b.host));
            crate::javascript_sites::save(&inner.profile, &rules)?;
            inner.javascript_sites = rules.clone();
            rules
        };
        self.emit_tabs();
        Ok(rules)
    }

    pub fn delete_javascript_site(
        &self,
        host: &str,
    ) -> Result<Vec<crate::JavascriptSiteRule>, Error> {
        let host = crate::javascript_sites::normalize_host(host)?;
        let rules = {
            let mut inner = self.inner.lock().unwrap();
            let mut rules = inner.javascript_sites.clone();
            rules.retain(|saved| saved.host != host);
            if rules.len() == inner.javascript_sites.len() {
                return Err(Error::msg("JavaScript site rule not found"));
            }
            crate::javascript_sites::save(&inner.profile, &rules)?;
            inner.javascript_sites = rules.clone();
            rules
        };
        self.emit_tabs();
        Ok(rules)
    }

    /// Session preference; enabled site rules take precedence on matching pages.
    pub fn set_javascript_in_tab(&self, id: u64, enabled: bool) -> Result<(), Error> {
        if !enabled && self.javascript_enabled_in_tab(id) {
            if let Some(rule) = self.javascript_site_in_tab(id).filter(|rule| rule.enabled) {
                return Err(Error::msg(format!("JavaScript is required by the {} site rule. Disable or remove it in Settings → Browsing first.", rule.host)));
            }
        }
        {
            let mut inner = self.inner.lock().unwrap();
            let tab = inner.tab_mut(id)?;
            if enabled && !self.renderer_available() {
                return Err(Error::msg("Live JavaScript requires the desktop renderer"));
            }
            if tab.javascript_enabled == enabled && tab.javascript_manual == enabled {
                return Ok(());
            }
            tab.javascript_manual = enabled;
            tab.javascript_enabled = enabled;
            tab.activity = None;
        }
        self.emit_tabs();
        Ok(())
    }

    pub fn document_is_current_in_tab(&self, id: u64, generation: u64) -> bool {
        self.inner
            .lock()
            .unwrap()
            .tab(id)
            .is_ok_and(|tab| !tab.loading && tab.generation == generation)
    }

    pub fn set_form_fill_handler(&self, handler: Option<crate::FormFillHandler>) {
        *self.form_fill_handler.lock().unwrap() = handler;
    }

    pub fn set_agent_handler(&self, handler: Option<crate::AgentHandler>) {
        *self.agent_handler.lock().unwrap() = handler;
    }

    pub fn agent_request(&self, request: crate::AgentRequest) -> Result<crate::AgentReply, Error> {
        request.validate()?;
        let handler =
            self.agent_handler.lock().unwrap().clone().ok_or_else(|| {
                Error::msg("Live actions require the desktop or --headless renderer")
            })?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let (reply, receive) = mpsc::sync_channel(1);
        handler(crate::AgentTask {
            tab_id: self.active_tab_id(),
            request,
            cancelled: cancelled.clone(),
            reply,
        });
        let result = receive.recv_timeout(std::time::Duration::from_secs(20));
        cancelled.store(true, Ordering::SeqCst);
        match result {
            Ok(result) => result.map_err(Error::msg),
            Err(_) => Err(Error::msg(
                "Renderer action timed out or closed; observe again before retrying",
            )),
        }
    }

    /// Wait for real renderer input processing, never publish field text to /ws.
    pub fn fill_form_in_tab(
        &self,
        id: u64,
        fill: crate::FormFill,
    ) -> Result<crate::FormFillResult, Error> {
        fill.validate()?;
        {
            let inner = self.inner.lock().unwrap();
            let tab = inner.tab(id)?;
            if tab.loading || tab.generation != fill.generation {
                return Err(Error::msg("Document changed or is still loading"));
            }
        }
        let handler = self
            .form_fill_handler
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| Error::msg("Form typing requires the desktop renderer"))?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let (reply, receive) = mpsc::sync_channel(1);
        handler(crate::FormFillTask {
            tab_id: id,
            fill,
            cancelled: cancelled.clone(),
            reply,
        });
        let result = receive.recv_timeout(std::time::Duration::from_secs(15));
        cancelled.store(true, Ordering::SeqCst);
        match result {
            Ok(result) => result.map_err(Error::msg),
            Err(_) => Err(Error::msg(
                "Form typing timed out or the renderer closed; partially entered text may remain",
            )),
        }
    }

    /// Queue native history/reload work on the desktop's event thread.
    pub fn request_live_action(&self, id: u64, action: crate::LiveAction) -> Result<(), Error> {
        if !self.renderer_available() || !self.javascript_enabled_in_tab(id) {
            return Err(Error::msg("This tab has no live JavaScript session"));
        }
        self.emit(Event::LiveAction { tab_id: id, action });
        Ok(())
    }

    /// Publish measured renderer data without triggering another render/event cycle.
    pub fn set_activity_in_tab(&self, id: u64, activity: crate::PageActivity) {
        if let Ok(tab) = self.inner.lock().unwrap().tab_mut(id) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            tab.activity = Some((now, activity));
        }
    }

    pub fn activity_in_tab(&self, id: u64) -> Option<(u64, crate::PageActivity)> {
        self.inner.lock().unwrap().tab(id).ok()?.activity.clone()
    }

    pub fn download_in_tab(&self, id: u64) -> DownloadSnapshot {
        self.inner
            .lock()
            .unwrap()
            .tab(id)
            .map(|tab| tab.download.snapshot())
            .unwrap_or_default()
    }

    /// Creates and selects a tab. Tab IDs are never reused during a session.
    pub fn new_tab(&self) -> u64 {
        let id = {
            let mut inner = self.inner.lock().unwrap();
            let id = inner.next_tab;
            inner.next_tab += 1;
            inner.tabs.push(Tab::new(id));
            inner.active = inner.tabs.len() - 1;
            id
        };
        self.emit_tabs();
        id
    }

    pub fn select_tab(&self, id: u64) -> Result<(), Error> {
        {
            let mut inner = self.inner.lock().unwrap();
            inner.active = inner
                .tabs
                .iter()
                .position(|tab| tab.id == id)
                .ok_or_else(|| Error::msg("tab not found"))?;
        }
        self.emit_tabs();
        Ok(())
    }

    /// Closing the final tab creates a new welcome tab instead of an empty session.
    pub fn close_tab(&self, id: u64) -> Result<(), Error> {
        {
            let mut inner = self.inner.lock().unwrap();
            let index = inner
                .tabs
                .iter()
                .position(|tab| tab.id == id)
                .ok_or_else(|| Error::msg("tab not found"))?;
            inner.tabs[index].cancel();
            inner.tabs.remove(index);
            if inner.tabs.is_empty() {
                let next = inner.next_tab;
                inner.next_tab += 1;
                inner.tabs.push(Tab::new(next));
                inner.active = 0;
            } else if index < inner.active {
                inner.active -= 1;
            } else if inner.active >= inner.tabs.len() {
                inner.active = inner.tabs.len() - 1;
            }
        }
        self.emit_tabs();
        Ok(())
    }

    pub fn navigate(&self, raw: &str) -> Result<Page, Error> {
        self.navigate_in_tab(self.active_tab_id(), raw)
    }

    pub fn resolve_address_input(&self, input: &str) -> Result<String, Error> {
        self.inner
            .lock()
            .unwrap()
            .options
            .search_engine
            .resolve(input)
    }

    pub fn navigate_in_tab(&self, id: u64, raw: &str) -> Result<Page, Error> {
        self.go(id, raw, HistoryMode::Push)
    }

    /// Submit against the originating document generation, then clean the
    /// response and push it into the same tab's history.
    pub fn submit_form_in_tab(
        &self,
        id: u64,
        expected_generation: u64,
        submission: crate::FormSubmission,
    ) -> Result<Page, Error> {
        submission.validate()?;
        let (generation, stop, policy) = self.begin_if_current(id, Some(expected_generation))?;
        let progress = Arc::new(DownloadProgress::new(true));
        {
            let mut inner = self.inner.lock().unwrap();
            let tab = inner.tab_mut(id)?;
            if tab.generation != generation {
                return Err(Error::msg("superseded"));
            }
            tab.download = progress.clone();
        }
        let (reply, receive) = mpsc::channel();
        let result = self
            .send_job(ScriptJob::Form {
                submission,
                policy,
                stop,
                loader: self
                    .loader
                    .for_navigation(progress.clone())
                    .unwrap_or_else(|| self.loader.clone()),
                reply,
            })
            .and_then(|_| {
                receive
                    .recv()
                    .map_err(|_| Error::msg("script thread stopped"))?
            })
            .and_then(|page| self.commit(id, generation, page, HistoryMode::Push));
        progress.finish();
        self.finish(id, generation, result)
    }

    pub fn reload(&self) -> Result<Page, Error> {
        self.reload_in_tab(self.active_tab_id())
    }

    pub fn reload_in_tab(&self, id: u64) -> Result<Page, Error> {
        let page = self
            .page_in_tab(id)
            .ok_or_else(|| Error::msg("tab not found"))?;
        if page.post_result {
            return Err(Error::msg("This page is a POST result. Submit the form again to refresh it without losing its fields."));
        }
        let url = page.url;
        self.go(id, &url, HistoryMode::Replace)
    }

    pub fn preview(&self, raw: &str) -> Result<Page, Error> {
        let url = parse_user_url(raw)?;
        let policy = self.inner.lock().unwrap().policy.clone();
        // A filter request must never share cancellation with a browser tab.
        self.browse_with_scripts(url, policy, Arc::new(AtomicBool::new(false)), None)
    }

    pub fn back(&self) -> Result<Page, Error> {
        self.back_in_tab(self.active_tab_id())
    }

    pub fn back_in_tab(&self, id: u64) -> Result<Page, Error> {
        self.move_history(id, false)
    }

    pub fn forward(&self) -> Result<Page, Error> {
        self.forward_in_tab(self.active_tab_id())
    }

    pub fn forward_in_tab(&self, id: u64) -> Result<Page, Error> {
        self.move_history(id, true)
    }

    fn move_history(&self, id: u64, forward: bool) -> Result<Page, Error> {
        let page = {
            let mut inner = self.inner.lock().unwrap();
            let rules = inner.javascript_sites.clone();
            let tab = inner.tab_mut(id)?;
            if forward {
                if tab.cursor + 1 >= tab.history.len() {
                    return Err(Error::msg("no next page"));
                }
                tab.cursor += 1;
            } else {
                if tab.cursor == 0 {
                    return Err(Error::msg("no previous page"));
                }
                tab.cursor -= 1;
            }
            // Cached history navigation also supersedes in-flight requests.
            tab.cancel();
            tab.last_error = None;
            tab.download = Arc::new(DownloadProgress::default());
            tab.javascript_enabled = self.renderer_available()
                && !tab.history[tab.cursor].blocked
                && Url::parse(&tab.history[tab.cursor].url)
                    .ok()
                    .is_some_and(|url| {
                        matches!(url.scheme(), "http" | "https")
                            && (tab.javascript_manual
                                || crate::javascript_sites::matching(&rules, &url)
                                    .is_some_and(|rule| rule.enabled))
                    });
            tab.activity = None;
            (*tab.history[tab.cursor]).clone()
        };
        self.emit_page(&page);
        self.emit_tabs();
        Ok(page)
    }

    pub fn stop(&self) {
        self.stop_in_tab(self.active_tab_id());
    }

    pub fn stop_in_tab(&self, id: u64) {
        if let Ok(tab) = self.inner.lock().unwrap().tab_mut(id) {
            tab.cancel();
        }
        self.emit_tabs();
    }

    pub fn reprocess(&self) -> Result<Page, Error> {
        self.reprocess_in_tab(self.active_tab_id())
    }

    pub fn reprocess_in_tab(&self, id: u64) -> Result<Page, Error> {
        let (gen, stop, policy) = self.begin(id)?;
        let result = (|| {
            let page = self
                .page_in_tab(id)
                .ok_or_else(|| Error::msg("tab not found"))?;
            let url = Url::parse(&page.url).map_err(|err| Error::msg(err.to_string()))?;
            self.adjust_with_scripts(page.source_html, url, policy, stop)
                .and_then(|page| self.commit(id, gen, page, HistoryMode::Replace))
        })();
        self.finish(id, gen, result)
    }

    pub fn run_js(&self, source: &str, timeout_ms: u64) -> Result<Page, Error> {
        self.run_js_in_tab(self.active_tab_id(), source, timeout_ms)
    }

    pub fn run_js_in_tab(&self, id: u64, source: &str, timeout_ms: u64) -> Result<Page, Error> {
        let timeout_ms = timeout_ms.clamp(1, 10_000);
        let (gen, _, _) = self.begin(id)?;
        let result = (|| {
            let mut page = self
                .page_in_tab(id)
                .ok_or_else(|| Error::msg("tab not found"))?;
            let updated = js::run_temporary(
                &page.html,
                &page.url,
                source,
                std::time::Duration::from_millis(timeout_ms),
            )
            .map_err(Error::msg)?;
            if let Some(html) = updated {
                let base = Url::parse(&page.url)
                    .unwrap_or_else(|_| Url::parse("https://example.invalid/").unwrap());
                page.blocks = render_document(&html, &base);
                page.html = html;
                page.rewritten = true;
                page.errors
                    .push("temporary JavaScript replaced the page".into());
            }
            self.commit(id, gen, page, HistoryMode::Replace)
        })();
        self.finish(id, gen, result)
    }

    /// Capture both the visible page and its navigation generation atomically.
    /// A delayed DOM inspection must carry this generation back to `begin`.
    pub fn interaction_snapshot_in_tab(&self, id: u64) -> Option<(u64, Page)> {
        let inner = self.inner.lock().unwrap();
        let tab = inner.tab(id).ok()?;
        Some((tab.generation, (**tab.history.get(tab.cursor)?).clone()))
    }

    /// Reserve one user action against the exact page that supplied the clicked
    /// control. Navigation, Stop, history changes, or another action cancel it.
    pub fn begin_interaction_in_tab(
        &self,
        id: u64,
        expected_generation: u64,
        expected: &Page,
    ) -> Result<(u64, Arc<AtomicBool>), Error> {
        let result = {
            let mut inner = self.inner.lock().unwrap();
            let tab = inner.tab_mut(id)?;
            let page = &tab.history[tab.cursor];
            if tab.generation != expected_generation
                || page.url != expected.url
                || page.html != expected.html
                || page.source_html != expected.source_html
            {
                return Err(Error::msg("superseded"));
            }
            tab.cancel();
            tab.stop = Arc::new(AtomicBool::new(false));
            tab.loading = true;
            tab.activity = None;
            tab.last_error = None;
            (tab.generation, tab.stop.clone())
        };
        self.emit_tabs();
        Ok(result)
    }

    /// Commit only static markup. Source scripts are retained as inert source
    /// text for the next explicit action, never as a running JavaScript context.
    pub fn complete_interaction_in_tab(
        &self,
        id: u64,
        generation: u64,
        result: Result<Option<String>, String>,
    ) -> Result<Page, Error> {
        let result = (|| {
            let html = result.map_err(Error::msg)?;
            let mut page = self
                .page_in_tab(id)
                .ok_or_else(|| Error::msg("superseded"))?;
            if let Some(html) = html {
                let html =
                    crate::interaction_js::sanitize_interaction_html(&html).map_err(Error::msg)?;
                let document = scraper::Html::parse_document(&html);
                if let Some(title) = document
                    .select(&scraper::Selector::parse("title").unwrap())
                    .next()
                {
                    page.title = crate::page::collapse(&title.text().collect::<String>());
                }
                let url = Url::parse(&page.url).map_err(|e| Error::msg(e.to_string()))?;
                page.blocks = render_document(&html, &url);
                page.html = html;
                page.rewritten = true;
                if !page
                    .scripts_run
                    .iter()
                    .any(|name| name == "javascript:user-action")
                {
                    page.scripts_run.push("javascript:user-action".into());
                }
            }
            self.commit(id, generation, page, HistoryMode::Replace)
        })();
        self.finish(id, generation, result)
    }

    pub fn page_shared(&self) -> Option<Arc<Page>> {
        let inner = self.inner.lock().unwrap();
        let tab = &inner.tabs[inner.active];
        tab.history.get(tab.cursor).cloned()
    }

    pub fn page_shared_in_tab(&self, id: u64) -> Option<Arc<Page>> {
        let inner = self.inner.lock().unwrap();
        let tab = inner.tab(id).ok()?;
        tab.history.get(tab.cursor).cloned()
    }

    pub fn page_generation_in_tab(&self, id: u64) -> Option<u64> {
        self.inner
            .lock()
            .unwrap()
            .tab(id)
            .ok()
            .map(|tab| tab.generation)
    }

    pub fn page(&self) -> Option<Page> {
        self.page_shared().map(|page| (*page).clone())
    }

    pub fn page_in_tab(&self, id: u64) -> Option<Page> {
        self.page_shared_in_tab(id).map(|page| (*page).clone())
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        self.page_shared().map(|page| page.snapshot())
    }

    pub fn tabs(&self) -> Tabs {
        let inner = self.inner.lock().unwrap();
        Tabs {
            active_id: inner.tabs[inner.active].id,
            index: inner.active,
            entries: inner
                .tabs
                .iter()
                .map(|tab| {
                    let page = &tab.history[tab.cursor];
                    let live = tab
                        .activity
                        .as_ref()
                        .map(|(_, activity)| activity)
                        .filter(|activity| tab.javascript_enabled && activity.javascript_enabled);
                    TabEntry {
                        id: tab.id,
                        javascript_enabled: tab.javascript_enabled,
                        url: live
                            .and_then(|activity| activity.live_url.clone())
                            .unwrap_or_else(|| page.url.clone()),
                        title: live
                            .and_then(|activity| activity.live_title.clone())
                            .unwrap_or_else(|| page.title.clone()),
                        loading: tab.loading || live.is_some_and(|activity| activity.main_loading),
                        can_go_back: live.map_or(tab.cursor > 0, |activity| activity.can_go_back),
                        can_go_forward: live
                            .map_or(tab.cursor + 1 < tab.history.len(), |activity| {
                                activity.can_go_forward
                            }),
                    }
                })
                .collect(),
        }
    }

    pub fn loading(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.tabs[inner.active].loading
    }

    pub fn last_error(&self) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        inner.tabs[inner.active].last_error.clone()
    }

    pub fn last_error_in_tab(&self, id: u64) -> Option<String> {
        self.inner.lock().unwrap().tab(id).ok()?.last_error.clone()
    }

    pub fn is_url_blocked(&self, url: &Url) -> bool {
        self.inner.lock().unwrap().policy.blocks(url)
    }

    pub fn block_state(&self) -> BlockState {
        let inner = self.inner.lock().unwrap();
        BlockState {
            enabled: inner.policy.enabled,
            allow: (*inner.policy.allow).clone(),
            deny: inner.policy.extra.iter().cloned().collect(),
            embedded: inner.policy.list.len(),
        }
    }

    pub fn set_blocklist_enabled(&self, enabled: bool) -> Result<(), Error> {
        let mut inner = self.inner.lock().unwrap();
        inner.policy.enabled = enabled;
        save_settings(&inner)
    }

    pub fn allow_host(&self, host: &str) -> Result<(), Error> {
        let host = host_input(host).ok_or_else(|| Error::msg("not a host"))?;
        let mut inner = self.inner.lock().unwrap();
        let mut allow = (*inner.policy.allow).clone();
        if !allow.iter().any(|item| item == &host) {
            allow.push(host);
        }
        inner.policy.allow = Arc::new(allow);
        save_lines(&inner.profile.join("allowlist"), &inner.policy.allow)
    }

    pub fn unallow_host(&self, host: &str) -> Result<(), Error> {
        let host = host_input(host).ok_or_else(|| Error::msg("not a host"))?;
        let mut inner = self.inner.lock().unwrap();
        let allow: Vec<_> = inner
            .policy
            .allow
            .iter()
            .filter(|item| *item != &host)
            .cloned()
            .collect();
        inner.policy.allow = Arc::new(allow);
        save_lines(&inner.profile.join("allowlist"), &inner.policy.allow)
    }

    pub fn deny_host(&self, host: &str) -> Result<(), Error> {
        let host = host_input(host).ok_or_else(|| Error::msg("not a host"))?;
        let mut inner = self.inner.lock().unwrap();
        let mut extra = (*inner.policy.extra).clone();
        extra.insert(host);
        inner.policy.extra = Arc::new(extra);
        let lines: Vec<_> = inner.policy.extra.iter().cloned().collect();
        save_lines(&inner.profile.join("blocklist-extra"), &lines)
    }

    pub fn undeny_host(&self, host: &str) -> Result<(), Error> {
        let host = host_input(host).ok_or_else(|| Error::msg("not a host"))?;
        let mut inner = self.inner.lock().unwrap();
        let mut extra = (*inner.policy.extra).clone();
        extra.remove(&host);
        inner.policy.extra = Arc::new(extra);
        let lines: Vec<_> = inner.policy.extra.iter().cloned().collect();
        save_lines(&inner.profile.join("blocklist-extra"), &lines)
    }

    pub fn bookmarks(&self, query: &str) -> Vec<Bookmark> {
        self.inner.lock().unwrap().bookmarks.search(query)
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.inner.lock().unwrap().bookmarks.contains_url(url)
    }

    pub fn add_bookmark(&self, title: &str, url: &str, folder: &str) -> Result<Bookmark, Error> {
        self.inner.lock().unwrap().bookmarks.add(title, url, folder)
    }

    pub fn update_bookmark(
        &self,
        id: u64,
        title: &str,
        url: &str,
        folder: &str,
    ) -> Result<Bookmark, Error> {
        self.inner
            .lock()
            .unwrap()
            .bookmarks
            .update(id, title, url, folder)
    }

    pub fn remove_bookmark(&self, id: u64) -> Result<(), Error> {
        self.inner.lock().unwrap().bookmarks.remove(id)
    }

    pub fn toggle_bookmark(&self, url: &str, title: &str) -> Result<bool, Error> {
        let mut inner = self.inner.lock().unwrap();
        if inner.bookmarks.contains_url(url) {
            inner.bookmarks.remove_url(url)?;
            Ok(false)
        } else {
            inner.bookmarks.add(title, url, "")?;
            Ok(true)
        }
    }

    pub fn scripts(&self) -> Vec<ScriptInfo> {
        self.inner.lock().unwrap().script_info.clone()
    }

    pub fn settings(&self) -> crate::SettingsSnapshot {
        let inner = self.inner.lock().unwrap();
        let retained_document_bytes = inner
            .tabs
            .iter()
            .flat_map(|tab| &tab.history)
            .map(|page| page.retained_bytes())
            .sum();
        crate::SettingsSnapshot {
            options: inner.options.clone(),
            renderer_available: self.renderer_available(),
            history_entries: inner.tabs.iter().map(|tab| tab.history.len()).sum(),
            retained_document_bytes,
            current_documents_exceed_budget: retained_document_bytes
                > inner.options.history_budget_mib * 1024 * 1024,
        }
    }

    pub fn update_options(
        &self,
        options: crate::BrowserOptions,
    ) -> Result<crate::SettingsSnapshot, Error> {
        options.validate()?;
        {
            let mut inner = self.inner.lock().unwrap();
            let previous = inner.options.clone();
            inner.options = options;
            if let Err(error) = save_settings(&inner) {
                inner.options = previous;
                return Err(error);
            }
            trim_history(&mut inner);
        }
        self.emit_tabs();
        Ok(self.settings())
    }

    pub fn clear_history(&self) {
        {
            let mut inner = self.inner.lock().unwrap();
            for tab in &mut inner.tabs {
                let page = tab.history.swap_remove(tab.cursor);
                tab.history.clear();
                tab.history.push(page);
                tab.cursor = 0;
            }
        }
        self.emit_tabs();
    }

    pub fn clear_activity_in_tab(&self, id: u64) {
        if let Ok(tab) = self.inner.lock().unwrap().tab_mut(id) {
            tab.activity = None;
        }
    }

    pub fn set_clear_data_handler(&self, handler: Option<crate::ClearDataHandler>) {
        *self.clear_data_handler.lock().unwrap() = handler;
    }

    pub fn clear_data(&self, options: crate::ClearData) -> Result<crate::ClearDataResult, Error> {
        options.validate()?;
        let handler = self.clear_data_handler.lock().unwrap().clone();
        if let Some(handler) = handler {
            let (reply, result) = mpsc::sync_channel(1);
            handler(crate::ClearDataTask {
                options: options.clone(),
                reply,
            });
            let mut result = result
                .recv_timeout(std::time::Duration::from_secs(15))
                .map_err(|_| Error::msg("Data clearing timed out or renderer closed"))?
                .map_err(Error::msg)?;
            if options.history {
                self.clear_history();
                result.history_cleared = true;
            }
            Ok(result)
        } else {
            if options.history {
                self.clear_history();
            }
            Ok(crate::ClearDataResult {
                cache: if options.cache {
                    "not_present"
                } else {
                    "not_requested"
                }
                .into(),
                site_data: if options.site_data {
                    "not_present"
                } else {
                    "not_requested"
                }
                .into(),
                history_cleared: options.history,
                ..Default::default()
            })
        }
    }

    pub fn script_source(&self, name: &str) -> Result<crate::ScriptSource, Error> {
        crate::script_store::source(&self.inner.lock().unwrap().profile, name)
    }

    pub fn save_script(&self, name: &str, source: &str) -> Result<Vec<ScriptInfo>, Error> {
        self.manage_scripts(crate::script_store::ScriptChange::Save {
            name: name.into(),
            source: source.into(),
        })
    }

    pub fn delete_script(&self, name: &str) -> Result<Vec<ScriptInfo>, Error> {
        self.manage_scripts(crate::script_store::ScriptChange::Delete { name: name.into() })
    }

    pub fn set_script_enabled(&self, name: &str, enabled: bool) -> Result<Vec<ScriptInfo>, Error> {
        self.manage_scripts(crate::script_store::ScriptChange::Enable {
            name: name.into(),
            enabled,
        })
    }

    pub fn reload_scripts(&self) -> Result<Vec<ScriptInfo>, Error> {
        self.manage_scripts(crate::script_store::ScriptChange::Reload)
    }

    fn manage_scripts(
        &self,
        change: crate::script_store::ScriptChange,
    ) -> Result<Vec<ScriptInfo>, Error> {
        let _serial = self.script_management.lock().unwrap();
        let (reply, result) = mpsc::channel();
        self.script_tx
            .send(ScriptJob::Manage { change, reply })
            .map_err(|_| Error::msg("script thread stopped"))?;
        let info = result
            .recv()
            .map_err(|_| Error::msg("script thread stopped"))??;
        self.inner.lock().unwrap().script_info = info.clone();
        self.emit(Event::ScriptsChanged);
        Ok(info)
    }

    pub fn js_draft(&self) -> String {
        self.inner.lock().unwrap().js_draft.clone()
    }

    pub fn set_js_draft(&self, source: &str) -> Result<(), Error> {
        let mut inner = self.inner.lock().unwrap();
        inner.js_draft = source.to_string();
        fs::write(inner.profile.join("js-draft.js"), source)?;
        Ok(())
    }

    pub fn add_listener(&self, listener: Listener) -> u64 {
        let id = self.next_listener.fetch_add(1, Ordering::SeqCst);
        self.listeners.lock().unwrap().push((id, listener));
        id
    }

    pub fn remove_listener(&self, id: u64) {
        self.listeners
            .lock()
            .unwrap()
            .retain(|(existing, _)| *existing != id);
    }

    fn go(&self, id: u64, raw: &str, mode: HistoryMode) -> Result<Page, Error> {
        let url = parse_user_url(raw)?;
        let (gen, stop, policy) = self.begin(id)?;
        let progress = {
            let mut inner = self.inner.lock().unwrap();
            let tab = inner.tab_mut(id)?;
            if tab.generation != gen {
                return Err(Error::msg("superseded"));
            }
            tab.download = Arc::new(DownloadProgress::new(true));
            tab.download.clone()
        };
        let automatic = self.renderer_available()
            && !policy.blocks(&url)
            && self
                .javascript_site_for_url(url.as_str())
                .is_some_and(|rule| rule.enabled);
        let result = if automatic {
            // Route straight to Servo. Cleanup must not rewrite reddit.com to
            // old.reddit.com or require a script-free fetch to succeed first.
            let html = "<!doctype html><title>Live JavaScript page</title><h1>Live JavaScript page</h1><p>A saved site rule opens this address in the desktop renderer. The page and snapshot APIs do not expose its live DOM.</p>";
            let mut page = Page::new(url.as_str(), url.as_str(), url.host_str().unwrap_or("Live page"), html, "", 0, "text/html", false, vec![], false, vec![], vec![]);
            page.javascript_required = true;
            Ok(page)
        } else {
            self.browse_with_scripts(url, policy, stop, Some(progress.clone()))
        }
            .inspect(|page| {
                if page.blocked {
                    if let Ok(url) = Url::parse(&page.url) {
                        progress.blocked(&url);
                    }
                }
            })
            .and_then(|page| self.commit(id, gen, page, mode));
        progress.finish();
        self.finish(id, gen, result)
    }

    fn begin(&self, id: u64) -> Result<(u64, Arc<AtomicBool>, Policy), Error> {
        self.begin_if_current(id, None)
    }

    fn begin_if_current(
        &self,
        id: u64,
        expected: Option<u64>,
    ) -> Result<(u64, Arc<AtomicBool>, Policy), Error> {
        let result = {
            let mut inner = self.inner.lock().unwrap();
            let policy = inner.policy.clone();
            let tab = inner.tab_mut(id)?;
            if expected.is_some_and(|generation| generation != tab.generation) {
                return Err(Error::msg("superseded"));
            }
            tab.cancel();
            tab.stop = Arc::new(AtomicBool::new(false));
            tab.loading = true;
            tab.activity = None;
            tab.last_error = None;
            (tab.generation, tab.stop.clone(), policy)
        };
        self.emit_tabs();
        Ok(result)
    }

    fn finish(&self, id: u64, gen: u64, result: Result<Page, Error>) -> Result<Page, Error> {
        let current = {
            let mut inner = self.inner.lock().unwrap();
            match inner.tab_mut(id) {
                Ok(tab) if tab.generation == gen => {
                    tab.loading = false;
                    tab.last_error = result.as_ref().err().map(ToString::to_string);
                    true
                }
                _ => false,
            }
        };
        if !current {
            return Err(Error::msg("superseded"));
        }
        match &result {
            Ok(page) => self.emit_page(page),
            Err(err) => self.emit(Event::Error {
                message: err.to_string(),
            }),
        }
        self.emit_tabs();
        result
    }

    fn browse_with_scripts(
        &self,
        url: Url,
        policy: Policy,
        stop: Arc<AtomicBool>,
        progress: Option<Arc<DownloadProgress>>,
    ) -> Result<Page, Error> {
        let (reply, rx) = mpsc::channel();
        self.send_job(ScriptJob::Browse {
            url,
            policy,
            loader: progress
                .and_then(|progress| self.loader.for_navigation(progress))
                .unwrap_or_else(|| Arc::clone(&self.loader)),
            stop,
            reply,
        })?;
        rx.recv().map_err(|_| Error::msg("script thread stopped"))?
    }

    fn adjust_with_scripts(
        &self,
        html: String,
        url: Url,
        policy: Policy,
        stop: Arc<AtomicBool>,
    ) -> Result<Page, Error> {
        let (reply, rx) = mpsc::channel();
        self.send_job(ScriptJob::Adjust {
            html,
            url,
            policy,
            loader: Arc::clone(&self.loader),
            stop,
            reply,
        })?;
        rx.recv().map_err(|_| Error::msg("script thread stopped"))?
    }

    fn send_job(&self, job: ScriptJob) -> Result<(), Error> {
        if std::thread::current().id() == self.script_thread {
            return Err(Error::msg("script thread cannot re-enter"));
        }
        self.script_tx
            .send(job)
            .map_err(|_| Error::msg("script thread stopped"))
    }

    fn commit(&self, id: u64, gen: u64, page: Page, mode: HistoryMode) -> Result<Page, Error> {
        let mut inner = self.inner.lock().unwrap();
        let automatic = self.renderer_available()
            && !page.blocked
            && Url::parse(&page.url)
                .ok()
                .and_then(|url| crate::javascript_sites::matching(&inner.javascript_sites, &url))
                .is_some_and(|rule| rule.enabled);
        let tab = inner.tab_mut(id).map_err(|_| Error::msg("superseded"))?;
        if tab.generation != gen || tab.stop.load(Ordering::SeqCst) {
            return Err(Error::msg("superseded"));
        }
        tab.javascript_enabled = self.renderer_available()
            && !page.blocked
            && (automatic
                || (tab.javascript_manual
                    && Url::parse(&page.url)
                        .is_ok_and(|url| matches!(url.scheme(), "http" | "https"))));
        match mode {
            HistoryMode::Push => {
                tab.history.truncate(tab.cursor + 1);
                tab.history.push(Arc::new(page.clone()));
                tab.cursor = tab.history.len() - 1;
            }
            HistoryMode::Replace => tab.history[tab.cursor] = Arc::new(page.clone()),
        }
        tab.last_error = None;
        trim_history(&mut inner);
        Ok(page)
    }

    fn emit_tabs(&self) {
        self.emit(Event::TabsChanged {
            active_id: self.active_tab_id(),
        });
    }

    fn emit_page(&self, page: &Page) {
        self.emit(Event::Navigated {
            url: page.url.clone(),
            title: page.title.clone(),
            rewritten: page.rewritten,
        });
    }

    fn emit(&self, event: Event) {
        let listeners: Vec<_> = self
            .listeners
            .lock()
            .unwrap()
            .iter()
            .map(|(_, listener)| listener.clone())
            .collect();
        for listener in listeners {
            listener(&event);
        }
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.script_tx.send(ScriptJob::Shutdown);
        if std::thread::current().id() != self.script_thread {
            if let Some(handle) = self.script_handle.get_mut().unwrap().take() {
                let _ = handle.join();
            }
        }
    }
}

fn trim_history(inner: &mut Inner) {
    fn remove_oldest(tab: &mut Tab) {
        let index = if tab.cursor == 0 { 1 } else { 0 };
        tab.history.remove(index);
        if index < tab.cursor {
            tab.cursor -= 1;
        }
    }
    for tab in &mut inner.tabs {
        while tab.history.len() > inner.options.history_entries_per_tab {
            remove_oldest(tab);
        }
    }
    let budget = inner.options.history_budget_mib * 1024 * 1024;
    loop {
        let sizes: Vec<usize> = inner
            .tabs
            .iter()
            .map(|tab| tab.history.iter().map(|page| page.retained_bytes()).sum())
            .collect();
        if sizes.iter().sum::<usize>() <= budget {
            break;
        }
        let Some(index) = inner
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.history.len() > 1)
            .max_by_key(|(index, _)| sizes[*index])
            .map(|(index, _)| index)
        else {
            break;
        };
        remove_oldest(&mut inner.tabs[index]);
    }
}

pub fn default_profile() -> PathBuf {
    if let Ok(path) = std::env::var("CYBERDOG_PROFILE") {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("cyberdog")
}

fn load_settings(path: &Path) -> SettingsFile {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(SettingsFile {
            blocklist_enabled: true,
            options: Default::default(),
        })
}

fn save_settings(inner: &Inner) -> Result<(), Error> {
    let file = SettingsFile {
        blocklist_enabled: inner.policy.enabled,
        options: inner.options.clone(),
    };
    crate::script_store::atomic_write(
        &inner.profile.join("settings.json"),
        &serde_json::to_vec_pretty(&file)?,
    )
}

fn load_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.to_string())
        .collect()
}

fn save_lines(path: &Path, lines: &[String]) -> Result<(), Error> {
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    fs::write(path, text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{FetchRequest, Fetched};
    use std::sync::mpsc::{Receiver, SyncSender};
    use std::time::Duration;

    static NEXT_PROFILE: AtomicU64 = AtomicU64::new(1);

    struct TestProfile(PathBuf);
    impl Drop for TestProfile {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn temporary_action_commits_only_static_markup_and_keeps_inert_source() {
        let (browser, _profile, _, _) = browser();
        let id = browser.active_tab_id();
        let original = browser
            .navigate_in_tab(id, "https://example.com/action")
            .unwrap();
        let (expected_generation, _) = browser.interaction_snapshot_in_tab(id).unwrap();
        let (generation, stop) = browser
            .begin_interaction_in_tab(id, expected_generation, &original)
            .unwrap();
        assert!(!stop.load(Ordering::SeqCst));
        let updated=browser.complete_interaction_in_tab(id,generation,Ok(Some("<title>Next part</title><script>mustNotRun()</script><p onclick='alsoNo()'>After action</p>".into()))).unwrap();
        assert!(updated.html.contains("After action"));
        assert!(!updated.html.contains("<script"));
        assert!(!updated.html.contains("onclick"));
        assert_eq!(updated.source_html, original.source_html);
        assert_eq!(updated.title, "Next part");
    }

    #[test]
    fn stop_supersedes_a_temporary_action_without_changing_the_page() {
        let (browser, _profile, _, _) = browser();
        let id = browser.active_tab_id();
        let original = browser
            .navigate_in_tab(id, "https://example.com/action-stop")
            .unwrap();
        let (expected_generation, _) = browser.interaction_snapshot_in_tab(id).unwrap();
        let (generation, stop) = browser
            .begin_interaction_in_tab(id, expected_generation, &original)
            .unwrap();
        browser.stop_in_tab(id);
        assert!(stop.load(Ordering::SeqCst));
        let error = browser
            .complete_interaction_in_tab(id, generation, Ok(Some("<p>stale</p>".into())))
            .unwrap_err();
        assert_eq!(error.to_string(), "superseded");
        assert_eq!(browser.page_in_tab(id).unwrap().html, original.html);
    }

    #[test]
    fn delayed_interaction_inspection_cannot_cancel_a_newer_pending_navigation() {
        let (browser, _profile, started, release) = browser();
        let id = browser.active_tab_id();
        browser
            .navigate_in_tab(id, "https://test.invalid/current")
            .unwrap();
        let (captured_generation, captured_page) = browser.interaction_snapshot_in_tab(id).unwrap();
        let background = browser.clone();
        let newer_request =
            std::thread::spawn(move || background.navigate_in_tab(id, "https://test.invalid/slow"));
        started.recv_timeout(Duration::from_secs(10)).unwrap();

        // The old document remains visible until the new fetch completes. Page
        // equality alone therefore cannot distinguish this stale inspection.
        assert_eq!(browser.page_in_tab(id).unwrap().html, captured_page.html);
        let error = browser
            .begin_interaction_in_tab(id, captured_generation, &captured_page)
            .unwrap_err();
        assert_eq!(error.to_string(), "superseded");
        assert!(
            browser.loading(),
            "Rejecting a stale interaction must not cancel the newer fetch"
        );

        release.send(()).unwrap();
        newer_request.join().unwrap().unwrap();
        assert_eq!(
            browser.page_in_tab(id).unwrap().url,
            "https://test.invalid/slow"
        );
        assert!(!browser.loading());
    }

    /// The loader can deliberately finish a request after cancellation, like a
    /// blocking network read. The session must still reject that stale result.
    struct GateLoader {
        started: SyncSender<()>,
        release: Mutex<Receiver<()>>,
    }

    impl Loader for GateLoader {
        fn load(&self, request: &FetchRequest<'_>) -> Result<Fetched, Error> {
            if request.url.path() == "/slow" {
                self.started.send(()).unwrap();
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
            Ok(Fetched {
                url: request.url.clone(),
                status: 200,
                content_type: "text/html".into(),
                body: format!(
                    "<title>{}</title><p>Saved page</p><script>bad()</script>",
                    request.url.path()
                ),
                textual: true,
                headers: Vec::new(),
            })
        }
    }

    fn browser() -> (Arc<Browser>, TestProfile, Receiver<()>, SyncSender<()>) {
        let profile = TestProfile(std::env::temp_dir().join(format!(
            "cyberdog-tabs-{}-{}",
            std::process::id(),
            NEXT_PROFILE.fetch_add(1, Ordering::SeqCst)
        )));
        let mut browser = Browser::open(&profile.0).unwrap();
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        Arc::get_mut(&mut browser).unwrap().loader = Arc::new(GateLoader {
            started: started_tx,
            release: Mutex::new(release_rx),
        });
        (browser, profile, started_rx, release_tx)
    }

    #[test]
    fn automatic_javascript_expires_when_leaving_the_allowed_host() {
        let (browser, _profile, _, _) = browser();
        browser.set_renderer_available(true);
        let id = browser.active_tab_id();
        browser
            .navigate("https://www.google.com/search?q=rust")
            .unwrap();
        assert!(browser.javascript_enabled_in_tab(id));
        assert!(
            browser.javascript_allowed_in_tab(id, &Url::parse("https://maps.google.com/").unwrap())
        );
        assert!(!browser.javascript_allowed_in_tab(
            id,
            &Url::parse("https://google.com.evil.invalid/").unwrap()
        ));
        assert!(
            !browser.javascript_allowed_in_tab(id, &Url::parse("https://test.invalid/").unwrap())
        );
        browser.navigate("https://test.invalid/next").unwrap();
        assert!(!browser.javascript_enabled_in_tab(id));
        browser.back().unwrap();
        assert!(browser.javascript_enabled_in_tab(id));
        browser.forward().unwrap();
        assert!(!browser.javascript_enabled_in_tab(id));
        browser.navigate("https://reddit.com/").unwrap();
        assert!(browser.javascript_enabled_in_tab(id));
        browser.navigate("cyberdog:home").unwrap();
        assert!(!browser.javascript_enabled_in_tab(id));
        browser.navigate("https://google.com/").unwrap();
        let rejected = browser
            .reject_live_form_in_tab(id, "https://test.invalid/submit")
            .unwrap();
        assert!(rejected.post_result);
        assert_eq!(rejected.status, 0);
        assert!(!browser.javascript_enabled_in_tab(id));
        assert!(
            browser.reload().is_err(),
            "a refused POST must not be replayed as GET"
        );
        // Explicit manual opt-in retains the previously documented tab scope.
        browser.set_javascript_in_tab(id, true).unwrap();
        browser.navigate("https://google.com/").unwrap();
        browser.navigate("https://test.invalid/manual").unwrap();
        assert!(browser.javascript_enabled_in_tab(id));
    }

    #[test]
    fn javascript_site_rules_persist_and_route_original_urls_to_the_renderer() {
        let (browser, profile, _, _) = browser();
        assert_eq!(browser.javascript_sites().len(), 2);
        browser.set_renderer_available(true);
        for url in [
            "https://www.google.com/search?q=example",
            "https://www.reddit.com/r/rust/",
        ] {
            let id = browser.new_tab();
            let page = browser.navigate_in_tab(id, url).unwrap();
            assert_eq!(page.url, url);
            assert_eq!(
                page.status, 0,
                "live routes must not pretend a network response was fetched"
            );
            assert!(page.javascript_required && page.scripts_run.is_empty());
            assert!(browser.javascript_enabled_in_tab(id));
            assert!(browser.set_javascript_in_tab(id, false).is_err());
        }
        browser.delete_javascript_site("reddit.com").unwrap();
        browser
            .set_javascript_in_tab(browser.active_tab_id(), false)
            .unwrap();
        browser
            .save_javascript_site(crate::JavascriptSiteRule {
                host: "HTML.GOOGLE.COM".into(),
                enabled: false,
                include_subdomains: false,
            })
            .unwrap();
        let id = browser.new_tab();
        let page = browser
            .navigate_in_tab(id, "https://html.google.com/example")
            .unwrap();
        assert!(!browser.javascript_enabled_in_tab(id));
        assert_eq!(page.status, 200);
        browser.deny_host("google.com").unwrap();
        let id = browser.new_tab();
        assert!(
            browser
                .navigate_in_tab(id, "https://google.com/")
                .unwrap()
                .blocked
        );
        assert!(!browser.javascript_enabled_in_tab(id));
        browser
            .save_javascript_site(crate::JavascriptSiteRule {
                host: "test.invalid".into(),
                enabled: true,
                include_subdomains: true,
            })
            .unwrap();
        browser.set_renderer_available(false);
        let id = browser.new_tab();
        assert_eq!(
            browser
                .navigate_in_tab(id, "https://test.invalid/headless")
                .unwrap()
                .status,
            200
        );
        assert!(!browser.javascript_enabled_in_tab(id));
        let reopened = Browser::open(&profile.0).unwrap();
        assert!(!reopened
            .javascript_sites()
            .iter()
            .any(|rule| rule.host == "reddit.com"));
        assert!(
            !reopened
                .javascript_site_for_url("https://html.google.com/")
                .unwrap()
                .enabled
        );
        for rule in reopened.javascript_sites() {
            reopened.delete_javascript_site(&rule.host).unwrap();
        }
        drop(reopened);
        assert!(
            Browser::open(&profile.0)
                .unwrap()
                .javascript_sites()
                .is_empty(),
            "removed defaults must not reappear"
        );
    }

    #[test]
    fn managed_scripts_validate_reload_disable_and_restore_without_restart() {
        let (browser, profile, _, _) = browser();
        let name = "example-test.fix";
        let source = "// @domain test.invalid\n// @priority 90\nuse \"classes\";\nfunction adjust_document() { remove_all(\"p\"); }";
        let info = browser.save_script(name, source).unwrap();
        assert!(info
            .iter()
            .any(|script| script.name == name && script.enabled && script.customized));
        assert_eq!(browser.script_source(name).unwrap().source, source);
        assert!(!browser
            .navigate("https://test.invalid/first")
            .unwrap()
            .html
            .contains("Saved page"));
        assert!(browser.save_script(name, "function broken( {").is_err());
        assert_eq!(browser.script_source(name).unwrap().source, source);
        browser.set_script_enabled(name, false).unwrap();
        assert!(browser
            .navigate("https://test.invalid/second")
            .unwrap()
            .html
            .contains("Saved page"));
        let reopened = Browser::open(&profile.0).unwrap();
        assert!(
            !reopened
                .scripts()
                .iter()
                .find(|script| script.name == name)
                .unwrap()
                .enabled
        );
        drop(reopened);
        browser.set_script_enabled(name, true).unwrap();
        assert!(!browser
            .navigate("https://test.invalid/third")
            .unwrap()
            .html
            .contains("Saved page"));
        browser.delete_script(name).unwrap();
        assert!(browser.script_source(name).is_err());
        assert!(browser
            .navigate("https://test.invalid/fourth")
            .unwrap()
            .html
            .contains("Saved page"));
        let original = browser.script_source("wordpress.fix").unwrap().source;
        browser.save_script("wordpress.fix", source).unwrap();
        browser.delete_script("wordpress.fix").unwrap();
        assert_eq!(
            browser.script_source("wordpress.fix").unwrap().source,
            original
        );
        assert!(browser.save_script("../escape.fix", source).is_err());
        #[cfg(unix)]
        {
            let outside = profile.0.join("outside.fix");
            std::fs::write(&outside, "unchanged").unwrap();
            std::os::unix::fs::symlink(&outside, profile.0.join("scripts/linked.fix")).unwrap();
            assert!(browser.save_script("linked.fix", source).is_err());
            assert_eq!(std::fs::read_to_string(outside).unwrap(), "unchanged");
        }
    }

    #[test]
    fn history_is_bounded_and_clearing_preserves_the_current_document() {
        let (browser, _profile, _, _) = browser();
        browser
            .update_options(crate::BrowserOptions {
                history_entries_per_tab: 3,
                history_budget_mib: 1,
                ..Default::default()
            })
            .unwrap();
        for index in 0..6 {
            browser
                .navigate(&format!("https://test.invalid/{index}"))
                .unwrap();
        }
        assert_eq!(browser.settings().history_entries, 3);
        assert_eq!(browser.back().unwrap().url, "https://test.invalid/4");
        let before = browser.page_shared().unwrap();
        let generation = browser.page_generation_in_tab(browser.active_tab_id());
        browser.clear_history();
        assert!(Arc::ptr_eq(&before, &browser.page_shared().unwrap()));
        assert_eq!(
            generation,
            browser.page_generation_in_tab(browser.active_tab_id())
        );
        assert!(browser.back().is_err());
        assert!(browser.forward().is_err());
        let mut inner = browser.inner.lock().unwrap();
        let tab = &mut inner.tabs[0];
        for index in 0..6 {
            let mut page = welcome_page();
            page.url = format!("https://test.invalid/large-{index}");
            page.html = "x".repeat(600_000);
            tab.history.push(Arc::new(page));
        }
        tab.cursor = tab.history.len() - 1;
        trim_history(&mut inner);
        assert_eq!(inner.tabs[0].history.len(), 1);
        assert_eq!(inner.tabs[0].history[0].url, "https://test.invalid/large-5");
    }

    #[test]
    fn javascript_preference_lasts_for_one_tab_session() {
        let (browser, _profile, _, _) = browser();
        let first = browser.active_tab_id();
        assert!(browser.set_javascript_in_tab(first, true).is_err());
        browser.set_renderer_available(true);
        browser.set_javascript_in_tab(first, true).unwrap();
        browser.navigate("https://test.invalid/first").unwrap();
        browser.navigate("https://test.invalid/second").unwrap();
        browser.reload().unwrap();
        browser.back().unwrap();
        assert!(browser.javascript_enabled_in_tab(first));
        assert!(browser.tabs().entries[0].javascript_enabled);
        let second = browser.new_tab();
        assert!(!browser.javascript_enabled_in_tab(second));
        browser.select_tab(first).unwrap();
        browser.set_javascript_in_tab(first, false).unwrap();
        assert!(!browser.javascript_enabled_in_tab(first));
        browser.set_javascript_in_tab(first, true).unwrap();
        browser.close_tab(first).unwrap();
        browser.close_tab(second).unwrap();
        assert!(!browser.javascript_enabled_in_tab(browser.active_tab_id()));
        assert!(browser.set_javascript_in_tab(first, true).is_err());
    }

    #[test]
    fn tabs_have_independent_history_and_stable_ids() {
        let (browser, _profile, _, _) = browser();
        let first = browser.active_tab_id();
        browser.navigate("https://test.invalid/first").unwrap();
        browser.navigate("https://test.invalid/second").unwrap();
        let second = browser.new_tab();
        browser.navigate("https://test.invalid/other").unwrap();
        browser.select_tab(first).unwrap();
        assert_eq!(browser.back().unwrap().url, "https://test.invalid/first");
        browser.select_tab(second).unwrap();
        assert_eq!(browser.page().unwrap().url, "https://test.invalid/other");
        assert_eq!(browser.back().unwrap().url, "cyberdog:home");
        browser.select_tab(first).unwrap();
        assert_eq!(
            browser.forward().unwrap().url,
            "https://test.invalid/second"
        );
        browser.back().unwrap();
        browser.navigate("https://test.invalid/branch").unwrap();
        assert!(browser.forward().is_err());
        assert!(!browser.page().unwrap().html.contains("<script"));
        browser.close_tab(first).unwrap();
        assert_eq!(browser.active_tab_id(), second);
        assert!(browser.select_tab(first).is_err());
        browser.close_tab(second).unwrap();
        let tabs = browser.tabs();
        assert_eq!(tabs.entries.len(), 1);
        assert!(tabs.active_id > second);
        assert_eq!(browser.page().unwrap().url, "cyberdog:home");
    }

    #[test]
    fn switching_tabs_during_navigation_keeps_result_in_originating_tab() {
        let (browser, _profile, started, release) = browser();
        let first = browser.active_tab_id();
        let background = browser.clone();
        let request = std::thread::spawn(move || {
            background.navigate_in_tab(first, "https://test.invalid/slow")
        });
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let second = browser.new_tab();
        assert!(!browser.loading());
        assert!(browser.tabs().entries[0].loading);
        release.send(()).unwrap();
        request.join().unwrap().unwrap();
        assert_eq!(browser.active_tab_id(), second);
        assert_eq!(browser.page().unwrap().url, "cyberdog:home");
        browser.select_tab(first).unwrap();
        assert_eq!(browser.page().unwrap().url, "https://test.invalid/slow");
        assert!(!browser.loading());
    }

    #[test]
    fn back_and_stop_cancel_pending_navigation_without_overwriting_history() {
        let (browser, _profile, started, release) = browser();
        browser.navigate("https://test.invalid/first").unwrap();
        browser.navigate("https://test.invalid/second").unwrap();
        let first = browser.active_tab_id();
        let background = browser.clone();
        let request = std::thread::spawn(move || {
            background.navigate_in_tab(first, "https://test.invalid/slow")
        });
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(browser.loading());
        browser.back().unwrap();
        assert!(!browser.loading());
        release.send(()).unwrap();
        assert!(request.join().unwrap().is_err());
        assert_eq!(browser.page().unwrap().url, "https://test.invalid/first");
        assert_eq!(
            browser.forward().unwrap().url,
            "https://test.invalid/second"
        );

        let background = browser.clone();
        let request = std::thread::spawn(move || {
            background.navigate_in_tab(first, "https://test.invalid/slow")
        });
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        browser.stop();
        assert!(!browser.loading());
        release.send(()).unwrap();
        assert!(request.join().unwrap().is_err());
        assert_eq!(browser.page().unwrap().url, "https://test.invalid/second");
        assert!(browser.last_error().is_none());
        assert_eq!(
            browser.preview("https://test.invalid/preview").unwrap().url,
            "https://test.invalid/preview"
        );
    }

    #[test]
    fn closing_a_loading_tab_cannot_restore_it_or_change_another_tab() {
        let (browser, _profile, started, release) = browser();
        let first = browser.active_tab_id();
        let background = browser.clone();
        let request = std::thread::spawn(move || {
            background.navigate_in_tab(first, "https://test.invalid/slow")
        });
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let second = browser.new_tab();
        browser.close_tab(first).unwrap();
        release.send(()).unwrap();
        assert!(request.join().unwrap().is_err());
        assert_eq!(browser.tabs().entries.len(), 1);
        assert_eq!(browser.active_tab_id(), second);
        assert_eq!(browser.page().unwrap().url, "cyberdog:home");
        assert!(browser.last_error().is_none());
    }

    #[test]
    fn javascript_and_reprocess_target_their_tab_and_stale_errors_do_not_replace_newer_state() {
        let (browser, _profile, started, release) = browser();
        let first = browser.active_tab_id();
        browser.navigate("https://test.invalid/first").unwrap();
        let background = browser.clone();
        let request = std::thread::spawn(move || {
            background.navigate_in_tab(first, "https://test.invalid/slow")
        });
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let second = browser.new_tab();
        assert!(browser
            .run_js_in_tab(first, "throw new Error('newer failure')", 2000)
            .is_err());
        release.send(()).unwrap();
        assert_eq!(
            request.join().unwrap().unwrap_err().to_string(),
            "superseded"
        );
        assert!(browser.last_error().is_none());
        assert_eq!(browser.active_tab_id(), second);
        browser.select_tab(first).unwrap();
        assert!(browser.last_error().unwrap().contains("newer failure"));
        browser.select_tab(second).unwrap();
        browser
            .run_js_in_tab(
                first,
                "cyberdogHtml = '<title>Changed</title><p>Updated in first tab</p>'",
                2000,
            )
            .unwrap();
        assert_eq!(browser.page().unwrap().url, "cyberdog:home");
        assert!(browser
            .page_in_tab(first)
            .unwrap()
            .html
            .contains("Updated in first tab"));
        browser.reprocess_in_tab(first).unwrap();
        assert!(!browser
            .page_in_tab(first)
            .unwrap()
            .html
            .contains("Updated in first tab"));
        assert_eq!(browser.page().unwrap().url, "cyberdog:home");
        assert!(!browser.loading());
        browser.select_tab(first).unwrap();
        assert!(browser.last_error().is_none());
    }
}
