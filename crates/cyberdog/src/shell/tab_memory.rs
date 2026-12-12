//! Actual allocations that Servo can attribute to an individual document.
//!
//! This is a measured subtotal, not process RSS apportioned across tabs. The
//! shared renderer, GPU allocations, thread stacks and unreported allocations
//! cannot be assigned accurately through Servo's current embedder API.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use servo::profile_traits::mem::{MemoryReportResult, ReportKind};
use servo_base::generic_channel::GenericCallback;

const INTERVAL: Duration = Duration::from_secs(2);

pub(crate) const SCOPE_NOTE: &str = "Measured tab allocation subtotal: DOM, layout and image-cache allocations reported by Servo. Excludes shared renderer memory, GPU allocations, thread stacks and allocations Servo cannot attribute to this document. This is not total process RAM.";

#[derive(Default)]
struct ReportState {
    in_flight: bool,
    by_document: HashMap<String, u64>,
}

pub(crate) struct TabMemory {
    state: Arc<Mutex<ReportState>>,
    last_requested: Option<Instant>,
}

impl TabMemory {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(ReportState::default())),
            last_requested: None,
        }
    }

    /// The page's unique presentation URL avoids merging tabs visiting the
    /// same public website and invalidates measurements after navigation.
    pub(crate) fn bytes_for(&self, presentation_url: &str) -> Option<u64> {
        self.state
            .lock()
            .unwrap()
            .by_document
            .get(presentation_url)
            .copied()
    }

    /// Request one asynchronous report for all current tabs. At most one can
    /// be pending and a completed report is refreshed no faster than two seconds.
    /// `wake` must schedule a redraw or send a lightweight embedder event.
    pub(crate) fn request_if_due(
        &mut self,
        servo: &servo::Servo,
        document_urls: Vec<String>,
        wake: impl Fn() + Send + 'static,
    ) {
        let now = Instant::now();
        if document_urls.is_empty()
            || self
                .last_requested
                .is_some_and(|last| now.duration_since(last) < INTERVAL)
        {
            return;
        }
        {
            let mut state = self.state.lock().unwrap();
            if state.in_flight {
                return;
            }
            state.in_flight = true;
        }
        self.last_requested = Some(now);
        let state = self.state.clone();
        let callback = GenericCallback::new(move |report: Result<MemoryReportResult, _>| {
            let by_document = report
                .ok()
                .map(|report| allocations_by_document(&report, &document_urls))
                .unwrap_or_default();
            {
                let mut state = state.lock().unwrap();
                state.by_document = by_document;
                state.in_flight = false;
            }
            wake();
        });
        match callback {
            Ok(callback) => servo.create_memory_report(callback),
            Err(_) => self.state.lock().unwrap().in_flight = false,
        }
    }

    /// No timer is needed while a report is pending: its callback wakes the UI.
    pub(crate) fn next_refresh(&self) -> Option<Instant> {
        if self.state.lock().unwrap().in_flight {
            None
        } else {
            Some(
                self.last_requested
                    .map_or_else(Instant::now, |last| last + INTERVAL),
            )
        }
    }
}

