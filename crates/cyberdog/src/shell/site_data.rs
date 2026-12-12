//! Clear the storage categories exposed by Servo's public embedder API.

pub(crate) fn clear(
    servo: &servo::Servo,
    options: &cyberdog_core::ClearData,
) -> cyberdog_core::ClearDataResult {
    let mut result = cyberdog_core::ClearDataResult::default();
    if options.cache {
        servo.network_manager().clear_cache();
        result.cache = "cleared".into();
    }
    if options.site_data {
        let manager = servo.site_data_manager();
        let names: Vec<_> = manager
            .site_data(servo::StorageType::all())
            .into_iter()
            .map(|site| site.name())
            .collect();
        let refs: Vec<_> = names.iter().map(String::as_str).collect();
        manager.clear_site_data(&refs, servo::StorageType::all());
        manager.clear_cookies(None);
        result.site_data = "cleared".into();
    }
    result
}
