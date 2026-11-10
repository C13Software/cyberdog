#[cfg(test)]
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use encoding_rs::Encoding;
use reqwest::blocking::Client;
use reqwest::header::{HeaderName, HeaderValue, CONTENT_TYPE, USER_AGENT};
use url::Url;

use crate::error::Error;

pub const NAV_LIMIT: usize = 8 * 1024 * 1024;
pub const SCRIPT_LIMIT: usize = 2 * 1024 * 1024;

pub struct FetchRequest<'a> {
    pub url: &'a Url,
    pub stop: &'a AtomicBool,
    pub headers: &'a [(String, String)],
    pub max_bytes: usize,
    pub timeout: Duration,
}

#[derive(Clone, Debug)]
pub struct Fetched {
    pub url: Url,
    pub status: u16,
    pub content_type: String,
    pub body: String,
    pub textual: bool,
}

pub trait Loader: Send + Sync {
    fn load(&self, request: &FetchRequest<'_>) -> Result<Fetched, Error>;
}

pub struct NetLoader {
    /// Taken in `Drop` and released on a plain thread. The blocking client owns
    /// a runtime, and dropping that runtime on a Tokio worker panics.
    client: Option<Client>,
}

impl NetLoader {
    pub fn new() -> Result<Self, Error> {
        // The blocking client builds a runtime. Doing that on a Tokio worker panics.
        let client = std::thread::spawn(build_client)
            .join()
            .map_err(|_| Error::msg("http client thread panicked"))??;
        Ok(Self {
            client: Some(client),
        })
    }

    fn client(&self) -> Result<&Client, Error> {
        self.client
            .as_ref()
            .ok_or_else(|| Error::msg("http client is closed"))
    }
}

impl Drop for NetLoader {
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            std::thread::spawn(move || drop(client));
        }
    }
}

impl Loader for NetLoader {
    fn load(&self, request: &FetchRequest<'_>) -> Result<Fetched, Error> {
        if request.stop.load(Ordering::SeqCst) {
            return Err(Error::msg("stopped"));
        }
        match request.url.scheme() {
            "file" => load_file(request.url, request.max_bytes),
            "http" | "https" => self.load_http(request),
            other => Err(Error::msg(format!("cannot fetch {other} URLs"))),
        }
    }
}

impl NetLoader {
    fn load_http(&self, request: &FetchRequest<'_>) -> Result<Fetched, Error> {
        let mut builder = self
            .client()?
            .get(request.url.clone())
            .timeout(request.timeout);
        for (name, value) in request.headers {
            let Ok(header) = HeaderName::try_from(name.as_str()) else {
                continue;
            };
            let Ok(value) = HeaderValue::from_str(value) else {
                continue;
            };
            builder = builder.header(header, value);
        }
        let response = builder.send()?;
        if request.stop.load(Ordering::SeqCst) {
            return Err(Error::msg("stopped"));
        }
        let status = response.status().as_u16();
        let final_url = response.url().clone();
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        let mut reader =
            std::io::Read::take(response, (request.max_bytes as u64).saturating_add(1));
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut bytes)?;
        if bytes.len() > request.max_bytes {
            return Err(Error::msg("response exceeds the size limit"));
        }
        let textual = is_textual(&content_type, &bytes);
        let body = if textual {
            decode_body(&bytes, &content_type)
        } else {
            String::new()
        };
        let _ = USER_AGENT;
        Ok(Fetched {
            url: final_url,
            status,
            content_type,
            body,
            textual,
        })
    }
}

fn build_client() -> Result<Client, Error> {
    Ok(Client::builder()
        .user_agent("CyberDog/0.1 (no-js)")
        .redirect(reqwest::redirect::Policy::limited(10))
        .timeout(Duration::from_secs(20))
        .build()?)
}

fn load_file(url: &Url, max_bytes: usize) -> Result<Fetched, Error> {
    let path = url
        .to_file_path()
        .map_err(|_| Error::msg("file URL is not a local path"))?;
    let meta = std::fs::metadata(&path)?;
    if meta.len() as usize > max_bytes {
        return Err(Error::msg("file exceeds the size limit"));
    }
    let bytes = std::fs::read(&path)?;
    let content_type = match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm" | "xhtml") => "text/html; charset=utf-8",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("json") => "application/json",
        Some("css") => "text/css",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    };
    let textual = is_textual(content_type, &bytes);
    let body = if textual {
        decode_body(&bytes, content_type)
    } else {
        String::new()
    };
    Ok(Fetched {
        url: url.clone(),
        status: 200,
        content_type: content_type.to_string(),
        body,
        textual,
    })
}

pub fn is_textual(content_type: &str, bytes: &[u8]) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.starts_with("text/")
        || ct.contains("html")
        || ct.contains("xml")
        || ct.contains("json")
        || ct.contains("javascript")
        || ct.contains("svg")
    {
        return true;
    }
    if ct.starts_with("image/")
        || ct.starts_with("video/")
        || ct.starts_with("audio/")
        || ct.contains("pdf")
        || ct.contains("octet-stream")
        || ct.contains("font")
    {
        return false;
    }
    bytes
        .iter()
        .take(64)
        .all(|byte| byte.is_ascii() || *byte >= 0x80)
        && !bytes.is_empty()
        || bytes.starts_with(b"<")
        || bytes.starts_with(b"{")
}

fn decode_body(bytes: &[u8], content_type: &str) -> String {
    let label = content_type.split(';').find_map(|part| {
        let part = part.trim();
        part.split_once('=')
            .filter(|(name, _)| name.trim().eq_ignore_ascii_case("charset"))
            .map(|(_, value)| value.trim().trim_matches('"'))
    });
    let encoding = label
        .and_then(|label| Encoding::for_label(label.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    let (text, _, _) = encoding.decode(bytes);
    text.into_owned()
}

pub fn should_run_scripts(content_type: &str, body: &str) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("html") || ct.contains("xhtml") {
        return true;
    }
    if ct.starts_with("text/")
        || ct.contains("json")
        || ct.contains("javascript")
        || ct.starts_with("image/")
        || ct.contains("pdf")
        || ct.starts_with("video/")
        || ct.starts_with("audio/")
    {
        return false;
    }
    let start = body.trim_start();
    start.starts_with('<')
}

/// Test double. Keys are the URL string passed to [`Url::to_string`].
#[cfg(test)]
pub struct MapLoader {
    pub pages: HashMap<String, Fetched>,
}

#[cfg(test)]
impl MapLoader {
    pub fn new() -> Self {
        Self {
            pages: HashMap::new(),
        }
    }

    pub fn insert(&mut self, url: &str, body: &str) {
        let parsed = Url::parse(url).expect("test url");
        self.pages.insert(
            parsed.to_string(),
            Fetched {
                url: parsed,
                status: 200,
                content_type: "text/html; charset=utf-8".into(),
                body: body.to_string(),
                textual: true,
            },
        );
    }
}

#[cfg(test)]
impl Loader for MapLoader {
    fn load(&self, request: &FetchRequest<'_>) -> Result<Fetched, Error> {
        if request.stop.load(Ordering::SeqCst) {
            return Err(Error::msg("stopped"));
        }
        self.pages
            .get(request.url.as_str())
            .cloned()
            .ok_or_else(|| Error::msg(format!("no fixture for {}", request.url)))
    }
}

pub struct OfflineLoader;

impl Loader for OfflineLoader {
    fn load(&self, request: &FetchRequest<'_>) -> Result<Fetched, Error> {
        Err(Error::msg(format!("network is off ({})", request.url)))
    }
}