fn allocations_by_document(
    result: &MemoryReportResult,
    document_urls: &[String],
) -> HashMap<String, u64> {
    let mut by_document = HashMap::new();
    for url in document_urls {
        let Ok(mut document_url) = url::Url::parse(url) else {
            continue;
        };
        document_url.set_fragment(None);
        let prefix = format!("url({url})");
        let mut unique = BTreeMap::<(u32, Vec<String>), u64>::new();
        for process in &result.results {
            for report in &process.reports {
                if matches!(report.kind, ReportKind::NonExplicitSize) {
                    continue;
                }
                let report_url = report
                    .path
                    .first()
                    .and_then(|root| root.strip_prefix("url(")?.strip_suffix(')'))
                    .and_then(|url| url::Url::parse(url).ok());
                let Some(mut report_url) = report_url else {
                    continue;
                };
                report_url.set_fragment(None);
                if report_url != document_url {
                    continue;
                }
                // Reporters can overlap. Do not count an identical allocation
                // path twice or combine a parent aggregate with its children.
                let mut path = report.path.clone();
                path[0] = prefix.clone();
                unique
                    .entry((process.pid, path))
                    .and_modify(|size| *size = (*size).max(report.size as u64))
                    .or_insert(report.size as u64);
            }
        }
        if unique.is_empty() {
            continue;
        }
        let total = unique.iter().fold(0u64, |total, ((pid, path), size)| {
            let is_parent = unique.keys().any(|(other_pid, child)| {
                other_pid == pid && child.len() > path.len() && child.starts_with(path)
            });
            if is_parent {
                total
            } else {
                total.saturating_add(*size)
            }
        });
        by_document.insert(url.clone(), total);
    }
    by_document
}

#[cfg(test)]
mod tests {
    use super::*;
    use servo::profile_traits::mem::{MemoryReport, Report};

    fn report(path: &[&str], bytes: usize) -> Report {
        Report {
            path: path.iter().map(|part| (*part).to_owned()).collect(),
            kind: ReportKind::ExplicitJemallocHeapSize,
            size: bytes,
        }
    }

    #[test]
    fn exact_presentation_urls_separate_tabs_and_exclude_shared_process_memory() {
        let result = MemoryReportResult {
            results: vec![MemoryReport {
                pid: 100,
                is_main_process: true,
                reports: vec![
                    report(&["url(cdpage://view/1)", "layout", "boxes"], 20),
                    report(&["url(cdpage://view/10)", "layout", "boxes"], 300),
                    report(&["url(https://example.com/)", "dom"], 900),
                    report(&["webrender", "textures"], 1_000_000),
                    Report {
                        path: vec!["resident".into()],
                        kind: ReportKind::NonExplicitSize,
                        size: 9_000_000,
                    },
                ],
            }],
        };
        let values = allocations_by_document(
            &result,
            &[
                "cdpage://view/1".into(),
                "cdpage://view/10".into(),
                "cdpage://view/2".into(),
            ],
        );
        assert_eq!(values["cdpage://view/1"], 20);
        assert_eq!(values["cdpage://view/10"], 300);
        assert!(!values.contains_key("cdpage://view/2"));
    }

    #[test]
    fn duplicate_paths_and_parent_aggregates_do_not_inflate_tab_allocations() {
        let result = MemoryReportResult {
            results: vec![MemoryReport {
                pid: 100,
                is_main_process: true,
                reports: vec![
                    report(&["url(cdpage://view/1)", "dom"], 100),
                    report(&["url(cdpage://view/1)", "dom", "elements"], 30),
                    report(&["url(cdpage://view/1)", "dom", "elements"], 30),
                    report(&["url(cdpage://view/1)", "dom", "text"], 40),
                    report(&["url(cdpage://view/1)", "image-cache", "cache"], 50),
                ],
            }],
        };
        let values = allocations_by_document(&result, &["cdpage://view/1".into()]);
        assert_eq!(values["cdpage://view/1"], 120);
    }

    #[test]
    fn fragment_navigation_keeps_memory_but_other_document_versions_do_not_match() {
        let result = MemoryReportResult {
            results: vec![MemoryReport {
                pid: 100,
                is_main_process: true,
                reports: vec![
                    report(&["url(cdpage://view/1#part)", "dom", "elements"], 30),
                    report(
                        &["url(cdpage://view/1?version=other)", "dom", "elements"],
                        500,
                    ),
                    report(&["url(cdpage://view/10#part)", "dom", "elements"], 900),
                ],
            }],
        };
        let values = allocations_by_document(&result, &["cdpage://view/1".into()]);
        assert_eq!(values["cdpage://view/1"], 30);
    }
}
