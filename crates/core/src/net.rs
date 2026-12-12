#[cfg(test)]
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use encoding_rs::Encoding;
use reqwest::blocking::Client;
use reqwest::header::{HeaderName, HeaderValue, CONTENT_TYPE, LOCATION};
use url::Url;

use crate::download::DownloadProgress;
use crate::error::Error;
use crate::policy::Policy;
use std::sync::Arc;

pub const NAV_LIMIT: usize = 8 * 1024 * 1024;
pub const SCRIPT_LIMIT: usize = 2 * 1024 * 1024;
pub(crate) const DEFAULT_USER_AGENT: &str = "CyberDog/0.1 (no-js)";
const MAX_HTTP_REDIRECTS: usize = 10;

pub struct FetchRequest<'a> {
    pub url: &'a Url,
    pub stop: &'a AtomicBool,
    pub headers: &'a [(String, String)],
    pub max_bytes: usize,
    pub timeout: Duration,
}

#[derive(Clone, Debug)]
pub struct Fetched {
    pub headers: Vec<(String, String)>,
    pub url: Url,
    pub status: u16,
    pub content_type: String,
    pub body: String,
    pub textual: bool,
}

/// One policy-approved network response. Redirect headers belong to the next
/// request, while response_headers belong to the response just received.
#[derive(Clone, Debug)]
pub(crate) enum FetchStep {
    Complete(Fetched),
    Redirect {
        url: Url,
        headers: Vec<(String, String)>,
        response_headers: Vec<(String, String)>,
        status: u16,
    },
}

