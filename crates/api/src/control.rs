//! Own the authenticated listener and profile settings without a Browser cycle.
use cyberdog_core::{AgentApiAction, AgentApiResult, AgentApiState, Browser, Error};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Serialize, Deserialize)]
struct Config {
    startup_enabled: bool,
    #[serde(default)]
    mcp_enabled: bool,
    key: String,
}
struct Inner {
    config: Config,
    server: Option<crate::ApiServer>,
    port: u16,
}
pub struct ApiControl {
    browser: Arc<Browser>,
    path: PathBuf,
    environment_key: Option<String>,
    inner: Mutex<Inner>,
}
impl ApiControl {
    pub fn new(
        browser: Arc<Browser>,
        profile: &Path,
        port: u16,
        environment_key: Option<String>,
    ) -> Result<Arc<Self>, Error> {
        let path = profile.join("agent-api.json");
        if let Ok(metadata) = std::fs::symlink_metadata(&path) {
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                return Err(Error::msg("agent-api.json must be a regular profile file"));
            }
        }
        let config: Config = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let config = Config {
                    startup_enabled: true,
                    mcp_enabled: false,
                    key: generate_key()?,
                };
                save(&path, &config)?;
                config
            }
            Err(error) => return Err(error.into()),
        };
        if config.key.len() < 32 {
            return Err(Error::msg(
                "Saved API key is invalid; agent-api.json must contain a generated key",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        let control = Arc::new(Self {
            browser: browser.clone(),
            path,
            environment_key,
            inner: Mutex::new(Inner {
                config,
                server: None,
                port,
            }),
        });
        let weak = Arc::downgrade(&control);
        browser.set_agent_api_handler(Arc::new(move |action| {
            weak.upgrade()
                .ok_or_else(|| Error::msg("API controller closed"))?
                .apply(action)
        }));
        browser.set_agent_api_state(control.state());
        Ok(control)
    }
    fn state_locked(&self, inner: &Inner) -> AgentApiState {
        AgentApiState {
            available: true,
            enabled: inner.server.is_some(),
            startup_enabled: inner.config.startup_enabled,
            mcp_enabled: inner.config.mcp_enabled,
            port: inner
                .server
                .as_ref()
                .map_or(inner.port, |server| server.port),
            key_from_environment: self.environment_key.is_some(),
        }
    }
    pub fn state(&self) -> AgentApiState {
        self.state_locked(&self.inner.lock().unwrap())
    }
    pub fn apply(&self, action: AgentApiAction) -> Result<AgentApiResult, Error> {
        let mut inner = self.inner.lock().unwrap();
        let mut key = None;
        match action {
            AgentApiAction::Enable(enabled) => {
                if enabled && inner.server.is_none() {
                    let token = self
                        .environment_key
                        .as_ref()
                        .unwrap_or(&inner.config.key)
                        .clone();
                    let server = crate::spawn(self.browser.clone(), inner.port, Some(token))?;
                    inner.port = server.port;
                    inner.server = Some(server);
                } else if !enabled {
                    inner.server.take();
                }
            }
            AgentApiAction::Startup(enabled) => {
                let mut config = inner.config.clone();
                config.startup_enabled = enabled;
                save(&self.path, &config)?;
                inner.config = config;
            }
            AgentApiAction::Mcp(enabled) => {
                let mut config = inner.config.clone();
                config.mcp_enabled = enabled;
                save(&self.path, &config)?;
                inner.config = config;
            }
            AgentApiAction::RevealKey => {
                key = Some(
                    self.environment_key
                        .as_ref()
                        .unwrap_or(&inner.config.key)
                        .clone(),
                );
            }
            AgentApiAction::GenerateKey => {
                if self.environment_key.is_some() {
                    return Err(Error::msg("The API key is supplied by CYBERDOG_TOKEN. Change that environment variable and restart to rotate it."));
                }
                let mut config = inner.config.clone();
                config.key = generate_key()?;
                save(&self.path, &config)?;
                let was_enabled = inner.server.take().is_some();
                inner.config = config;
                key = Some(inner.config.key.clone());
                if was_enabled {
                    match crate::spawn(
                        self.browser.clone(),
                        inner.port,
                        Some(inner.config.key.clone()),
                    ) {
                        Ok(server) => inner.server = Some(server),
                        Err(error) => {
                            let state = self.state_locked(&inner);
                            drop(inner);
                            self.browser.set_agent_api_state(state);
                            return Err(Error::msg(format!(
                                "Key regenerated, but the API could not restart: {error}"
                            )));
                        }
                    }
                }
            }
        }
        let state = self.state_locked(&inner);
        drop(inner);
        self.browser.set_agent_api_state(state.clone());
        Ok(AgentApiResult { state, key })
    }
}
fn generate_key() -> Result<String, Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| Error::msg(format!("Could not generate API key: {error}")))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
fn save(path: &Path, config: &Config) -> Result<(), Error> {
    use std::io::Write;
    let temporary = path.with_extension(format!("tmp-{}", generate_key()?));
    let result = (|| -> Result<(), Error> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(config)?)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    #[test]
    fn old_profiles_keep_mcp_disabled_until_opted_in() {
        let config: Config = serde_json::from_value(serde_json::json!({"startup_enabled":true,"key":"existing-profile-key"})).unwrap();
        assert!(!config.mcp_enabled);
    }
    fn request(port: u16, path: &str, key: Option<&str>) -> String {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let auth = key
            .map(|key| format!("X-Cyberdog-Token: {key}\r\n"))
            .unwrap_or_default();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}Connection: close\r\n\r\n"
        )
        .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        text
    }
    #[test]
    fn listener_toggle_rotation_and_startup_settings_are_persistent_and_authenticated() {
        let dir = std::env::temp_dir().join(format!(
            "cyberdog-api-control-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let browser = Browser::open(&dir).unwrap();
        let control = ApiControl::new(browser.clone(), &dir, 0, None).unwrap();
        assert!(!control.state().enabled);
        assert!(!control.state().mcp_enabled);
        let first = control
            .apply(AgentApiAction::RevealKey)
            .unwrap()
            .key
            .unwrap();
        assert_eq!(first.len(), 64);
        let state = control.apply(AgentApiAction::Enable(true)).unwrap().state;
        assert!(request(state.port, "/health", None).starts_with("HTTP/1.1 200"));
        assert!(request(state.port, "/tabs", None).starts_with("HTTP/1.1 401"));
        assert!(request(state.port, "/tabs", Some(&first)).starts_with("HTTP/1.1 200"));
        let public = request(state.port, "/api", Some(&first));
        assert!(!public.contains(&first));
        let mut websocket = std::net::TcpStream::connect(("127.0.0.1", state.port)).unwrap();
        websocket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        write!(websocket,"GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nX-Cyberdog-Token: {first}\r\n\r\n",state.port).unwrap();
        let mut headers = Vec::new();
        let mut byte = [0];
        while !headers.ends_with(b"\r\n\r\n") {
            websocket.read_exact(&mut byte).unwrap();
            headers.push(byte[0]);
            assert!(headers.len() < 8192);
        }
        assert!(headers.starts_with(b"HTTP/1.1 101"));
        let second = control
            .apply(AgentApiAction::GenerateKey)
            .unwrap()
            .key
            .unwrap();
        assert!(first != second);
        match websocket.read(&mut byte) {
            Ok(0) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                ) => {}
            other => panic!("Old authenticated WebSocket survived rotation: {other:?}"),
        }
        assert!(request(state.port, "/tabs", Some(&first)).starts_with("HTTP/1.1 401"));
        assert!(request(state.port, "/tabs", Some(&second)).starts_with("HTTP/1.1 200"));
        control.apply(AgentApiAction::Startup(false)).unwrap();
        control.apply(AgentApiAction::Mcp(true)).unwrap();
        control.apply(AgentApiAction::Enable(false)).unwrap();
        assert!(std::net::TcpStream::connect(("127.0.0.1", state.port)).is_err());
        drop(control);
        let control = ApiControl::new(browser.clone(), &dir, 0, None).unwrap();
        assert!(!control.state().startup_enabled);
        assert!(control.state().mcp_enabled);
        assert!(
            control
                .apply(AgentApiAction::RevealKey)
                .unwrap()
                .key
                .unwrap()
                == second
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(dir.join("agent-api.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        drop(control);
        let control = ApiControl::new(
            browser.clone(),
            &dir,
            0,
            Some("environment-test-key".into()),
        )
        .unwrap();
        assert!(control.state().key_from_environment);
        assert!(control.apply(AgentApiAction::GenerateKey).is_err());
        assert!(
            control
                .apply(AgentApiAction::RevealKey)
                .unwrap()
                .key
                .unwrap()
                == "environment-test-key"
        );
        drop(control);
        drop(browser);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
