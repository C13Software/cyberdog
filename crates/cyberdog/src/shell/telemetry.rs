//! Browser-owned measurements, independent of website JavaScript.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

use servo::{JSValue, LoadStatus, WebView};

pub(crate) const DATA_SCOPE_NOTE: &str = "Decoded response-body bytes for HTML, images, CSS and fonts on script-free pages. Excludes HTTP/TLS overhead and private FixScript helper requests. Total covers resources discovered so far and can grow; ? means an active response has no known length. Live JavaScript pages use Servo networking, whose byte counters are unavailable.";
pub(crate) const BLOCK_SCOPE_NOTE: &str = "Resources prevented combines network requests denied with unique HTTP(S) resource URLs removed from source markup before loading. Domains can still serve other allowed resources. This does not estimate requests that disabled JavaScript would have generated, CSS references, responsive-image alternatives, or private FixScript helper requests.";

pub(crate) use cyberdog_core::PageActivity as FooterSnapshot;

pub(crate) struct ResourceTelemetry {
    document_url: String,
    epoch: u64,
    requested: u64,
    blocked: u64,
    blocked_domains: BTreeSet<String>,
    loading: bool,
    started: Instant,
    completed: Option<Instant>,
    pending_images: u64,
    query_pending: bool,
    last_query: Option<Instant>,
}

impl ResourceTelemetry {
    pub(crate) fn new(document_url: String) -> Self {
        Self {
            document_url,
            epoch: 0,
            requested: 0,
            blocked: 0,
            blocked_domains: BTreeSet::new(),
            loading: true,
            started: Instant::now(),
            completed: None,
            pending_images: 0,
            query_pending: false,
            last_query: None,
        }
    }

    pub(crate) fn reset(&mut self, document_url: String) {
        let epoch = self.epoch.wrapping_add(1);
        *self = Self::new(document_url);
        self.epoch = epoch;
    }

    pub(crate) fn set_document_url(&mut self, url: String) {
        self.document_url = url;
    }

    pub(crate) fn load_status(&mut self, status: LoadStatus) {
        if status == LoadStatus::Started {
            self.reset(self.document_url.clone());
        }
        self.loading = !matches!(status, LoadStatus::Complete | LoadStatus::Stopped);
        match status {
            LoadStatus::Complete => {
                self.completed.get_or_insert_with(Instant::now);
            }
            LoadStatus::Stopped => self.completed = None,
            _ => {}
        }
        if !self.loading {
            self.pending_images = 0;
        }
    }

    pub(crate) fn resource(&mut self, url: &url::Url, blocked: bool) {
        if blocked {
            self.blocked = self.blocked.saturating_add(1);
            if let Some(host) = url.host_str() {
                self.blocked_domains.insert(host.to_ascii_lowercase());
            }
        } else {
            self.requested = self.requested.saturating_add(1);
        }
    }

    pub(crate) fn snapshot(
        &self,
        download: cyberdog_core::DownloadSnapshot,
        memory_bytes: Option<u64>,
    ) -> FooterSnapshot {
        let mut blocked_domains = self.blocked_domains.clone();
        blocked_domains.extend(download.blocked_domains);
        FooterSnapshot {
            load_duration_ms: (!download.loading && !self.loading)
                .then(|| {
                    self.completed.map(|end| {
                        (end.duration_since(self.started).as_millis() as u64)
                            .saturating_add(download.completed_duration_ms.unwrap_or(0))
                    })
                })
                .flatten(),
            memory_bytes,
            javascript_enabled: false,
            can_go_back: false,
            can_go_forward: false,
            live_url: None,
            live_title: None,
            received_bytes: download.received_bytes,
            total_bytes: if download.loading {
                download.total_bytes
            } else {
                Some(download.received_bytes)
            },
            bytes_per_second: download.bytes_per_second,
            main_loading: download.loading,
            resource_requests: self.requested,
            pending_images: self.pending_images,
            resources_loading: self.loading,
            blocked_requests: download.blocked_requests.saturating_add(self.blocked),
            blocked_domains: blocked_domains.into_iter().collect(),
        }
    }

