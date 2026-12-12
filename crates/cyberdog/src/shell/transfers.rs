//! Measured HTTP body progress for script-free renderer resources. Keep native
//! Servo networking for live JS pages (cookies, POST bodies, fetch and XHR).

use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use cyberdog_core::{Browser, DownloadProgress, DownloadSnapshot};
use servo::{WebResourceLoad, WebResourceRequest, WebResourceResponse};

const MAX_BODY: usize = 64 * 1024 * 1024;
type Response = Result<(WebResourceResponse, Vec<u8>), String>;

struct Job {
    id: u64,
    request: WebResourceRequest,
    progress: Arc<DownloadProgress>,
    cancelled: Arc<AtomicBool>,
    deliver: mpsc::SyncSender<(u64, Response)>,
}

pub(crate) struct ResourceLoader {
    jobs: mpsc::SyncSender<Job>,
}

impl ResourceLoader {
    pub(crate) fn new(browser: Arc<Browser>, wake: super::Waker) -> Result<Self, String> {
        let client = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|error| error.to_string())?;
        let (jobs, receive) = mpsc::sync_channel::<Job>(512);
        let receive = Arc::new(Mutex::new(receive));
        // Bound concurrent requests, worker threads and completed response buffers.
        for _ in 0..6 {
            let receive = receive.clone();
            let browser = browser.clone();
            let client = client.clone();
            let wake = wake.clone();
            std::thread::spawn(move || loop {
                let job = receive.lock().unwrap().recv();
                let Ok(job) = job else { break };
                let result = fetch(&client, &browser, &job);
                job.progress.finish();
                let _ = job.deliver.send((job.id, result));
                wake.wake_up();
            });
        }
        Ok(Self { jobs })
    }
}

pub(crate) struct Transfers {
    cancelled: Arc<AtomicBool>,
    progress: Vec<Arc<DownloadProgress>>,
    pending: HashMap<u64, WebResourceLoad>,
    deliver: mpsc::SyncSender<(u64, Response)>,
    delivered: mpsc::Receiver<(u64, Response)>,
}

impl Transfers {
    pub(crate) fn new() -> Self {
        let (deliver, delivered) = mpsc::sync_channel(6);
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            progress: Vec::new(),
            pending: HashMap::new(),
            deliver,
            delivered,
        }
    }

    pub(crate) fn load(&mut self, loader: &ResourceLoader, load: WebResourceLoad) {
        if self.cancelled.load(Ordering::Relaxed) {
            cancel(load);
            return;
        }
        let id = self.progress.len() as u64;
        let progress = Arc::new(DownloadProgress::new(true));
        let job = Job {
            id,
            request: load.request().clone(),
            progress: progress.clone(),
            cancelled: self.cancelled.clone(),
            deliver: self.deliver.clone(),
        };
        if loader.jobs.try_send(job).is_err() {
            cancel(load);
            return;
        }
        self.progress.push(progress);
        self.pending.insert(id, load);
    }

    pub(crate) fn drain(&mut self) {
        while let Ok((id, result)) = self.delivered.try_recv() {
            let Some(load) = self.pending.remove(&id) else {
                continue;
            };
            match result {
                Ok((response, body)) if !self.cancelled.load(Ordering::Relaxed) => {
                    let mut intercepted = load.intercept(response);
                    intercepted.send_body_data(body);
                    intercepted.finish();
                }
                _ => cancel(load),
            }
        }
    }

    pub(crate) fn stop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
        for (_, load) in self.pending.drain() {
            cancel(load);
        }
        for progress in &self.progress {
            progress.finish();
        }
    }

    pub(crate) fn snapshot(&self) -> DownloadSnapshot {
        aggregate(self.progress.iter().map(|progress| progress.snapshot()))
    }
}

impl Drop for Transfers {
    fn drop(&mut self) {
        self.stop();
    }
}

fn cancel(load: WebResourceLoad) {
    let url = load.request().url.as_url().clone();
    load.intercept(WebResourceResponse::new(url)).cancel();
}