pub trait Loader: Send + Sync {
    fn load(&self, request: &FetchRequest<'_>) -> Result<Fetched, Error>;

    /// Returns the response and whether its final request was POST.
    fn submit_form(
        &self,
        _form: &crate::FormSubmission,
        _stop: &AtomicBool,
        _policy: &Policy,
    ) -> Result<(Fetched, bool), Error> {
        Err(Error::msg("This loader does not support form submissions"))
    }

    fn for_navigation(&self, _progress: Arc<DownloadProgress>) -> Option<Arc<dyn Loader>> {
        None
    }

    /// Native upstream HTTP helpers are disabled for offline and fixture loaders.
    fn allows_upstream_network(&self) -> bool {
        false
    }

    fn load_step(&self, request: &FetchRequest<'_>, policy: &Policy) -> Result<FetchStep, Error> {
        self.load_with_policy(request, policy)
            .map(FetchStep::Complete)
    }

    fn load_with_policy(
        &self,
        request: &FetchRequest<'_>,
        policy: &Policy,
    ) -> Result<Fetched, Error> {
        check_policy(request.url, Some(policy))?;
        self.load(request)
    }
}

pub struct NetLoader {
    /// Taken in `Drop` and released on a plain thread. The blocking client owns
    /// a runtime, and dropping that runtime on a Tokio worker panics.
    client: Option<Client>,
    progress: Option<Arc<DownloadProgress>>,
}

impl NetLoader {
    pub fn new() -> Result<Self, Error> {
        // The blocking client builds a runtime. Doing that on a Tokio worker panics.
        let client = std::thread::spawn(build_client)
            .join()
            .map_err(|_| Error::msg("http client thread panicked"))??;
        Ok(Self {
            client: Some(client),
            progress: None,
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
    fn submit_form(
        &self,
        form: &crate::FormSubmission,
        stop: &AtomicBool,
        policy: &Policy,
    ) -> Result<(Fetched, bool), Error> {
        let mut current = form.validate()?;
        let started = Instant::now();
        let mut post = form.method == "POST";
        let mut visited = std::collections::HashSet::new();
        for _ in 0..=MAX_HTTP_REDIRECTS {
            if stop.load(Ordering::SeqCst) {
                return Err(Error::msg("stopped"));
            }
            if policy.blocks(&current) {
                if let Some(progress) = &self.progress {
                    progress.blocked(&current);
                }
                return Err(Error::msg("Form destination is blocked"));
            }
            if !visited.insert((current.clone(), post)) {
                return Err(Error::msg("redirect loop"));
            }
            let timeout = Duration::from_secs(20)
                .checked_sub(started.elapsed())
                .filter(|remaining| !remaining.is_zero())
                .ok_or_else(|| Error::msg("request timed out"))?;
            let request = FetchRequest {
                url: &current,
                stop,
                headers: &[],
                max_bytes: NAV_LIMIT,
                timeout,
            };
            match self.load_http_request(&request, true, post.then_some(form))? {
                HttpStep::Complete(fetched) => return Ok((fetched, post)),
                HttpStep::Redirect {
                    location, status, ..
                } => {
                    current = redirect_url(&current, &location)?;
                    // Browser semantics: 307/308 retain the body, 301/302/303
                    // turn a POST into a GET. Check policy before the next hop.
                    if matches!(status, 301 | 302 | 303) {
                        post = false;
                    }
                }
            }
        }
        Err(Error::msg("too many redirects"))
    }

    fn for_navigation(&self, progress: Arc<DownloadProgress>) -> Option<Arc<dyn Loader>> {
        Some(Arc::new(Self {
            client: self.client.clone(),
            progress: Some(progress),
        }))
    }
    fn allows_upstream_network(&self) -> bool {
        true
    }

    fn load_step(&self, request: &FetchRequest<'_>, policy: &Policy) -> Result<FetchStep, Error> {
        if request.stop.load(Ordering::SeqCst) {
            return Err(Error::msg("stopped"));
        }
        check_policy(request.url, Some(policy))?;
        match request.url.scheme() {
            "http" | "https" => match self.load_http_once(request, true)? {
                HttpStep::Complete(fetched) => Ok(FetchStep::Complete(fetched)),
                HttpStep::Redirect {
                    location,
                    headers: response_headers,
                    status,
                } => {
                    let url = redirect_url(request.url, &location)?;
                    let headers = redirect_headers(request.url, &url, request.headers);
                    Ok(FetchStep::Redirect {
                        url,
                        headers,
                        response_headers,
                        status,
                    })
                }
            },
            _ => self.load(request).map(FetchStep::Complete),
        }
    }
    fn load(&self, request: &FetchRequest<'_>) -> Result<Fetched, Error> {
        if request.stop.load(Ordering::SeqCst) {
            return Err(Error::msg("stopped"));
        }
        match request.url.scheme() {
            "file" => load_file(request.url, request.max_bytes),
            "http" | "https" => self.load_http(request, None),
            other => Err(Error::msg(format!("cannot fetch {other} URLs"))),
        }
    }

    fn load_with_policy(
        &self,
        request: &FetchRequest<'_>,
        policy: &Policy,
    ) -> Result<Fetched, Error> {
        check_policy(request.url, Some(policy))?;
        match request.url.scheme() {
            "http" | "https" => self.load_http(request, Some(policy)),
            _ => self.load(request),
        }
    }
}

impl NetLoader {
    fn load_http(
        &self,
        request: &FetchRequest<'_>,
        policy: Option<&Policy>,
    ) -> Result<Fetched, Error> {
        follow_http_redirects(request, policy, |request| {
            self.load_http_once(request, false)
        })
    }

    fn load_http_once(&self, request: &FetchRequest<'_>, observe: bool) -> Result<HttpStep, Error> {
        self.load_http_request(request, observe, None)
    }

    fn load_http_request(
        &self,
        request: &FetchRequest<'_>,
        observe: bool,
        form: Option<&crate::FormSubmission>,
    ) -> Result<HttpStep, Error> {
        let mut builder = self
            .client()?
            .request(
                if form.is_some() {
                    reqwest::Method::POST
                } else {
                    reqwest::Method::GET
                },
                request.url.clone(),
            )
            .timeout(request.timeout);
        if let Some(form) = form {
            builder = builder
                .header(CONTENT_TYPE, &form.content_type)
                .body(form.body.clone());
        }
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
        let response_headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_string(), value.to_string()))
            })
            .collect::<Vec<_>>();
        let final_url = response.url().clone();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = response.headers().get(LOCATION) {
                let location = location
                    .to_str()
                    .map_err(|_| Error::msg("redirect location is not valid text"))?;
                return Ok(HttpStep::Redirect {
                    location: location.to_string(),
                    headers: response_headers,
                    status,
                });
            }
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        if let Some(progress) = self.progress.as_ref().filter(|_| observe) {
            progress.response_length(response.content_length());
        }
        let mut reader =
            std::io::Read::take(response, (request.max_bytes as u64).saturating_add(1));
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            if request.stop.load(Ordering::SeqCst) {
                return Err(Error::msg("stopped"));
            }
            let read = std::io::Read::read(&mut reader, &mut chunk)?;
            if read == 0 {
                break;
            }
            if let Some(progress) = self.progress.as_ref().filter(|_| observe) {
                progress.received(read);
            }
            bytes.extend_from_slice(&chunk[..read]);
        }
        if bytes.len() > request.max_bytes {
            return Err(Error::msg("response exceeds the size limit"));
        }
        let textual = is_textual(&content_type, &bytes);
        let body = if textual {
            decode_body(&bytes, &content_type)
        } else {
            String::new()
        };
        Ok(HttpStep::Complete(Fetched {
            headers: response_headers,
            url: final_url,
            status,
            content_type,
            body,
            textual,
        }))
    }
}

