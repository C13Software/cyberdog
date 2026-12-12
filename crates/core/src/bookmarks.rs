use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::Error;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub folder: String,
}

#[derive(Serialize, Deserialize)]
struct File {
    next_id: u64,
    items: Vec<Bookmark>,
}

static NEXT_SAVE: AtomicU64 = AtomicU64::new(1);

pub struct Bookmarks {
    path: PathBuf,
    next_id: u64,
    items: Vec<Bookmark>,
}

impl Bookmarks {
    pub fn load(path: &Path) -> Result<Self, Error> {
        if !path.exists() {
            return Ok(Self {
                path: path.to_path_buf(),
                next_id: 1,
                items: Vec::new(),
            });
        }
        let text = fs::read_to_string(path)?;
        let file: File = serde_json::from_str(&text)?;
        let next_unused = file
            .items
            .iter()
            .map(|item| item.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| Error::msg("bookmark IDs exhausted"))?;
        Ok(Self {
            path: path.to_path_buf(),
            next_id: file.next_id.max(next_unused).max(1),
            items: file.items,
        })
    }

    pub fn list(&self) -> &[Bookmark] {
        &self.items
    }

    pub fn search(&self, query: &str) -> Vec<Bookmark> {
        let query = query.trim().to_ascii_lowercase();
        self.list()
            .iter()
            .filter(|item| {
                query.is_empty()
                    || item.title.to_ascii_lowercase().contains(&query)
                    || item.url.to_ascii_lowercase().contains(&query)
                    || item.folder.to_ascii_lowercase().contains(&query)
            })
            .cloned()
            .collect()
    }

    pub fn contains_url(&self, url: &str) -> bool {
        self.items.iter().any(|item| item.url == url)
    }

