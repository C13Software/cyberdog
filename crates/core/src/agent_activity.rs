//! Bounded, private activity records shared by visible and headless processes.
//! Only callers' explicitly selected metadata belongs here, never request bodies.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};

const SEGMENT_BYTES: u64 = 1024 * 1024;
const HISTORY_BYTES: u64 = 64 * 1024 * 1024;
const HISTORY_AGE: u64 = 7 * 24 * 60 * 60;
const READ_BYTES: u64 = 8 * 1024 * 1024;
const TAIL_BYTES: u64 = 256 * 1024;

pub fn default_activity_directory() -> PathBuf {
    std::env::var_os("CYBERDOG_ACTIVITY_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_local_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("cyberdog")
                .join("agent-activity")
        })
}
pub fn activity_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentActivityEntry {
    pub sequence: u64,
    pub timestamp_ms: u64,
    pub session_id: String,
    pub process_id: u32,
    pub mode: String,
    pub request_id: u64,
    pub phase: String,
    pub transport: String,
    pub method: String,
    pub operation: String,
    pub tab_id: Option<u64>,
    pub site: Option<String>,
    pub target: Option<String>,
    pub http_status: Option<u16>,
    pub duration_ms: Option<u64>,
    pub outcome: Option<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AgentActivitySnapshot {
    pub directory: String,
    pub entries: Vec<AgentActivityEntry>,
    pub truncated: bool,
    pub unreadable_files: usize,
    pub error: Option<String>,
}
struct Writer {
    file: File,
    bytes: u64,
    segment: u64,
    closed: bool,
}
pub struct AgentActivityLog {
    directory: PathBuf,
    active: PathBuf,
    session: String,
    mode: String,
    next: AtomicU64,
    writer: Mutex<Writer>,
    error: Mutex<Option<String>>,
}
impl AgentActivityLog {
    pub fn open(directory: &Path, mode: &str) -> std::io::Result<Arc<Self>> {
        if let Ok(meta) = fs::symlink_metadata(directory) {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return Err(std::io::Error::other(
                    "Activity directory must be a real directory",
                ));
            }
        }
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
        }
        prune(directory);
        let session = format!(
            "cyberdog-{}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            std::process::id()
        );
        let active = directory.join(format!("{session}.active.jsonl"));
        let file = private_file(&active)?;
        let log = Arc::new(Self {
            directory: directory.into(),
            active,
            session,
            mode: mode.into(),
            next: AtomicU64::new(1),
            writer: Mutex::new(Writer {
                file,
                bytes: 0,
                segment: 0,
                closed: false,
            }),
            error: Mutex::new(None),
        });
        log.lifecycle("Session opened", "started");
        Ok(log)
    }
    pub fn entry(
        &self,
        transport: &str,
        method: &str,
        operation: &str,
        tab_id: Option<u64>,
    ) -> AgentActivityEntry {
        AgentActivityEntry {
            sequence: 0,
            timestamp_ms: activity_now_ms(),
            session_id: self.session.clone(),
            process_id: std::process::id(),
            mode: self.mode.clone(),
            request_id: self.next.fetch_add(1, Ordering::Relaxed),
            phase: "started".into(),
            transport: transport.into(),
            method: method.into(),
            operation: operation.into(),
            tab_id,
            site: None,
            target: None,
            http_status: None,
            duration_ms: None,
            outcome: None,
        }
    }
    fn lifecycle(&self, operation: &str, outcome: &str) {
        let mut entry = self.entry("session", "", operation, None);
        entry.phase = "finished".into();
        entry.outcome = Some(outcome.into());
        self.record(&entry);
    }
    pub fn record(&self, entry: &AgentActivityEntry) {
        let mut writer = self.writer.lock().unwrap();
        if writer.closed {
            return;
        }
        if let Err(error) = self.write_entry(&mut writer, entry) {
            *self.error.lock().unwrap() = Some(error.to_string());
        }
    }
    fn write_entry(&self, writer: &mut Writer, entry: &AgentActivityEntry) -> std::io::Result<()> {
        // A single small write, no per-call open/fsync and no response/body buffering.
        let mut entry = entry.clone();
        entry.sequence = self.next.fetch_add(1, Ordering::Relaxed);
        let mut bytes = serde_json::to_vec(&entry)?;
        bytes.push(b'\n');
        if writer.bytes >= SEGMENT_BYTES {
            writer.file.flush()?;
            fs::rename(
                &self.active,
                self.directory.join(format!("{}-{:06}.jsonl", self.session, writer.segment)),
            )?;
            writer.segment += 1;
            writer.file = private_file(&self.active)?;
            writer.bytes = 0;
            prune(&self.directory);
        }
        writer.file.write_all(&bytes)?;
        writer.bytes += bytes.len() as u64;
        Ok(())
    }
    /// Finalize explicitly at host shutdown, even if background workers retain an Arc.
    /// Calls racing shutdown serialize here; no writes occur after the final record.
    pub fn close(&self) {
        let mut writer = self.writer.lock().unwrap();
        if writer.closed {
            return;
        }
        let mut entry = self.entry("session", "", "Session closed", None);
        entry.phase = "finished".into();
        entry.outcome = Some("closed".into());
        let result = self.write_entry(&mut writer, &entry).and_then(|()| {
            writer.file.flush()?;
            fs::rename(&self.active, self.directory.join(format!("{}-{:06}.jsonl", self.session, writer.segment)))
        });
        writer.closed = true;
        if let Err(error) = result {
            *self.error.lock().unwrap() = Some(error.to_string());
        }
        prune(&self.directory);
    }
    pub fn snapshot(&self, limit: usize) -> AgentActivitySnapshot {
        let mut result = read_recent_activity(&self.directory, limit);
        if let Some(error) = self.error.lock().unwrap().clone() {
            result.error = Some(format!("Activity recording failed: {error}"));
        }
        result
    }
}
impl Drop for AgentActivityLog {
    fn drop(&mut self) {
        self.close();
    }
}
fn private_file(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
fn files(directory: &Path) -> std::io::Result<Vec<(PathBuf, fs::Metadata)>> {
    let mut result = Vec::new();
    for item in fs::read_dir(directory)? {
        let item = item?;
        let path = item.path();
        if path.extension().is_some_and(|s| s == "jsonl")
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("cyberdog-"))
        {
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.is_file() && !meta.file_type().is_symlink() {
                    result.push((path, meta));
                }
            }
        }
    }
    result.sort_by_key(|(_, m)| std::cmp::Reverse(m.modified().unwrap_or(UNIX_EPOCH)));
    Ok(result)
}
fn prune(directory: &Path) {
    let Ok(files) = files(directory) else {
        return;
    };
    let mut retained = 0;
    for (path, meta) in files {
        // Never unlink a live writer. Interrupted sessions remain inspectable.
        if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().ends_with(".active.jsonl"))
        {
            continue;
        }
        retained += meta.len();
        let old = meta
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > HISTORY_AGE);
        if old || retained > HISTORY_BYTES {
            let _ = fs::remove_file(path);
        }
    }
}
pub fn read_recent_activity(directory: &Path, limit: usize) -> AgentActivitySnapshot {
    let mut result = AgentActivitySnapshot {
        directory: directory.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let list = match files(directory) {
        Ok(list) => list,
        Err(e) => {
            result.error = Some(e.to_string());
            return result;
        }
    };
    let mut latest: HashMap<(String, u64), AgentActivityEntry> = HashMap::new();
    let mut budget = READ_BYTES;
    for (path, meta) in list {
        if budget == 0 {
            result.truncated = true;
            break;
        }
        let count = meta.len().min(TAIL_BYTES).min(budget);
        budget -= count;
        let offset = meta.len().saturating_sub(count);
        if offset > 0 {
            result.truncated = true;
        }
        let read = (|| -> std::io::Result<Vec<u8>> {
            let mut file = File::open(path)?;
            file.seek(SeekFrom::Start(offset))?;
            let mut bytes = Vec::new();
            file.take(count).read_to_end(&mut bytes)?;
            Ok(bytes)
        })();
        let bytes = match read {
            Ok(bytes) => bytes,
            Err(_) => {
                result.unreadable_files += 1;
                continue;
            }
        };
        let start = if offset > 0 {
            bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |n| n + 1)
        } else {
            0
        };
        for line in bytes[start..].split_inclusive(|b| *b == b'\n') {
            if !line.ends_with(b"\n") {
                continue;
            } // A concurrent write is not complete yet.
            if let Ok(entry) = serde_json::from_slice::<AgentActivityEntry>(line) {
                let key = (entry.session_id.clone(), entry.request_id);
                if latest
                    .get(&key)
                    .is_none_or(|old| entry.sequence > old.sequence)
                {
                    latest.insert(key, entry);
                }
            }
        }
    }
    let mut entries: Vec<_> = latest.into_values().collect();
    entries.sort_by_key(|e| std::cmp::Reverse((e.timestamp_ms, e.request_id)));
    let limit = limit.clamp(1, 1000);
    result.truncated |= entries.len() > limit;
    entries.truncate(limit);
    result.entries = entries;
    result
}

