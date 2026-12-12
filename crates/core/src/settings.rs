//! Shared settings and browser-data operations for humans and agents.

use serde::{Deserialize, Serialize};
use std::sync::{mpsc::SyncSender, Arc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchEngine {
    #[default]
    DuckduckgoHtml,
    Google,
}
impl SearchEngine {
    pub fn label(self) -> &'static str {
        match self {
            Self::DuckduckgoHtml => "DuckDuckGo HTML",
            Self::Google => "Google",
        }
    }
    pub fn resolve(self, input: &str) -> Result<String, crate::Error> {
        let input = input.trim();
        if std::path::Path::new(input).is_absolute() {
            return url::Url::from_file_path(input)
                .map(|url| url.to_string())
                .map_err(|_| crate::Error::msg("Invalid file path"));
        }
        if input.is_empty()
            || input.contains("://")
            || input.starts_with("cyberdog:")
            || input.to_ascii_lowercase().starts_with("javascript:")
        {
            return crate::scripts::parse_user_url(input).map(|url| url.to_string());
        }
        if !input.chars().any(char::is_whitespace) {
            if let Ok(url) = url::Url::parse(&format!("http://{input}")) {
                if let Some(host) = url.host_str() {
                    let local = host == "localhost"
                        || host.ends_with(".localhost")
                        || url
                            .host()
                            .is_some_and(|host| !matches!(host, url::Host::Domain(_)));
                    if local {
                        return Ok(url.to_string());
                    }
                    if host.contains('.') || url.port().is_some() {
                        return crate::scripts::parse_user_url(input).map(|url| url.to_string());
                    }
                }
            }
        }
        let endpoint = match self {
            Self::DuckduckgoHtml => "https://html.duckduckgo.com/html/",
            Self::Google => "https://www.google.com/search",
        };
        let mut url = url::Url::parse(endpoint).unwrap();
        url.query_pairs_mut().append_pair("q", input);
        Ok(url.to_string())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct BrowserOptions {
    pub history_entries_per_tab: usize,
    pub history_budget_mib: usize,
    pub search_engine: SearchEngine,
}
impl Default for BrowserOptions {
    fn default() -> Self {
        Self {
            history_entries_per_tab: 24,
            history_budget_mib: 64,
            search_engine: SearchEngine::default(),
        }
    }
}
impl BrowserOptions {
    pub fn validate(&self) -> Result<(), crate::Error> {
        if !(2..=128).contains(&self.history_entries_per_tab)
            || !(1..=512).contains(&self.history_budget_mib)
        {
            return Err(crate::Error::msg("History limits must be 2–128 entries per tab and 1–512 MiB of retained document payload"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SettingsSnapshot {
    pub options: BrowserOptions,
    pub renderer_available: bool,
    pub history_entries: usize,
    pub retained_document_bytes: usize,
    pub current_documents_exceed_budget: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ClearData {
    pub cache: bool,
    pub site_data: bool,
    pub history: bool,
    pub background_tabs: bool,
}
impl ClearData {
    pub fn validate(&self) -> Result<(), crate::Error> {
        if !(self.cache || self.site_data || self.history || self.background_tabs) {
            return Err(crate::Error::msg(
                "Choose at least one data category to clear",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ClearDataResult {
    pub cache: String,
    pub site_data: String,
    pub history_cleared: bool,
    pub background_tabs_released: usize,
}
impl Default for ClearDataResult {
    fn default() -> Self {
        Self {
            cache: "not_requested".into(),
            site_data: "not_requested".into(),
            history_cleared: false,
            background_tabs_released: 0,
        }
    }
}

pub struct ClearDataTask {
    pub options: ClearData,
    pub reply: SyncSender<Result<ClearDataResult, String>>,
}
pub type ClearDataHandler = Arc<dyn Fn(ClearDataTask) + Send + Sync>;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn address_search_encodes_terms_and_preserves_addresses() {
        let engine = SearchEngine::default();
        for term in [
            "apple vision pro",
            "rust",
            "猫 & dogs",
            "site:example.com rust",
        ] {
            let url = url::Url::parse(&engine.resolve(term).unwrap()).unwrap();
            assert_eq!(url.host_str(), Some("html.duckduckgo.com"));
            assert_eq!(url.path(), "/html/");
            assert_eq!(
                url.query_pairs().find(|(key, _)| key == "q").unwrap().1,
                term
            );
        }
        for (input, expected) in [
            ("example.com/path", "https://example.com/path"),
            ("http://example.com/a?q=x", "http://example.com/a?q=x"),
            ("localhost:8731", "http://localhost:8731/"),
            ("127.0.0.1:8000", "http://127.0.0.1:8000/"),
            ("[::1]:8000", "http://[::1]:8000/"),
            ("", "cyberdog:home"),
        ] {
            assert_eq!(engine.resolve(input).unwrap(), expected);
        }
        #[cfg(unix)]
        assert_eq!(engine.resolve("/tmp/a b.html").unwrap(), "file:///tmp/a%20b.html");
        #[cfg(windows)]
        assert_eq!(engine.resolve(r"C:\Temp\a b.html").unwrap(), "file:///C:/Temp/a%20b.html");
        assert!(engine.resolve("javascript:alert(1)").is_err());
        assert_eq!(
            url::Url::parse(&SearchEngine::Google.resolve("rust language").unwrap())
                .unwrap()
                .host_str(),
            Some("www.google.com")
        );
        let old: BrowserOptions =
            serde_json::from_str(r#"{"history_entries_per_tab":8,"history_budget_mib":12}"#)
                .unwrap();
        assert_eq!(old.search_engine, SearchEngine::DuckduckgoHtml);
    }
}
