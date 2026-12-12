//! Host blocklist. A host is blocked when it, or a parent that still contains a
//! dot, is listed. Bare top-level domains are never blocked. IP addresses match
//! exactly. An allow rule for a host also allows its subdomains.

use std::collections::HashSet;
use std::io::Read;
use std::net::IpAddr;
use std::sync::OnceLock;

use flate2::read::GzDecoder;

const EMBEDDED: &[u8] = include_bytes!("../../../assets/blocklist/domains.txt.gz");

#[derive(Debug, Clone)]
pub struct BlockList {
    domains: HashSet<String>,
}

impl BlockList {
    pub fn embedded() -> &'static BlockList {
        static LIST: OnceLock<BlockList> = OnceLock::new();
        LIST.get_or_init(|| {
            BlockList::from_gzip(EMBEDDED).expect("embedded blocklist is valid gzip")
        })
    }

    pub fn from_gzip(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = GzDecoder::new(bytes);
        let mut text = String::new();
        decoder
            .read_to_string(&mut text)
            .map_err(|err| err.to_string())?;
        Ok(Self::from_text(&text))
    }

    pub fn from_text(text: &str) -> Self {
        let mut domains = HashSet::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let host = line.split_whitespace().last().unwrap_or(line);
            if let Some(host) = normalize_host(host) {
                domains.insert(host);
            }
        }
        Self { domains }
    }

    pub fn from_domains<I, S>(domains: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut set = HashSet::new();
        for domain in domains {
            if let Some(host) = normalize_host(domain.as_ref()) {
                set.insert(host);
            }
        }
        Self { domains: set }
    }

    pub fn len(&self) -> usize {
        self.domains.len()
    }

    pub fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }

    pub fn contains_exact(&self, host: &str) -> bool {
        normalize_host(host).is_some_and(|host| self.domains.contains(&host))
    }

    /// `extra` entries are matched with the same parent rules.
    /// `allow` entries win, including their subdomains.
    pub fn blocked(&self, host: &str, extra: &HashSet<String>, allow: &[String]) -> bool {
        let Some(host) = normalize_host(host) else {
            return false;
        };
        if allow.iter().any(|rule| suffix_match(&host, rule)) {
            return false;
        }
        listed(&self.domains, &host) || listed(extra, &host)
    }
}

pub fn normalize_host(host: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.contains('/') || host.contains(' ') {
        return None;
    }
    let address = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(&host);
    if let Ok(address) = address.parse::<IpAddr>() {
        return Some(address.to_string());
    }
    Some(host)
}

fn suffix_match(host: &str, rule: &str) -> bool {
    let Some(rule) = normalize_host(rule.trim().trim_start_matches("*.")) else {
        return false;
    };
    host == rule || host.ends_with(&format!(".{rule}"))
}

fn listed(set: &HashSet<String>, host: &str) -> bool {
    if host.parse::<IpAddr>().is_ok() {
        return set.contains(host);
    }
    let mut candidate = host;
    while candidate.contains('.') {
        if set.contains(candidate) {
            return true;
        }
        match candidate.split_once('.') {
            Some((_, rest)) => candidate = rest,
            None => break,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allow(rules: &[&str]) -> Vec<String> {
        rules.iter().map(|rule| (*rule).to_string()).collect()
    }

    #[test]
    fn parent_allow_and_ip_rules() {
        let list = BlockList::from_domains(["example.com", "1.2.3.4", "com"]);
        let extra = HashSet::new();
        assert!(list.blocked("example.com", &extra, &[]));
        assert!(list.blocked("ads.example.com", &extra, &[]));
        assert!(list.blocked("a.b.example.com", &extra, &[]));
        assert!(!list.blocked("example.org", &extra, &[]));
        assert!(!list.blocked("notexample.com", &extra, &[]));
        assert!(!list.blocked("com", &extra, &[]));
        assert!(!list.blocked("other.com", &extra, &[]));
        assert!(list.blocked("1.2.3.4", &extra, &[]));
        assert!(!list.blocked("1.2.3.5", &extra, &[]));
        assert!(!list.blocked("1.2.3", &extra, &[]));
        assert!(!list.blocked("ads.example.com", &extra, &allow(&["example.com"])));
        assert!(!list.blocked("example.com", &extra, &allow(&["*.example.com"])));
        assert!(list.blocked("example.org", &extra, &allow(&["example.com"])) == false);

        let mut extra = HashSet::new();
        extra.insert("tracker.test".into());
        assert!(list.blocked("a.tracker.test", &extra, &[]));
        assert!(!list.blocked("a.tracker.test", &extra, &allow(&["tracker.test"])));
    }

    #[test]
    fn embedded_list_blocks_a_known_tracker() {
        let list = BlockList::embedded();
        assert!(list.len() > 50_000, "embedded list is unexpectedly small");
        let extra = HashSet::new();
        assert!(list.blocked("doubleclick.net", &extra, &[]));
        assert!(list.blocked("ad.doubleclick.net", &extra, &[]));
        assert!(!list.blocked("com", &extra, &[]));
        assert!(!list.blocked("doubleclick.net", &extra, &allow(&["doubleclick.net"])));
    }

    #[test]
    fn ipv6_url_brackets_and_expanded_addresses_match_the_same_rule() {
        let list = BlockList::from_domains(["::1", "2001:db8::1"]);
        assert!(list.blocked("[::1]", &HashSet::new(), &[]));
        assert!(list.blocked("2001:0db8:0:0:0:0:0:1", &HashSet::new(), &[]));
        assert!(!list.blocked("[::1]", &HashSet::new(), &allow(&["::1"])));
        assert!(!list.blocked("[::2]", &HashSet::new(), &[]));
    }
}
