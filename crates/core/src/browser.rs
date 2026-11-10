use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::bookmarks::{Bookmark, Bookmarks};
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
    pub url: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Tabs {
    pub index: usize,
    pub entries: Vec<TabEntry>,
}

#[derive(Serialize, Deserialize)]
struct SettingsFile {
    blocklist_enabled: bool,
}

struct Inner {
    profile: PathBuf,
    script_info: Vec<ScriptInfo>,
    policy: Policy,
    bookmarks: Bookmarks,
    history: Vec<Page>,
    cursor: usize,
    generation: u64,
    last_error: Option<String>,
    js_draft: String,
}

/// Work for the script thread. `ScriptPack` holds `RefCell`s, so it stays on
/// that thread. Globals persist for the life of the browser.
enum ScriptJob {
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
    fn run(self, pack: &ScriptPack) {
        match self {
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
    stop: Arc<AtomicBool>,
    loading: AtomicBool,
    script_tx: Sender<ScriptJob>,
    script_thread: ThreadId,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_listener: AtomicU64,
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
        let (script_tx, script_rx) = mpsc::channel::<ScriptJob>();
        let (ready_tx, ready_rx) = mpsc::channel();
        let profile_for_scripts = profile.to_path_buf();
        let script_thread = std::thread::Builder::new()
            .name("cyberdog-scripts".into())
            .spawn(move || {
                let pack = ScriptPack::load(&profile_for_scripts);
                let _ = ready_tx.send(pack.info());
                while let Ok(job) = script_rx.recv() {
                    job.run(&pack);
                }
            })
            .map_err(|err| Error::msg(err.to_string()))?
            .thread()
            .id();
        let script_info = ready_rx
            .recv()
            .map_err(|_| Error::msg("script thread stopped"))?;
        let mut inner = Inner {
            profile: profile.to_path_buf(),
            script_info,
            policy: Policy {
                enabled: settings.blocklist_enabled,
                list: Arc::new(BlockList::embedded().clone()),
                extra,
                allow,
            },
            bookmarks,
            history: Vec::new(),
            cursor: 0,
            generation: 0,
            last_error: None,
            js_draft,
        };
        inner.history.push(welcome_page());
        Ok(Arc::new(Self {
            inner: Mutex::new(inner),
            loader: Arc::new(NetLoader::new()?),
            stop: Arc::new(AtomicBool::new(false)),
            loading: AtomicBool::new(false),
            script_tx,
            script_thread,
            listeners: Mutex::new(Vec::new()),
            next_listener: AtomicU64::new(1),
        }))
    }

    pub fn navigate(&self, raw: &str) -> Result<Page, Error> {
        self.go(raw, HistoryMode::Push)
    }

    pub fn reload(&self) -> Result<Page, Error> {
        let url = self.page().ok_or_else(|| Error::msg("no page"))?.url;
        self.go(&url, HistoryMode::Replace)
    }

    pub fn preview(&self, raw: &str) -> Result<Page, Error> {
        let url = parse_user_url(raw)?;
        let policy = self.inner.lock().unwrap().policy.clone();
        self.browse_with_scripts(url, policy)
    }

    pub fn back(&self) -> Result<Page, Error> {
        let page = {
            let mut inner = self.inner.lock().unwrap();
            if inner.history.is_empty() || inner.cursor == 0 {
                return Err(Error::msg("no previous page"));
            }
            inner.cursor -= 1;
            inner.last_error = None;
            inner.history[inner.cursor].clone()
        };
        self.emit_page(&page);
        Ok(page)
    }

    pub fn forward(&self) -> Result<Page, Error> {
        let page = {
            let mut inner = self.inner.lock().unwrap();
            if inner.cursor + 1 >= inner.history.len() {
                return Err(Error::msg("no next page"));
            }
            inner.cursor += 1;
            inner.last_error = None;
            inner.history[inner.cursor].clone()
        };
        self.emit_page(&page);
        Ok(page)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn reprocess(&self) -> Result<Page, Error> {
        let gen = self.bump();
        let (source, url, policy) = {
            let inner = self.inner.lock().unwrap();
            let page = inner
                .history
                .get(inner.cursor)
                .ok_or_else(|| Error::msg("no page"))?;
            (
                page.source_html.clone(),
                Url::parse(&page.url).map_err(|err| Error::msg(err.to_string()))?,
                inner.policy.clone(),
            )
        };
        let page = self.adjust_with_scripts(source, url, policy)?;
        let page = self.commit(gen, page, HistoryMode::Replace)?;
        self.emit_page(&page);
        Ok(page)
    }

    pub fn run_js(&self, source: &str, timeout_ms: u64) -> Result<Page, Error> {
        let timeout_ms = timeout_ms.clamp(1, 10_000);
        let gen = self.bump();
        let (html, url) = {
            let inner = self.inner.lock().unwrap();
            let page = inner
                .history
                .get(inner.cursor)
                .ok_or_else(|| Error::msg("no page"))?;
            (page.html.clone(), page.url.clone())
        };
        let updated = js::run_temporary(
            &html,
            &url,
            source,
            std::time::Duration::from_millis(timeout_ms),
        )
        .map_err(Error::msg)?;
        let mut inner = self.inner.lock().unwrap();
        if inner.generation != gen {
            return Err(Error::msg("superseded"));
        }
        let cursor = inner.cursor;
        let page = inner
            .history
            .get_mut(cursor)
            .ok_or_else(|| Error::msg("no page"))?;
        if let Some(html) = updated {
            let base = Url::parse(&page.url)
                .unwrap_or_else(|_| Url::parse("https://example.invalid/").unwrap());
            page.blocks = render_document(&html, &base);
            page.html = html;
            page.rewritten = true;
            page.errors
                .push("temporary JavaScript replaced the page".into());
        }
        let page = page.clone();
        inner.last_error = None;
        drop(inner);
        self.emit_page(&page);
        Ok(page)
    }

    pub fn page(&self) -> Option<Page> {
        let inner = self.inner.lock().unwrap();
        inner.history.get(inner.cursor).cloned()
    }

    pub fn snapshot(&self) -> Option<Snapshot> {
        self.page().map(|page| page.snapshot())
    }

    pub fn tabs(&self) -> Tabs {
        let inner = self.inner.lock().unwrap();
        Tabs {
            index: inner.cursor,
            entries: inner
                .history
                .iter()
                .map(|page| TabEntry {
                    url: page.url.clone(),
                    title: page.title.clone(),
                })
                .collect(),
        }
    }

    pub fn loading(&self) -> bool {
        self.loading.load(Ordering::SeqCst)
    }

    pub fn last_error(&self) -> Option<String> {
        self.inner.lock().unwrap().last_error.clone()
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

    fn go(&self, raw: &str, mode: HistoryMode) -> Result<Page, Error> {
        let url = parse_user_url(raw)?;
        let gen = self.bump();
        self.stop.store(false, Ordering::SeqCst);
        self.loading.store(true, Ordering::SeqCst);
        let result = self.fetch_and_commit(url, gen, mode);
        self.loading.store(false, Ordering::SeqCst);
        match &result {
            Ok(page) => self.emit_page(page),
            Err(err) if err.to_string() != "superseded" => {
                self.emit(Event::Error {
                    message: err.to_string(),
                });
            }
            Err(_) => {}
        }
        result
    }

    fn fetch_and_commit(&self, url: Url, gen: u64, mode: HistoryMode) -> Result<Page, Error> {
        if self.generation() != gen {
            return Err(Error::msg("superseded"));
        }
        let policy = self.inner.lock().unwrap().policy.clone();
        let page = match self.browse_with_scripts(url, policy) {
            Ok(page) => page,
            Err(err) => {
                let mut inner = self.inner.lock().unwrap();
                if inner.generation == gen {
                    inner.last_error = Some(err.to_string());
                }
                return Err(err);
            }
        };
        self.commit(gen, page, mode)
    }

    fn browse_with_scripts(&self, url: Url, policy: Policy) -> Result<Page, Error> {
        let (reply, rx) = mpsc::channel();
        self.send_job(ScriptJob::Browse {
            url,
            policy,
            loader: Arc::clone(&self.loader),
            stop: Arc::clone(&self.stop),
            reply,
        })?;
        rx.recv().map_err(|_| Error::msg("script thread stopped"))?
    }

    fn adjust_with_scripts(&self, html: String, url: Url, policy: Policy) -> Result<Page, Error> {
        let (reply, rx) = mpsc::channel();
        self.send_job(ScriptJob::Adjust {
            html,
            url,
            policy,
            loader: Arc::clone(&self.loader),
            stop: Arc::clone(&self.stop),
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

    fn commit(&self, gen: u64, page: Page, mode: HistoryMode) -> Result<Page, Error> {
        let mut inner = self.inner.lock().unwrap();
        if inner.generation != gen {
            return Err(Error::msg("superseded"));
        }
        match mode {
            HistoryMode::Push => {
                let cursor = inner.cursor;
                if cursor + 1 < inner.history.len() {
                    inner.history.truncate(cursor + 1);
                }
                inner.history.push(page.clone());
                inner.cursor = inner.history.len() - 1;
            }
            HistoryMode::Replace => {
                if inner.history.is_empty() {
                    inner.history.push(page.clone());
                    inner.cursor = 0;
                } else {
                    let cursor = inner.cursor;
                    inner.history[cursor] = page.clone();
                }
            }
        }
        inner.last_error = None;
        Ok(page)
    }

    fn bump(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        inner.generation += 1;
        inner.generation
    }

    fn generation(&self) -> u64 {
        self.inner.lock().unwrap().generation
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
        })
}

fn save_settings(inner: &Inner) -> Result<(), Error> {
    let file = SettingsFile {
        blocklist_enabled: inner.policy.enabled,
    };
    fs::write(
        inner.profile.join("settings.json"),
        serde_json::to_string_pretty(&file)?,
    )?;
    Ok(())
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
