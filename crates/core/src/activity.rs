//! Measurements supplied by the desktop renderer; absent in API-only mode.

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct PageActivity {
    /// Initial navigation through main-document load completion; excludes later background work.
    pub load_duration_ms: Option<u64>,
    pub memory_bytes: Option<u64>,
    pub javascript_enabled: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub live_url: Option<String>,
    pub live_title: Option<String>,
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
    pub bytes_per_second: f64,
    pub main_loading: bool,
    pub resource_requests: u64,
    pub pending_images: u64,
    pub resources_loading: bool,
    pub blocked_requests: u64,
    pub blocked_domains: Vec<String>,
}

impl PageActivity {
    pub fn prevented_resources(&self, privacy: &crate::PrivacyMetrics) -> u64 {
        self.blocked_requests
            .saturating_add(if self.javascript_enabled {
                0
            } else {
                privacy.removed_resource_urls.len() as u64
            })
    }

    pub fn prevented_domains(&self, privacy: &crate::PrivacyMetrics) -> Vec<String> {
        let mut domains = self.blocked_domains.clone();
        if !self.javascript_enabled {
            domains.extend(privacy.removed_resource_domains.iter().cloned());
        }
        domains.sort();
        domains.dedup();
        domains
    }

    pub fn add_resources(&mut self, resources: crate::DownloadSnapshot) {
        self.received_bytes = self.received_bytes.saturating_add(resources.received_bytes);
        self.total_bytes = self
            .total_bytes
            .zip(resources.total_bytes)
            .map(|(a, b)| a.saturating_add(b));
        self.bytes_per_second += resources.bytes_per_second;
        self.resources_loading |= resources.loading;
        if self.resources_loading {
            self.load_duration_ms = None;
        }
        self.blocked_requests += resources.blocked_requests;
        self.blocked_domains.extend(resources.blocked_domains);
        self.blocked_domains.sort();
        self.blocked_domains.dedup();
    }
}