    pub(crate) fn poll(state: &Rc<RefCell<Self>>, view: &WebView, wake: impl FnOnce() + 'static) {
        let epoch = {
            let mut state = state.borrow_mut();
            if state.query_pending
                || state
                    .last_query
                    .is_some_and(|last| last.elapsed() < Duration::from_millis(200))
            {
                return;
            }
            if !state.loading && state.last_query.is_some() {
                return;
            }
            state.query_pending = true;
            state.last_query = Some(Instant::now());
            state.epoch
        };
        let weak = Rc::downgrade(state);
        view.evaluate_javascript(PENDING_IMAGES_SCRIPT, move |result| {
            let Some(state) = weak.upgrade() else { return; };
            let mut state = state.borrow_mut();
            if state.epoch != epoch { return; }
            state.query_pending = false;
            if let Ok(JSValue::Object(mut values)) = result {
                let same_document = matches!(values.remove("url"), Some(JSValue::String(url)) if without_fragment(&url) == without_fragment(&state.document_url));
                if same_document {
                    if let Some(JSValue::Number(count)) = values.remove("images") {
                        if count.is_finite() && count >= 0.0 { state.pending_images = count.min(1_000_000.0) as u64; }
                    }
                }
            }
            drop(state);
            wake();
        });
    }
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

const PENDING_IMAGES_SCRIPT: &str = "(() => ({url:location.href,images:Array.from(document.images).filter(image=>!image.complete).length}))()";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_load_time_includes_fetch_and_stays_frozen_until_navigation() {
        let mut state = ResourceTelemetry::new("https://test.invalid/".into());
        let start = state.started;
        state.completed = Some(start + Duration::from_millis(750));
        state.loading = false;
        let download = cyberdog_core::DownloadSnapshot {
            completed_duration_ms: Some(250),
            ..Default::default()
        };
        assert_eq!(
            state.snapshot(download.clone(), None).load_duration_ms,
            Some(1000)
        );
        state.resource(
            &url::Url::parse("https://test.invalid/background").unwrap(),
            false,
        );
        state.load_status(LoadStatus::Complete);
        assert_eq!(state.snapshot(download, None).load_duration_ms, Some(1000));
        state.load_status(LoadStatus::Started);
        assert!(state
            .snapshot(Default::default(), None)
            .load_duration_ms
            .is_none());
        state.load_status(LoadStatus::Stopped);
        assert!(state
            .snapshot(Default::default(), None)
            .load_duration_ms
            .is_none());
    }

    #[test]
    fn blocked_domains_deduplicate_but_requests_and_tabs_remain_separate() {
        let mut first = ResourceTelemetry::new("cdpage://view/1".into());
        for path in ["one", "two"] {
            first.resource(
                &url::Url::parse(&format!("https://ads.example/{path}")).unwrap(),
                true,
            );
        }
        first.resource(
            &url::Url::parse("https://static.example/image.png").unwrap(),
            false,
        );
        let snapshot = first.snapshot(cyberdog_core::DownloadSnapshot::default(), Some(12));
        assert_eq!(snapshot.blocked_requests, 2);
        assert_eq!(snapshot.blocked_domains, ["ads.example"]);
        assert_eq!(snapshot.resource_requests, 1);
        assert_eq!(snapshot.memory_bytes, Some(12));
        let second = ResourceTelemetry::new("cdpage://view/2".into());
        assert_eq!(
            second.snapshot(Default::default(), None).blocked_requests,
            0
        );
        first.reset("cdpage://view/3".into());
        assert_eq!(first.snapshot(Default::default(), None).blocked_requests, 0);
    }

    #[test]
    fn prevention_includes_cleanup_but_live_javascript_excludes_old_source_counts() {
        let privacy = cyberdog_core::PrivacyMetrics {
            removed_resource_urls: vec![
                "https://ads.example/frame".into(),
                "https://cdn.example/app.js".into(),
            ],
            removed_resource_domains: vec!["ads.example".into(), "cdn.example".into()],
            ..Default::default()
        };
        let mut snapshot = FooterSnapshot {
            blocked_requests: 1,
            blocked_domains: vec!["ads.example".into()],
            ..Default::default()
        };
        assert_eq!(snapshot.prevented_resources(&privacy), 3);
        assert_eq!(
            snapshot.prevented_domains(&privacy),
            ["ads.example", "cdn.example"]
        );
        snapshot.javascript_enabled = true;
        assert_eq!(snapshot.prevented_resources(&privacy), 1);
        assert_eq!(snapshot.prevented_domains(&privacy), ["ads.example"]);
    }
}
