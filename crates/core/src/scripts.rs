use std::path::Path;

use fixscript::{compile, Program};
use url::Url;

use crate::dom::{DomHost, Phase};

const EMBEDDED: &[(&str, &str)] = &[
    (
        "generic.fix",
        include_str!("../../../assets/scripts/generic.fix"),
    ),
    (
        "tracking.fix",
        include_str!("../../../assets/scripts/tracking.fix"),
    ),
    (
        "clutter.fix",
        include_str!("../../../assets/scripts/clutter.fix"),
    ),
    (
        "wordpress.fix",
        include_str!("../../../assets/scripts/wordpress.fix"),
    ),
    (
        "reddit.fix",
        include_str!("../../../assets/scripts/reddit.fix"),
    ),
];

#[derive(Clone, Debug)]
pub struct ScriptInfo {
    pub name: String,
    pub priority: i32,
    pub domains: Vec<String>,
    pub error: Option<String>,
}

struct Script {
    name: String,
    priority: i32,
    domains: Vec<String>,
    hook: Option<String>,
    error: Option<String>,
    program: Option<Program>,
}

pub struct ScriptPack {
    scripts: Vec<Script>,
}

impl ScriptPack {
    /// Compile the embedded scripts. `Program` holds `RefCell`s, so a process-wide
    /// `ScriptPack` cannot live in a `OnceLock`. Five short scripts compile quickly.
    pub fn bundled() -> ScriptPack {
        let pairs = EMBEDDED
            .iter()
            .map(|(name, source)| ((*name).to_string(), (*source).to_string()))
            .collect();
        Self::compile(pairs)
    }

    pub fn load(profile: &Path) -> Self {
        let mut pairs: Vec<(String, String)> = EMBEDDED
            .iter()
            .map(|(name, source)| ((*name).to_string(), (*source).to_string()))
            .collect();
        let dir = profile.join("scripts");
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut files: Vec<_> = entries.filter_map(Result::ok).collect();
            files.sort_by_key(|entry| entry.file_name());
            for entry in files {
                let name = entry.file_name().to_string_lossy().to_string();
                if !name.ends_with(".fix") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(entry.path()) else {
                    continue;
                };
                if let Some(slot) = pairs.iter_mut().find(|(existing, _)| existing == &name) {
                    slot.1 = text;
                } else {
                    pairs.push((name, text));
                }
            }
        }
        Self::compile(pairs)
    }

    fn compile(pairs: Vec<(String, String)>) -> Self {
        let mut scripts = Vec::new();
        for (name, source) in pairs {
            let meta = metadata(&source);
            let mut script = Script {
                name: name.clone(),
                priority: meta.priority,
                domains: meta.domains,
                hook: meta.hook,
                error: None,
                program: None,
            };
            match compile(&name, &source) {
                Ok(program) => script.program = Some(program),
                Err(err) => script.error = Some(err.to_string()),
            }
            scripts.push(script);
        }
        scripts.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.name.cmp(&b.name))
        });
        Self { scripts }
    }

    pub fn info(&self) -> Vec<ScriptInfo> {
        self.scripts
            .iter()
            .map(|script| ScriptInfo {
                name: script.name.clone(),
                priority: script.priority,
                domains: script.domains.clone(),
                error: script.error.clone(),
            })
            .collect()
    }

    pub fn run(&self, host: &mut DomHost, phase: Phase) -> (Vec<String>, Vec<String>) {
        let mut ran = Vec::new();
        let mut errors = Vec::new();
        for script in &self.scripts {
            let Some(program) = &script.program else {
                continue;
            };
            if !self::matches(script, program, host, phase, &mut errors) {
                continue;
            }
            let Some(entry) = entry_point(program, phase, &script.hook) else {
                continue;
            };
            match program.call(host, entry, &[]) {
                Ok(_) => ran.push(script.name.clone()),
                Err(err) => errors.push(format!("{}: {err}", script.name)),
            }
        }
        (ran, errors)
    }
}

