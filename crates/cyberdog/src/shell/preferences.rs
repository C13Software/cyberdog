//! Shared desktop and native-regression engine preferences.

pub(crate) fn browser_preferences() -> servo::Preferences {
    servo::Preferences {
        network_http_cache_size: 128,
        // The pinned engine implements this API but leaves it disabled by
        // default. Modern lazy loading and NYT's application shell require it.
        dom_intersection_observer_enabled: true,
        ..Default::default()
    }
}