fn aggregate(progress: impl Iterator<Item = DownloadSnapshot>) -> DownloadSnapshot {
    let mut combined = DownloadSnapshot {
        total_bytes: Some(0),
        ..Default::default()
    };
    for item in progress {
        combined.received_bytes += item.received_bytes;
        combined.bytes_per_second += item.bytes_per_second;
        combined.loading |= item.loading;
        combined.total_bytes = combined
            .total_bytes
            .zip(if item.loading {
                item.total_bytes
            } else {
                Some(item.received_bytes)
            })
            .map(|(a, b)| a.saturating_add(b));
        combined.blocked_requests += item.blocked_requests;
        combined.blocked_domains.extend(item.blocked_domains);
    }
    combined.blocked_domains.sort();
    combined.blocked_domains.dedup();
    combined
}

fn fetch(client: &reqwest::blocking::Client, browser: &Browser, job: &Job) -> Response {
    let started = Instant::now();
    let mut url = job.request.url.as_url().clone();
    let mut headers = job.request.headers.clone();
    for _ in 0..=10 {
        if job.cancelled.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        if browser.is_url_blocked(&url) {
            job.progress.blocked(&url);
            return Err("blocked".into());
        }
        if !matches!(url.scheme(), "http" | "https") {
            return Err("unsupported redirect".into());
        }
        headers.remove(http::header::HOST);
        headers.remove(http::header::CONTENT_LENGTH);
        let timeout = Duration::from_secs(30)
            .checked_sub(started.elapsed())
            .filter(|remaining| !remaining.is_zero())
            .ok_or("resource timed out")?;
        let mut response = client
            .request(job.request.method.clone(), url.clone())
            .timeout(timeout)
            .headers(headers.clone())
            .send()
            .map_err(|error| error.to_string())?;
        if response.status().is_redirection() {
            if let Some(location) = response
                .headers()
                .get(http::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            {
                let next = url.join(location).map_err(|error| error.to_string())?;
                if next.origin() != url.origin() {
                    headers.remove(http::header::AUTHORIZATION);
                    headers.remove(http::header::PROXY_AUTHORIZATION);
                    headers.remove(http::header::COOKIE);
                }
                url = next;
                continue;
            }
        }
        let mut metadata = WebResourceResponse::new(url);
        metadata.status_code = response.status();
        metadata.status_message = response
            .status()
            .canonical_reason()
            .unwrap_or("")
            .as_bytes()
            .to_vec();
        metadata.headers = response.headers().clone();
        job.progress.response_length(response.content_length());
        let mut body = Vec::new();
        let mut chunk = [0; 32 * 1024];
        loop {
            if job.cancelled.load(Ordering::Relaxed) {
                return Err("stopped".into());
            }
            let read = response
                .read(&mut chunk)
                .map_err(|error| error.to_string())?;
            if read == 0 {
                break;
            }
            job.progress.received(read);
            if body.len().saturating_add(read) > MAX_BODY {
                return Err("resource exceeds 64 MiB".into());
            }
            body.extend_from_slice(&chunk[..read]);
        }
        return Ok((metadata, body));
    }
    Err("too many redirects".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_active_length_does_not_invent_a_total_and_completed_bytes_are_retained() {
        let known = DownloadSnapshot {
            received_bytes: 25,
            total_bytes: Some(150),
            loading: true,
            bytes_per_second: 10.0,
            ..Default::default()
        };
        let unknown = DownloadSnapshot {
            received_bytes: 50,
            loading: true,
            ..Default::default()
        };
        let result = aggregate([known.clone(), unknown.clone()].into_iter());
        assert_eq!(result.received_bytes, 75);
        assert_eq!(result.total_bytes, None);
        assert_eq!(result.bytes_per_second, 10.0);
        let result = aggregate(
            [
                known,
                DownloadSnapshot {
                    loading: false,
                    ..unknown
                },
            ]
            .into_iter(),
        );
        assert_eq!(result.total_bytes, Some(200));
        assert!(result.loading);
    }
}
