use std::collections::HashSet;
use std::sync::Arc;

use cyberdog_blocklist::{normalize_host, BlockList};
use url::Url;

#[derive(Clone)]
pub struct Policy {
    pub enabled: bool,
    pub list: Arc<BlockList>,
    pub extra: Arc<HashSet<String>>,
    pub allow: Arc<Vec<String>>,
}

impl Policy {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            list: Arc::new(BlockList::from_domains(Vec::<&str>::new())),
            extra: Arc::new(HashSet::new()),
            allow: Arc::new(Vec::new()),
        }
    }

    pub fn blocks(&self, url: &Url) -> bool {
        if !self.enabled {
            return false;
        }
        let Some(host) = url.host_str() else {
            return false;
        };
        self.list.blocked(host, &self.extra, &self.allow)
    }
}

pub fn host_input(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if let Ok(url) = Url::parse(input) {
        if let Some(host) = url.host_str() {
            return normalize_host(host);
        }
    }
    let without_path = input.split('/').next().unwrap_or(input);
    if let Ok(ip) = without_path.parse::<std::net::IpAddr>() {
        return Some(ip.to_string());
    }
    let host = without_path.split(':').next().unwrap_or(without_path);
    normalize_host(host)
}
