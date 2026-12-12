//! Persistent host rules that automatically opt sites into a live tab session.

use crate::Error;
use serde::{Deserialize, Serialize};
use std::path::Path;
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct JavascriptSiteRule {
    pub host: String,
    pub enabled: bool,
    #[serde(default = "include_subdomains")]
    pub include_subdomains: bool,
}
fn include_subdomains() -> bool {
    true
}

pub(crate) fn normalize_host(input: &str) -> Result<String, Error> {
    let input = input.trim().trim_end_matches('.');
    if input.is_empty() || input.contains(['/', ':', '@', '?', '#', '*']) {
        return Err(Error::msg(
            "Use a domain name, such as google.com, without a URL, port or wildcard",
        ));
    }
    let url =
        Url::parse(&format!("https://{input}/")).map_err(|_| Error::msg("Invalid site domain"))?;
    let host = url
        .host_str()
        .ok_or_else(|| Error::msg("Invalid site domain"))?;
    if host.split('.').any(|part| {
        part.is_empty()
            || part.starts_with('-')
            || part.ends_with('-')
            || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    }) {
        return Err(Error::msg("Invalid site domain"));
    }
    Ok(host.to_owned())
}

pub(crate) fn matching(rules: &[JavascriptSiteRule], url: &Url) -> Option<JavascriptSiteRule> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.trim_end_matches('.');
    rules
        .iter()
        .filter(|rule| {
            host == rule.host
                || (rule.include_subdomains
                    && host
                        .strip_suffix(&rule.host)
                        .is_some_and(|prefix| prefix.ends_with('.')))
        })
        .max_by_key(|rule| rule.host.len())
        .cloned()
}

pub(crate) fn load(profile: &Path) -> Result<Vec<JavascriptSiteRule>, Error> {
    let path = profile.join("javascript-sites.json");
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let rules = ["google.com", "reddit.com"]
                .into_iter()
                .map(|host| JavascriptSiteRule {
                    host: host.into(),
                    enabled: true,
                    include_subdomains: true,
                })
                .collect::<Vec<_>>();
            save(profile, &rules)?;
            return Ok(rules);
        }
        Err(error) => return Err(error.into()),
    };
    let mut rules: Vec<JavascriptSiteRule> = serde_json::from_str(&source)?;
    for rule in &mut rules {
        rule.host = normalize_host(&rule.host)?;
    }
    rules.sort_by(|a, b| a.host.cmp(&b.host));
    if rules.windows(2).any(|pair| pair[0].host == pair[1].host) {
        return Err(Error::msg("Duplicate domains in javascript-sites.json"));
    }
    Ok(rules)
}
pub(crate) fn save(profile: &Path, rules: &[JavascriptSiteRule]) -> Result<(), Error> {
    crate::script_store::atomic_write(
        &profile.join("javascript-sites.json"),
        &serde_json::to_vec_pretty(rules)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rules_match_host_boundaries_and_specific_exceptions() {
        let rules = vec![
            JavascriptSiteRule {
                host: "google.com".into(),
                enabled: true,
                include_subdomains: true,
            },
            JavascriptSiteRule {
                host: "accounts.google.com".into(),
                enabled: false,
                include_subdomains: true,
            },
        ];
        let find = |url| matching(&rules, &Url::parse(url).unwrap());
        assert!(find("https://www.google.com/search").unwrap().enabled);
        assert!(!find("https://accounts.google.com/").unwrap().enabled);
        for url in [
            "https://notgoogle.com/",
            "https://google.com.evil.test/",
            "https://google.com@evil.test/",
            "file:///google.com",
        ] {
            assert!(find(url).is_none(), "{url}");
        }
        assert_eq!(normalize_host("GOOGLE.COM.").unwrap(), "google.com");
        assert_eq!(
            normalize_host("bücher.example").unwrap(),
            "xn--bcher-kva.example"
        );
        for name in [
            "",
            "*.google.com",
            "google.com/search",
            "https://google.com",
            "google.com:443",
            "a..com",
            "a b.com",
        ] {
            assert!(normalize_host(name).is_err(), "{name}");
        }
    }
}
