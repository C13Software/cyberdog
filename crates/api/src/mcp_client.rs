//! The same executable can be a stdio MCP client bridge, without opening a profile
//! or initializing Servo. A managed headless child is optional and privately owned.
use crate::mcp::{rpc_error, MAX_MESSAGE, MAX_RESPONSE, PROTOCOL};
use cyberdog_core::Error;
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::{
    io::{BufRead, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub struct Options {
    pub port: Option<u16>,
    pub profile: Option<PathBuf>,
    pub headless: bool,
    pub activity_dir: Option<PathBuf>,
}
fn client(timeout: u64) -> Result<Client, Error> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(timeout))
        .build()
        .map_err(|e| Error::msg(e.to_string()))
}
fn environment_token() -> Result<Option<String>, Error> {
    let value = std::env::var("CYBERDOG_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());
    let file = std::env::var_os("CYBERDOG_TOKEN_FILE");
    if value.is_some() && file.is_some() {
        return Err(Error::msg(
            "Set only one of CYBERDOG_TOKEN and CYBERDOG_TOKEN_FILE",
        ));
    }
    let value = if let Some(file) = file {
        Some(std::fs::read_to_string(file)?.trim().to_owned())
    } else {
        value
    };
    Ok(value)
}
fn token(profile: &Path) -> Result<String, Error> {
    let value = match environment_token()? {
        Some(value) => value,
        None => {
            // Read only: a bridge must not open/mutate a profile already owned by a browser.
            let bytes = std::fs::read(profile.join("agent-api.json")).map_err(|_|Error::msg("Set CYBERDOG_TOKEN/CYBERDOG_TOKEN_FILE, or choose --profile with an existing API key"))?;
            serde_json::from_slice::<Value>(&bytes)?["key"]
                .as_str()
                .ok_or_else(|| Error::msg("Profile contains no API key"))?
                .to_owned()
        }
    };
    if value.is_empty() || !value.is_ascii() || value.chars().any(char::is_whitespace) {
        return Err(Error::msg("Invalid API key"));
    }
    Ok(value)
}

pub fn run(options: Options) -> Result<(), Error> {
    let mut owned = if options.headless {
        Some(OwnedBrowser::start(&options)?)
    } else {
        None
    };
    let (port, key) = if let Some(browser) = &owned {
        (browser.port, browser.key.clone())
    } else {
        let port = options
            .port
            .or_else(|| {
                std::env::var("CYBERDOG_PORT")
                    .ok()
                    .and_then(|s| s.parse().ok())
            })
            .unwrap_or(8731);
        if port == 0 {
            return Err(Error::msg("--mcp needs the existing API port; use --mcp --headless to allocate a private port"));
        }
        (
            port,
            token(
                &options
                    .profile
                    .unwrap_or_else(cyberdog_core::default_profile),
            )?,
        )
    };
    let http = client(30)?;
    let result = serve(
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        &http,
        port,
        &key,
    );
    // Dropping an ordinary bridge never shuts down a user's existing browser.
    if let Some(browser) = owned.as_mut() {
        browser.stop();
    }
    result
}

fn forward(http: &Client, port: u16, key: &str, request: &Value) -> Result<Option<Value>, String> {
    let mut response = http.post(format!("http://127.0.0.1:{port}/mcp"))
        .bearer_auth(key).header("Accept","application/json, text/event-stream")
        .header("MCP-Protocol-Version",PROTOCOL).json(request).send()
        .map_err(|_|"Cannot reach CyberDog or request timed out. Check API/MCP settings, port and key. Observe before retrying a mutation.".to_owned())?;
    if response.status().as_u16() == 202 {
        return Ok(None);
    }
    let status = response.status();
    let mut bytes = Vec::new();
    response
        .by_ref()
        .take(MAX_RESPONSE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Unable to read MCP response".to_owned())?;
    if bytes.len() > MAX_RESPONSE {
        return Err("MCP response exceeds 96 MiB".into());
    }
    if !status.is_success() {
        let detail =
            String::from_utf8_lossy(&bytes[..bytes.len().min(8192)]).replace(key, "[redacted]");
        return Err(format!("CyberDog HTTP {}: {detail}", status.as_u16()));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "Invalid MCP server response".into())
}

pub fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    http: &Client,
    port: u16,
    key: &str,
) -> Result<(), Error> {
    let (mut initialized, mut ready) = (false, false);
    loop {
        let mut line = Vec::new();
        let size = input
            .by_ref()
            .take(MAX_MESSAGE as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            break;
        }
        if size > MAX_MESSAGE {
            writeln!(
                output,
                "{}",
                rpc_error(Value::Null, -32600, "Request exceeds 9 MiB")
            )?;
            output.flush()?;
            break;
        }
        let request: Value = match serde_json::from_slice(&line) {
            Ok(value) => value,
            Err(_) => {
                writeln!(output, "{}", rpc_error(Value::Null, -32700, "Parse error"))?;
                output.flush()?;
                continue;
            }
        };
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let method = request["method"].as_str().unwrap_or("");
        let valid_id = id.is_string() || id.is_i64() || id.is_u64();
        let reply = if request["jsonrpc"] != "2.0"
            || method.is_empty()
            || (request.get("id").is_some() && !valid_id)
        {
            Some(rpc_error(Value::Null, -32600, "Invalid JSON-RPC request"))
        } else if request.get("id").is_none() {
            if method == "notifications/initialized" && initialized {
                forward(http, port, key, &request).map_err(Error::msg)?;
                ready = true;
            }
            // Native actions already delivered cannot be undone by protocol cancellation.
            None
        } else if method == "initialize" && initialized {
            Some(rpc_error(id, -32600, "Already initialized"))
        } else if !ready && !matches!(method, "initialize" | "ping") {
            Some(rpc_error(
                id,
                -32600,
                "Initialize and send notifications/initialized first",
            ))
        } else {
            match forward(http, port, key, &request) {
                Ok(Some(reply)) => {
                    if method == "initialize" && reply.get("result").is_some() {
                        initialized = true;
                    }
                    Some(reply)
                }
                Ok(None) => Some(rpc_error(id, -32603, "Expected a response to this request")),
                Err(message) => Some(if method == "tools/call" {
                    json!({"jsonrpc":"2.0","id":id,"result":{"isError":true,"content":[{"type":"text","text":message}]}})
                } else {
                    rpc_error(id, -32603, message)
                }),
            }
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

struct OwnedBrowser {
    child: Child,
    port: u16,
    key: String,
    stopped: bool,
}
impl OwnedBrowser {
    fn start(options: &Options) -> Result<Self, Error> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|e| Error::msg(e.to_string()))?;
        let key: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.args([
            "--headless",
            "--mcp-owned",
            "--enable-mcp",
            "--port",
            &options.port.unwrap_or(0).to_string(),
        ]);
        if let Some(profile) = &options.profile {
            cmd.arg("--profile").arg(profile);
        } else {
            cmd.arg("--temporary-profile");
        }
        if let Some(directory) = &options.activity_dir {cmd.arg("--activity-dir").arg(directory);}
        cmd.env("CYBERDOG_TOKEN", &key)
            .env_remove("CYBERDOG_TOKEN_FILE")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut announced = false;
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                if !announced {
                    if let Some(port) = line
                        .strip_prefix("CyberDog API at http://127.0.0.1:")
                        .and_then(|v| v.trim().parse().ok())
                    {
                        let _ = tx.send(port);
                        announced = true;
                    }
                }
                eprintln!("{line}");
            }
        });
        let mut owned = Self {
            child,
            port: 0,
            key,
            stopped: false,
        };
        owned.port = rx.recv_timeout(Duration::from_secs(30)).map_err(|_| {
            Error::msg("Private headless browser did not start its API within 30 seconds")
        })?;
        Ok(owned)
    }
    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        if self.child.try_wait().ok().flatten().is_some() {
            return;
        }
        if self.port != 0 {
            if let Ok(http) = client(2) {
                let _ = http
                    .post(format!("http://127.0.0.1:{}/shutdown", self.port))
                    .bearer_auth(&self.key)
                    .send();
            }
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Drop for OwnedBrowser {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stdio_roundtrip_and_eof_leave_existing_browser_running() {
        let dir = std::env::temp_dir().join(format!(
            "cyberdog-stdio-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let browser = cyberdog_core::Browser::open(&dir).unwrap();
        let control =
            crate::ApiControl::new(browser.clone(), &dir, 0, Some("test-key".into())).unwrap();
        control
            .apply(cyberdog_core::AgentApiAction::Mcp(true))
            .unwrap();
        let port = control
            .apply(cyberdog_core::AgentApiAction::Enable(true))
            .unwrap()
            .state
            .port;
        let messages = [
            "invalid".into(),
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}).to_string(),
            json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":PROTOCOL,"capabilities":{},"clientInfo":{"name":"test","version":"1"}}}).to_string(),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}).to_string(),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"cyberdog_tabs"}}).to_string(),
        ].join("\n")+"\n";
        let mut output = Vec::new();
        let http = client(5).unwrap();
        serve(
            std::io::Cursor::new(messages),
            &mut output,
            &http,
            port,
            "test-key",
        )
        .unwrap();
        let replies: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(replies.len(), 5);
        assert_eq!(replies[0]["error"]["code"], -32700);
        assert_eq!(replies[1]["error"]["code"], -32600);
        assert_eq!(replies[3]["result"]["tools"].as_array().unwrap().len(), 57);
        assert_eq!(replies[4]["result"]["isError"], false);
        assert!(http
            .get(format!("http://127.0.0.1:{port}/tabs"))
            .bearer_auth("test-key")
            .send()
            .unwrap()
            .status()
            .is_success());
        control
            .apply(cyberdog_core::AgentApiAction::Mcp(false))
            .unwrap();
        let result = forward(
            &http,
            port,
            "test-key",
            &json!({"jsonrpc":"2.0","id":5,"method":"ping"}),
        )
        .unwrap_err();
        assert!(result.contains("403"));
        control
            .apply(cyberdog_core::AgentApiAction::Mcp(true))
            .unwrap();
        assert!(forward(
            &http,
            port,
            "wrong-key",
            &json!({"jsonrpc":"2.0","id":5,"method":"ping"})
        )
        .unwrap_err()
        .contains("401"));
        drop(control);
        drop(browser);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
