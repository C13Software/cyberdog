//! Decoded HTTP response-body counters with a rolling one-second rate.
//! Core navigation owns one tracker; the desktop also uses one per resource.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct DownloadSnapshot {
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_second: f64,
    pub loading: bool,
    pub completed_duration_ms: Option<u64>,
    pub blocked_requests: u64,
    pub blocked_domains: Vec<String>,
}

pub struct DownloadProgress {
    state: Mutex<State>,
}

struct State {
    received: u64,
    total: Option<u64>,
    loading: bool,
    started: Instant,
    completed_duration_ms: Option<u64>,
    samples: VecDeque<(Instant, u64)>,
    blocked_requests: u64,
    blocked_domains: HashSet<String>,
}

impl Default for DownloadProgress {
    fn default() -> Self {
        Self::new(false)
    }
}

impl DownloadProgress {
    pub fn new(loading: bool) -> Self {
        Self {
            state: Mutex::new(State {
                received: 0,
                total: None,
                loading,
                started: Instant::now(),
                completed_duration_ms: None,
                samples: VecDeque::new(),
                blocked_requests: 0,
                blocked_domains: HashSet::new(),
            }),
        }
    }

    pub fn response_length(&self, length: Option<u64>) {
        let mut state = self.state.lock().unwrap();
        state.total = length.and_then(|length| state.received.checked_add(length));
    }

    pub fn received(&self, bytes: usize) {
        self.received_at(bytes as u64, Instant::now());
    }

    fn received_at(&self, bytes: u64, now: Instant) {
        let mut state = self.state.lock().unwrap();
        state.received = state.received.saturating_add(bytes);
        state.samples.push_back((now, bytes));
        while state
            .samples
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) > Duration::from_secs(1))
        {
            state.samples.pop_front();
        }
    }

    pub fn finish(&self) {
        let mut state = self.state.lock().unwrap();
        if state.loading {
            state.completed_duration_ms = Some(state.started.elapsed().as_millis() as u64);
        }
        state.loading = false;
    }

    pub fn blocked(&self, url: &url::Url) {
        let mut state = self.state.lock().unwrap();
        state.blocked_requests = state.blocked_requests.saturating_add(1);
        if let Some(host) = url.host_str() {
            state.blocked_domains.insert(host.to_ascii_lowercase());
        }
    }

    pub fn snapshot(&self) -> DownloadSnapshot {
        self.snapshot_at(Instant::now())
    }

    fn snapshot_at(&self, now: Instant) -> DownloadSnapshot {
        let state = self.state.lock().unwrap();
        let recent: u64 = state
            .samples
            .iter()
            .filter(|(at, _)| now.duration_since(*at) <= Duration::from_secs(1))
            .map(|(_, bytes)| *bytes)
            .sum();
        let period = now
            .duration_since(state.started)
            .as_secs_f64()
            .clamp(0.1, 1.0);
        let mut domains: Vec<_> = state.blocked_domains.iter().cloned().collect();
        domains.sort();
        DownloadSnapshot {
            received_bytes: state.received,
            total_bytes: state.total,
            // Keep the last second of completed transfers in aggregate rates.
            bytes_per_second: recent as f64 / period,
            loading: state.loading,
            completed_duration_ms: state.completed_duration_ms,
            blocked_requests: state.blocked_requests,
            blocked_domains: domains,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_bytes_keep_unknown_totals_and_rates_decay_when_idle() {
        let progress = DownloadProgress::new(true);
        let start = progress.state.lock().unwrap().started;
        progress.response_length(None);
        progress.received_at(1024, start + Duration::from_millis(200));
        let snapshot = progress.snapshot_at(start + Duration::from_millis(500));
        assert_eq!(snapshot.received_bytes, 1024);
        assert_eq!(snapshot.total_bytes, None);
        assert_eq!(snapshot.bytes_per_second, 2048.0);
        assert_eq!(
            progress
                .snapshot_at(start + Duration::from_secs(2))
                .bytes_per_second,
            0.0
        );
        progress.finish();
        assert!(!progress.snapshot().loading);
        let duration = progress.snapshot().completed_duration_ms;
        assert!(duration.is_some());
        progress.finish();
        assert_eq!(
            progress
                .snapshot_at(start + Duration::from_secs(30))
                .completed_duration_ms,
            duration
        );
    }

    #[test]
    fn redirect_bodies_aggregate_and_blocked_hosts_are_unique() {
        let progress = DownloadProgress::new(true);
        progress.response_length(Some(10));
        progress.received(10);
        progress.response_length(Some(20));
        progress.received(5);
        for url in [
            "https://ads.example/one",
            "https://ads.example/two",
            "https://metrics.example/pixel",
        ] {
            progress.blocked(&url::Url::parse(url).unwrap());
        }
        let snapshot = progress.snapshot();
        assert_eq!(snapshot.received_bytes, 15);
        assert_eq!(snapshot.total_bytes, Some(30));
        assert_eq!(snapshot.blocked_requests, 3);
        assert_eq!(snapshot.blocked_domains, ["ads.example", "metrics.example"]);
    }
}