struct Meta {
    domains: Vec<String>,
    priority: i32,
    hook: Option<String>,
}

fn metadata(source: &str) -> Meta {
    let mut meta = Meta {
        domains: Vec::new(),
        priority: 100,
        hook: None,
    };
    for line in source.lines() {
        let Some(rest) = line.trim().strip_prefix("//") else {
            continue;
        };
        let rest = rest.trim();
        if let Some(value) = tag(rest, "@domain") {
            if !value.is_empty() {
                meta.domains.push(value.to_string());
            }
        } else if let Some(value) = tag(rest, "@priority") {
            if let Ok(priority) = value.parse() {
                meta.priority = priority;
            }
        } else if let Some(value) = tag(rest, "@hook") {
            if !value.is_empty() {
                meta.hook = Some(value.to_string());
            }
        }
    }
    meta
}

fn tag<'a>(rest: &'a str, key: &str) -> Option<&'a str> {
    let rest = rest.strip_prefix(key)?;
    if rest.is_empty() {
        return Some("");
    }
    if rest.starts_with(char::is_whitespace) {
        Some(rest.trim())
    } else {
        None
    }
}

fn matches(
    script: &Script,
    program: &Program,
    host: &mut DomHost,
    phase: Phase,
    errors: &mut Vec<String>,
) -> bool {
    if let Some(hook) = &script.hook {
        let request = hook == "handle_request" || hook == "dispatch_request";
        let document = hook == "adjust_document" || hook == "dispatch_document";
        if phase == Phase::Request && !request {
            return false;
        }
        if phase == Phase::Document && !document {
            return false;
        }
    }
    let host_name = host.page_url().host_str();
    let domain_hit = script
        .domains
        .iter()
        .any(|pattern| domain_matches(host_name, pattern));
    if domain_hit {
        return true;
    }
    if program.has_function("applies") {
        return match program.call(host, "applies", &[]) {
            Ok(value) => value.truthy(),
            Err(err) => {
                errors.push(format!("{} applies: {err}", script.name));
                false
            }
        };
    }
    false
}

fn domain_matches(host: Option<&str>, pattern: &str) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    if pattern == "*" {
        return true;
    }
    let Some(host) = host else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    let pattern = pattern.trim_start_matches("*.");
    host == pattern || host.ends_with(&format!(".{pattern}"))
}

fn entry_point(program: &Program, phase: Phase, hook: &Option<String>) -> Option<&'static str> {
    let candidates: &[&str] = match phase {
        Phase::Request => &["handle_request", "dispatch_request"],
        Phase::Document => &["adjust_document", "dispatch_document"],
    };
    if let Some(hook) = hook {
        return candidates
            .iter()
            .copied()
            .find(|name| *name == hook && program.has_function(name));
    }
    candidates
        .iter()
        .copied()
        .find(|name| program.has_function(name))
}

pub fn parse_user_url(input: &str) -> Result<Url, crate::error::Error> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(Url::parse("cyberdog:home").unwrap());
    }
    if input.to_ascii_lowercase().starts_with("javascript:") {
        return Err(crate::error::Error::msg("javascript URLs are rejected"));
    }
    let url = if input.contains("://") || input.starts_with("cyberdog:") {
        Url::parse(input).map_err(|err| crate::error::Error::msg(err.to_string()))?
    } else {
        Url::parse(&format!("https://{input}"))
            .map_err(|err| crate::error::Error::msg(err.to_string()))?
    };
    match url.scheme() {
        "http" | "https" | "file" | "cyberdog" => Ok(url),
        other => Err(crate::error::Error::msg(format!(
            "unsupported scheme {other}"
        ))),
    }
}

pub fn is_home(url: &Url) -> bool {
    url.scheme() == "cyberdog" && matches!(url.path(), "home" | "/home" | "")
}