    pub fn add(&mut self, title: &str, url: &str, folder: &str) -> Result<Bookmark, Error> {
        let bookmark = Bookmark {
            id: self.next_id,
            title: fallback(title, url),
            url: url.trim().to_string(),
            folder: folder_or(folder),
        };
        if bookmark.url.is_empty() {
            return Err(Error::msg("bookmark URL is empty"));
        }
        let next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| Error::msg("bookmark IDs exhausted"))?;
        let mut items = self.items.clone();
        items.push(bookmark.clone());
        self.commit(next_id, items)?;
        Ok(bookmark)
    }

    pub fn update(
        &mut self,
        id: u64,
        title: &str,
        url: &str,
        folder: &str,
    ) -> Result<Bookmark, Error> {
        let index = self
            .items
            .iter()
            .position(|item| item.id == id)
            .ok_or_else(|| Error::msg("bookmark not found"))?;
        if url.trim().is_empty() {
            return Err(Error::msg("bookmark URL is empty"));
        }
        let bookmark = Bookmark {
            id,
            title: fallback(title, url),
            url: url.trim().to_string(),
            folder: folder_or(folder),
        };
        let mut items = self.items.clone();
        items[index] = bookmark.clone();
        self.commit(self.next_id, items)?;
        Ok(bookmark)
    }

    pub fn remove(&mut self, id: u64) -> Result<(), Error> {
        let mut items = self.items.clone();
        items.retain(|item| item.id != id);
        if items.len() == self.items.len() {
            return Err(Error::msg("bookmark not found"));
        }
        self.commit(self.next_id, items)?;
        Ok(())
    }

    pub fn remove_url(&mut self, url: &str) -> Result<bool, Error> {
        let mut items = self.items.clone();
        items.retain(|item| item.url != url);
        let removed = items.len() != self.items.len();
        if removed {
            self.commit(self.next_id, items)?;
        }
        Ok(removed)
    }

    /// Persist a complete replacement before changing the live collection. A failed
    /// validation or disk write must not appear to have saved a bookmark.
    fn commit(&mut self, next_id: u64, items: Vec<Bookmark>) -> Result<(), Error> {
        if let Some(parent) = self
            .path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let file = File { next_id, items };
        let contents = serde_json::to_vec_pretty(&file)?;
        let mut temporary_name = self
            .path
            .file_name()
            .ok_or_else(|| Error::msg("invalid bookmarks path"))?
            .to_os_string();
        temporary_name.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            NEXT_SAVE.fetch_add(1, Ordering::Relaxed)
        ));
        let temporary = self.path.with_file_name(temporary_name);
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let result = (|| -> Result<(), Error> {
            output.write_all(&contents)?;
            output.sync_all()?;
            drop(output);
            fs::rename(&temporary, &self.path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result?;
        self.next_id = file.next_id;
        self.items = file.items;
        Ok(())
    }
}

fn fallback(title: &str, url: &str) -> String {
    let title = title.trim();
    if title.is_empty() {
        url.trim().to_string()
    } else {
        title.to_string()
    }
}

fn folder_or(folder: &str) -> String {
    let folder = folder.trim();
    if folder.is_empty() {
        "Bookmarks".into()
    } else {
        folder.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "cyberdog-bookmarks-{}-{}",
                std::process::id(),
                NEXT_SAVE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn invalid_update_preserves_live_and_saved_bookmark() {
        let directory = TestDirectory::new();
        let path = directory.0.join("bookmarks.json");
        let mut bookmarks = Bookmarks::load(&path).unwrap();
        let original = bookmarks
            .add("Original", "https://example.com", "Research")
            .unwrap();
        let before = fs::read(&path).unwrap();

        assert!(bookmarks
            .update(original.id, "Changed", "  ", "Other")
            .is_err());
        let item = &bookmarks.list()[0];
        assert_eq!(item.title, original.title);
        assert_eq!(item.url, original.url);
        assert_eq!(item.folder, original.folder);
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn bookmark_changes_round_trip_and_recover_next_id() {
        let directory = TestDirectory::new();
        let path = directory.0.join("bookmarks.json");
        fs::write(
            &path,
            r#"{"next_id":1,"items":[{"id":42,"title":"Original","url":"https://example.com","folder":"Research"}]}"#,
        )
        .unwrap();
        let mut bookmarks = Bookmarks::load(&path).unwrap();
        let added = bookmarks.add("", " https://rust-lang.org ", "").unwrap();
        assert_eq!(added.id, 43);
        assert_eq!(added.title, "https://rust-lang.org");
        assert_eq!(added.folder, "Bookmarks");
        bookmarks
            .update(42, "Revised", "https://example.org", "Reading")
            .unwrap();
        let loaded = Bookmarks::load(&path).unwrap();
        assert_eq!(loaded.list().len(), 2);
        assert_eq!(loaded.list()[0].title, "Revised");
        assert_eq!(loaded.list()[0].folder, "Reading");
        assert_eq!(loaded.next_id, 44);

        bookmarks.remove(42).unwrap();
        assert_eq!(Bookmarks::load(&path).unwrap().list().len(), 1);
        assert!(bookmarks.remove_url(&added.url).unwrap());
        assert!(!bookmarks.remove_url(&added.url).unwrap());
        assert!(Bookmarks::load(&path).unwrap().list().is_empty());
        assert!(fs::read_dir(&directory.0)
            .unwrap()
            .all(|entry| entry.unwrap().path() == path));
    }

    #[test]
    fn failed_writes_preserve_all_live_mutations_and_ids() {
        let directory = TestDirectory::new();
        let path = directory.0.join("bookmarks.json");
        let mut bookmarks = Bookmarks::load(&path).unwrap();
        let original = bookmarks
            .add("Original", "https://example.com", "Research")
            .unwrap();
        let next_id = bookmarks.next_id;
        // A directory in place of the destination makes the final atomic rename
        // fail even when tests run with privileges that ignore read-only modes.
        let blocked = directory.0.join("blocked.json");
        fs::create_dir(&blocked).unwrap();
        bookmarks.path = blocked;

        assert!(bookmarks
            .add("Another", "https://rust-lang.org", "")
            .is_err());
        assert!(bookmarks
            .update(original.id, "Changed", "https://example.org", "Other")
            .is_err());
        assert!(bookmarks.remove(original.id).is_err());
        assert!(bookmarks.remove_url(&original.url).is_err());
        assert_eq!(bookmarks.next_id, next_id);
        assert_eq!(bookmarks.list().len(), 1);
        assert_eq!(bookmarks.list()[0].title, original.title);
        assert_eq!(bookmarks.list()[0].url, original.url);
        assert_eq!(bookmarks.list()[0].folder, original.folder);
        assert!(fs::read_dir(&directory.0).unwrap().all(|entry| {
            entry
                .unwrap()
                .path()
                .extension()
                .is_none_or(|extension| extension != "tmp")
        }));
        assert_eq!(
            Bookmarks::load(&path).unwrap().list()[0].title,
            original.title
        );
    }
}
