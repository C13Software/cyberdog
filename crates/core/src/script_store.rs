//! Managed local FixScripts. Immutable upstream modules remain separate.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::Error;

pub const MAX_SCRIPT_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct ScriptSource {
    pub name: String,
    pub source: String,
    pub customized: bool,
}

pub(crate) enum ScriptChange {
    Save { name: String, source: String },
    Delete { name: String },
    Enable { name: String, enabled: bool },
    Reload,
}

fn path(profile: &Path, name: &str) -> Result<PathBuf, Error> {
    if !name.ends_with(".fix")
        || name.len() > 120
        || name.len() <= 4
        || !name[..name.len() - 4]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Error::msg("Use a local filename such as example-com.fix (letters, digits, hyphens or underscores)"));
    }
    let root = profile.join("scripts");
    if fs::symlink_metadata(&root)?.file_type().is_symlink() {
        return Err(Error::msg("Managed script directory must not be a symlink"));
    }
    let path = root.join(name);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if !metadata.is_file() || metadata.file_type().is_symlink() => {
            return Err(Error::msg("Managed script must be a regular file"))
        }
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
        _ => {}
    }
    Ok(path)
}

pub(crate) fn source(profile: &Path, name: &str) -> Result<ScriptSource, Error> {
    let path = path(profile, name)?;
    if path.exists() {
        if fs::metadata(&path)?.len() > MAX_SCRIPT_BYTES as u64 {
            return Err(Error::msg("Script exceeds the 256 KiB editor limit"));
        }
        Ok(ScriptSource {
            name: name.into(),
            source: fs::read_to_string(path)?,
            customized: true,
        })
    } else if let Some(source) = crate::scripts::embedded_source(name) {
        Ok(ScriptSource {
            name: name.into(),
            source: source.into(),
            customized: false,
        })
    } else {
        Err(Error::msg("script not found"))
    }
}

pub(crate) fn disabled(profile: &Path) -> BTreeSet<String> {
    fs::read_to_string(profile.join("scripts-disabled.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub(crate) fn apply(profile: &Path, change: ScriptChange) -> Result<(), Error> {
    match change {
        ScriptChange::Save { name, source } => {
            let target = path(profile, &name)?;
            if source.len() > MAX_SCRIPT_BYTES {
                return Err(Error::msg("Script exceeds the 256 KiB limit"));
            }
            // Compile before touching the working copy. Invalid edits leave it intact.
            fixscript::compile(&name, &source).map_err(|err| Error::msg(err.to_string()))?;
            atomic_write(&target, source.as_bytes())
        }
        ScriptChange::Delete { name } => {
            let target = path(profile, &name)?;
            if !target.exists() {
                return Err(Error::msg("No custom script or override to remove"));
            }
            fs::remove_file(target)?;
            let mut names = disabled(profile);
            names.remove(&name);
            atomic_write(
                &profile.join("scripts-disabled.json"),
                &serde_json::to_vec(&names)?,
            )
        }
        ScriptChange::Enable { name, enabled } => {
            source(profile, &name)?;
            let mut names = disabled(profile);
            if enabled {
                names.remove(&name);
            } else {
                names.insert(name);
            }
            atomic_write(
                &profile.join("scripts-disabled.json"),
                &serde_json::to_vec(&names)?,
            )
        }
        ScriptChange::Reload => Ok(()),
    }
}

pub(crate) fn atomic_write(path: &Path, contents: &[u8]) -> Result<(), Error> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let temporary = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(contents)?;
        file.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}