/// Preserve only the site origin. Paths, searches, credentials and fragments are private.
pub fn activity_site(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    match parsed.scheme() {
        "http" | "https" => Some(parsed.origin().ascii_serialization()),
        "cyberdog" => Some("cyberdog:home".into()),
        "file" => Some("local file".into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn directory() -> PathBuf {
        std::env::temp_dir().join(format!(
            "cyberdog-activity-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }
    #[test]
    fn separate_sessions_share_history_and_coalesce_completion() {
        let dir = directory();
        let visible = AgentActivityLog::open(&dir, "visible").unwrap();
        let headless = AgentActivityLog::open(&dir, "headless").unwrap();
        let mut entry = headless.entry("MCP", "POST", "cyberdog_set", Some(1));
        headless.record(&entry);
        assert!(visible
            .snapshot(100)
            .entries
            .iter()
            .any(|e| e.mode == "headless" && e.phase == "started"));
        // Same millisecond, and a rotation between start and finish: sequence decides.
        headless.writer.lock().unwrap().bytes = SEGMENT_BYTES;
        entry.phase = "finished".into();
        entry.outcome = Some("ok".into());
        headless.record(&entry);
        let snapshot = visible.snapshot(100);
        let rows: Vec<_> = snapshot
            .entries
            .iter()
            .filter(|e| e.session_id == entry.session_id && e.request_id == entry.request_id)
            .collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].phase, "finished");
        drop(headless);
        assert!(visible
            .snapshot(100)
            .entries
            .iter()
            .any(|e| e.mode == "headless" && e.operation == "Session closed"));
        assert!(visible.snapshot(1).truncated);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            for (_, meta) in files(&dir).unwrap() {
                assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            }
        }
        drop(visible);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn explicit_close_finalizes_with_background_owners_and_is_idempotent() {
        let dir = directory();
        let log = AgentActivityLog::open(&dir, "visible").unwrap();
        let worker = log.clone();
        log.close();
        log.close();
        worker.record(&worker.entry("HTTP", "GET", "late request", None));
        assert!(!log.active.exists());
        drop(log);
        let entries = worker.snapshot(100).entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries.iter().filter(|e| e.operation == "Session closed").count(), 1);
        drop(worker);
        assert_eq!(read_recent_activity(&dir, 100).entries.len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn incomplete_writes_are_ignored_and_closed_history_is_bounded() {
        let dir = directory();
        let log = AgentActivityLog::open(&dir, "api-only").unwrap();
        log.writer
            .lock()
            .unwrap()
            .file
            .write_all(b"{incomplete")
            .unwrap();
        assert_eq!(log.snapshot(100).entries.len(), 1);
        let huge = private_file(&dir.join("cyberdog-old.jsonl")).unwrap();
        huge.set_len(HISTORY_BYTES + 1).unwrap();
        drop(huge);
        let unrelated = private_file(&dir.join("another-app.jsonl")).unwrap();
        unrelated.set_len(HISTORY_BYTES + 1).unwrap();
        drop(unrelated);
        prune(&dir);
        assert!(!dir.join("cyberdog-old.jsonl").exists());
        assert!(log.active.exists());
        assert!(dir.join("another-app.jsonl").exists());
        drop(log);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn sites_exclude_credentials_paths_queries_fragments_and_file_names() {
        assert_eq!(
            activity_site("https://user:password@example.com/private/token?q=secret#fragment")
                .unwrap(),
            "https://example.com"
        );
        assert_eq!(
            activity_site("file:///Users/person/private.txt").unwrap(),
            "local file"
        );
        assert_eq!(activity_site("data:text/plain,secret"), None);
    }
}
