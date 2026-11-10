use std::fs;
use std::path::{Path, PathBuf};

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
        Ok(Self {
            path: path.to_path_buf(),
            next_id: file.next_id.max(1),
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
        self.next_id += 1;
        self.items.push(bookmark.clone());
        self.save()?;
        Ok(bookmark)
    }

    pub fn update(
        &mut self,
        id: u64,
        title: &str,
        url: &str,
        folder: &str,
    ) -> Result<Bookmark, Error> {
        let item = self
            .items
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or_else(|| Error::msg("bookmark not found"))?;
        item.title = fallback(title, url);
        item.url = url.trim().to_string();
        item.folder = folder_or(folder);
        if item.url.is_empty() {
            return Err(Error::msg("bookmark URL is empty"));
        }
        let bookmark = item.clone();
        self.save()?;
        Ok(bookmark)
    }

    pub fn remove(&mut self, id: u64) -> Result<(), Error> {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        if self.items.len() == before {
            return Err(Error::msg("bookmark not found"));
        }
        self.save()?;
        Ok(())
    }

    pub fn remove_url(&mut self, url: &str) -> Result<bool, Error> {
        let before = self.items.len();
        self.items.retain(|item| item.url != url);
        let removed = self.items.len() != before;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    fn save(&self) -> Result<(), Error> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = File {
            next_id: self.next_id,
            items: self.items.clone(),
        };
        fs::write(&self.path, serde_json::to_string_pretty(&file)?)?;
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