enum HttpStep {
    Complete(Fetched),
    Redirect {
        location: String,
        headers: Vec<(String, String)>,
        status: u16,
    },
}

fn redirect_url(current: &Url, location: &str) -> Result<Url, Error> {
    let next = current
        .join(location)
        .map_err(|_| Error::msg("invalid redirect location"))?;
    if !matches!(next.scheme(), "http" | "https") {
        return Err(Error::msg(format!("cannot redirect to {}", next.scheme())));
    }
    Ok(next)
}

pub(crate) fn redirect_headers(
    current: &Url,
    next: &Url,
    headers: &[(String, String)],
) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(name, _)| {
            current.origin() == next.origin()
                || !matches!(
                    name.to_ascii_lowercase().as_str(),
                    "authorization" | "proxy-authorization" | "cookie" | "cookie2" | "host"
                )
        })
        .cloned()
        .collect()
}

fn check_policy(url: &Url, policy: Option<&Policy>) -> Result<(), Error> {
    if policy.is_some_and(|policy| policy.blocks(url)) {
        return Err(Error::msg(format!(
            "blocked {}",
            url.host_str().unwrap_or(url.as_str())
        )));
    }
    Ok(())
}

fn follow_http_redirects(
    request: &FetchRequest<'_>,
    policy: Option<&Policy>,
    mut fetch: impl FnMut(&FetchRequest<'_>) -> Result<HttpStep, Error>,
) -> Result<Fetched, Error> {
    let started = Instant::now();
    let mut current = request.url.clone();
    let mut headers = request.headers.to_vec();
    let mut visited = std::collections::HashSet::new();
    let mut redirects = 0;
    loop {
        if request.stop.load(Ordering::SeqCst) {
            return Err(Error::msg("stopped"));
        }
        check_policy(&current, policy)?;
        if !visited.insert(current.to_string()) {
            return Err(Error::msg("redirect loop"));
        }
        let timeout = request
            .timeout
            .checked_sub(started.elapsed())
            .filter(|timeout| !timeout.is_zero())
            .ok_or_else(|| Error::msg("request timed out"))?;
        let next_request = FetchRequest {
            url: &current,
            stop: request.stop,
            headers: &headers,
            max_bytes: request.max_bytes,
            timeout,
        };
        match fetch(&next_request)? {
            HttpStep::Complete(fetched) => {
                if request.stop.load(Ordering::SeqCst) {
                    return Err(Error::msg("stopped"));
                }
                return Ok(fetched);
            }
            HttpStep::Redirect { location, .. } => {
                redirects += 1;
                if redirects > MAX_HTTP_REDIRECTS {
                    return Err(Error::msg("too many redirects"));
                }
                let next = redirect_url(&current, &location)?;
                headers = redirect_headers(&current, &next, &headers);
                current = next;
            }
        }
    }
}

fn build_client() -> Result<Client, Error> {
    Ok(Client::builder()
        .user_agent(DEFAULT_USER_AGENT)
        // The application must approve every hop before any connection is made.
        .redirect(reqwest::redirect::Policy::none())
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
        headers: Vec::new(),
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

pub(crate) fn decode_body(bytes: &[u8], content_type: &str) -> String {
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
                headers: Vec::new(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn redirect(location: &str) -> HttpStep {
        HttpStep::Redirect {
            location: location.into(),
            headers: Vec::new(),
            status: 302,
        }
    }

    fn completed(url: &Url) -> HttpStep {
        HttpStep::Complete(Fetched {
            headers: Vec::new(),
            url: url.clone(),
            status: 200,
            content_type: "text/html".into(),
            body: "<p>Done</p>".into(),
            textual: true,
        })
    }

    #[test]
    fn default_step_preserves_response_headers_and_disables_native_network() {
        let mut fixture = MapLoader::new();
        fixture.insert("https://example.invalid/", "<p>Fixture</p>");
        fixture
            .pages
            .get_mut("https://example.invalid/")
            .unwrap()
            .headers = vec![
            ("set-cookie".into(), "first=1".into()),
            ("set-cookie".into(), "second=2".into()),
        ];
        let url = Url::parse("https://example.invalid/").unwrap();
        let request = FetchRequest {
            url: &url,
            stop: &AtomicBool::new(false),
            headers: &[],
            max_bytes: 1024,
            timeout: Duration::from_secs(1),
        };
        assert!(!fixture.allows_upstream_network());
        assert!(!OfflineLoader.allows_upstream_network());
        let FetchStep::Complete(response) =
            fixture.load_step(&request, &Policy::disabled()).unwrap()
        else {
            panic!("fixture must be a complete response")
        };
        assert_eq!(
            response.headers,
            [
                ("set-cookie".into(), "first=1".into()),
                ("set-cookie".into(), "second=2".into())
            ]
        );
    }

    #[test]
    fn blocked_redirect_target_is_never_requested() {
        let mut policy = Policy::disabled();
        policy.enabled = true;
        policy.list = std::sync::Arc::new(cyberdog_blocklist::BlockList::from_domains([
            "blocked.test",
        ]));
        let url = Url::parse("https://allowed.test/start").unwrap();
        let stop = AtomicBool::new(false);
        let request = FetchRequest {
            url: &url,
            stop: &stop,
            headers: &[],
            max_bytes: 1024,
            timeout: Duration::from_secs(1),
        };
        let mut visited = Vec::new();
        let result = follow_http_redirects(&request, Some(&policy), |request| {
            visited.push(request.url.to_string());
            Ok(redirect("https://blocked.test/pixel"))
        });
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("blocked blocked.test"));
        assert_eq!(visited, ["https://allowed.test/start"]);
    }

    #[test]
    fn relative_redirects_work_and_credentials_do_not_cross_origins() {
        let url = Url::parse("https://allowed.test/start").unwrap();
        let stop = AtomicBool::new(false);
        let headers = [
            ("Authorization".into(), "secret".into()),
            ("Cookie".into(), "session=secret".into()),
            ("X-Request".into(), "keep".into()),
        ];
        let request = FetchRequest {
            url: &url,
            stop: &stop,
            headers: &headers,
            max_bytes: 1024,
            timeout: Duration::from_secs(1),
        };
        let result = follow_http_redirects(&request, None, |request| match request.url.path() {
            "/start" => Ok(redirect("/second")),
            "/second" => {
                assert_eq!(request.headers.len(), 3);
                Ok(redirect("https://other.test/final"))
            }
            "/final" => {
                assert_eq!(request.url.host_str(), Some("other.test"));
                assert_eq!(request.headers, &[("X-Request".into(), "keep".into())]);
                Ok(completed(request.url))
            }
            _ => panic!("unexpected request"),
        })
        .unwrap();
        assert_eq!(result.url.as_str(), "https://other.test/final");
    }

    #[test]
    fn redirect_loops_and_long_chains_stop_before_another_fetch() {
        let url = Url::parse("https://allowed.test/0").unwrap();
        let stop = AtomicBool::new(false);
        let request = FetchRequest {
            url: &url,
            stop: &stop,
            headers: &[],
            max_bytes: 1024,
            timeout: Duration::from_secs(1),
        };
        let mut calls = 0;
        let result = follow_http_redirects(&request, None, |_| {
            calls += 1;
            Ok(redirect("/0"))
        });
        assert_eq!(result.unwrap_err().to_string(), "redirect loop");
        assert_eq!(calls, 1);

        calls = 0;
        let result = follow_http_redirects(&request, None, |_| {
            calls += 1;
            Ok(redirect(&format!("/{calls}")))
        });
        assert_eq!(result.unwrap_err().to_string(), "too many redirects");
        assert_eq!(calls, MAX_HTTP_REDIRECTS + 1);
    }

    #[test]
    fn redirect_cannot_read_local_files_and_cancelled_requests_do_not_fetch() {
        let url = Url::parse("https://allowed.test/start").unwrap();
        let stop = AtomicBool::new(false);
        let request = FetchRequest {
            url: &url,
            stop: &stop,
            headers: &[],
            max_bytes: 1024,
            timeout: Duration::from_secs(1),
        };
        let result =
            follow_http_redirects(&request, None, |_| Ok(redirect("file:///private/secret")));
        assert_eq!(result.unwrap_err().to_string(), "cannot redirect to file");
        stop.store(true, Ordering::SeqCst);
        let result = follow_http_redirects(&request, None, |_| {
            panic!("cancelled request must not fetch")
        });
        assert_eq!(result.unwrap_err().to_string(), "stopped");
    }
}
