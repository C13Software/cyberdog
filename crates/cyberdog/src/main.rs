#[cfg(feature = "desktop")]
mod shell;

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use cyberdog_core::{default_profile, Browser};

#[derive(Parser)]
#[command(
    name = "cyberdog",
    version,
    about = "CyberDog, a small browser that fixes pages with FixScript"
)]
struct Cli {
    /// Serve the agent API and do not open a window.
    #[arg(long)]
    api_only: bool,
    /// Run the renderer and agent API without displaying a browser window.
    #[arg(long, conflicts_with_all = ["api_only", "no_api"])]
    headless: bool,
    /// Speak MCP over stdin/stdout. Connect to the existing browser, or add --headless to own a private session.
    #[arg(long, conflicts_with_all = ["api_only", "no_api", "enable_mcp", "url"])]
    mcp: bool,
    /// Enable the authenticated /mcp endpoint and start the API listener.
    #[arg(long, conflicts_with = "no_api")]
    enable_mcp: bool,
    /// Internal lifetime pipe for a headless browser owned by a stdio MCP process.
    #[arg(long, hide = true, requires = "headless", conflicts_with = "mcp")]
    mcp_owned: bool,
    /// Use an explicit profile directory.
    #[arg(long, conflicts_with = "temporary_profile")]
    profile: Option<std::path::PathBuf>,
    /// Use a private temporary profile and remove it after a clean shutdown.
    #[arg(long)]
    temporary_profile: bool,
    #[cfg(feature = "desktop")]
    #[arg(long, hide = true)]
    interaction_worker: bool,
    /// Open the desktop browser without the loopback agent API.
    #[arg(long, conflicts_with = "api_only")]
    no_api: bool,
    /// Loopback port for the agent API. The default is 8731.
    #[arg(long)]
    port: Option<u16>,
    /// Shared API/MCP activity folder (also CYBERDOG_ACTIVITY_DIR). Independent of browser profiles.
    #[arg(long)]
    activity_dir: Option<std::path::PathBuf>,
    #[command(subcommand)]
    command: Option<Cmd>,
    /// Address to open.
    url: Option<String>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Fetch a URL and print the cleaned HTML.
    Fetch { url: String },
    /// Same pipeline as fetch. Prints which scripts ran on stderr.
    Filter { url: String },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if cli.headless && !cfg!(feature = "desktop") {
        eprintln!("cyberdog: --headless requires a build with the desktop renderer");
        return ExitCode::from(1);
    }
    if cli.mcp {
        if cli.command.is_some() || (cli.temporary_profile && !cli.headless) || (cli.activity_dir.is_some() && !cli.headless) {
            eprintln!("cyberdog: --mcp cannot run fetch/filter; --temporary-profile and --activity-dir require --mcp --headless (an attached browser owns its log location)");
            return ExitCode::from(1);
        }
        return match cyberdog_api::mcp_client::run(cyberdog_api::mcp_client::Options {
            port: cli.port, profile: cli.profile, headless: cli.headless, activity_dir: cli.activity_dir,
        }) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => { eprintln!("cyberdog MCP: {error}"); ExitCode::from(1) }
        };
    }
    #[cfg(feature = "desktop")]
    if cli.interaction_worker {
        let result = shell::interaction_worker();
        if let Err(error) = result {
            eprintln!("cyberdog interaction: {error}");
            return ExitCode::from(1);
        }
        // Stop every renderer/network/JS thread. The parent reaps this process.
        std::process::exit(0);
    }
    if !cfg!(feature = "desktop") && cli.no_api {
        eprintln!("cyberdog: this build has no desktop renderer; use the agent API or fetch/filter commands");
        return ExitCode::from(1);
    }
    let temporary = if cli.temporary_profile {
        match TemporaryProfile::new() {
            Ok(profile) => Some(profile),
            Err(error) => {
                eprintln!("cyberdog: {error}");
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };
    let profile = temporary
        .as_ref()
        .map(|profile| profile.0.clone())
        .or(cli.profile)
        .unwrap_or_else(default_profile);
    let browser = match Browser::open(&profile) {
        Ok(browser) => browser,
        Err(err) => {
            eprintln!("cyberdog: {err}");
            return ExitCode::from(1);
        }
    };

    if let Some(command) = cli.command {
        let (url, filtered) = match command {
            Cmd::Fetch { url } => (url, false),
            Cmd::Filter { url } => (url, true),
        };
        return match browser.preview(&url) {
            Ok(page) => {
                if filtered {
                    eprintln!(
                        "rewritten={} scripts={}",
                        page.rewritten,
                        page.scripts_run.join(",")
                    );
                    for error in &page.errors {
                        eprintln!("script: {error}");
                    }
                }
                println!("{}", page.html);
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("cyberdog: {err}");
                ExitCode::from(1)
            }
        };
    }

    let activity_dir = cli.activity_dir.unwrap_or_else(cyberdog_core::default_activity_directory);
    let mode = if cli.headless {"headless"} else if cli.api_only || !cfg!(feature="desktop") {"api-only"} else {"visible"};
    let activity = cyberdog_core::AgentActivityLog::open(&activity_dir,mode).map_err(|e|e.to_string());
    if let Err(error) = &activity {eprintln!("cyberdog: activity logging unavailable: {error}");}
    browser.set_agent_activity(activity);
    let _activity_session = ActivitySession(browser.agent_activity_log());

    let port = cli
        .port
        .or_else(|| {
            std::env::var("CYBERDOG_PORT")
                .ok()
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or(8731);
    let token = std::env::var("CYBERDOG_TOKEN")
        .ok()
        .filter(|value| !value.is_empty());
    let api = match cyberdog_api::ApiControl::new(browser.clone(), &profile, port, token) {
        Ok(api) => api,
        Err(error) => {
            eprintln!("cyberdog: {error}");
            return ExitCode::from(1);
        }
    };
    if cli.enable_mcp {
        if let Err(error) = api.apply(cyberdog_core::AgentApiAction::Mcp(true)) {
            eprintln!("cyberdog: {error}");
            return ExitCode::from(1);
        }
    }
    if !cli.no_api
        && (cli.enable_mcp
            || cli.headless
            || cli.api_only
            || !cfg!(feature = "desktop")
            || api.state().startup_enabled)
    {
        match api.apply(cyberdog_core::AgentApiAction::Enable(true)) {
            Ok(result) => eprintln!("CyberDog API at http://127.0.0.1:{}", result.state.port),
            Err(error) => {
                eprintln!("cyberdog: {error}");
                return ExitCode::from(1);
            }
        }
    }

    if cli.api_only || !cfg!(feature = "desktop") {
        if let Some(url) = cli.url {
            if let Err(err) = browser.navigate(&url) {
                eprintln!("cyberdog: {err}");
                return ExitCode::from(1);
            }
        }
        browser.wait_for_shutdown();
        return ExitCode::SUCCESS;
    }

    if cli.mcp_owned {
        let weak = std::sync::Arc::downgrade(&browser);
        std::thread::spawn(move || {
            // Wait for the renderer's shutdown listener before delivering EOF.
            loop {
                let Some(browser) = weak.upgrade() else { return; };
                if browser.renderer_available() { break; }
                drop(browser);
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            use std::io::Read;
            let mut byte = [0u8;1];
            while std::io::stdin().read(&mut byte).is_ok_and(|n|n != 0) {}
            if let Some(browser) = weak.upgrade() { browser.request_shutdown(); }
        });
    }

    #[cfg(feature = "desktop")]
    if let Err(err) = shell::run(browser, cli.url, cli.headless) {
        eprintln!("cyberdog: {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

// Worker threads may retain the browser past main's return. Close its activity
// session while exiting the host, independently of those shared references.
struct ActivitySession(Option<std::sync::Arc<cyberdog_core::AgentActivityLog>>);
impl Drop for ActivitySession {
    fn drop(&mut self) {
        if let Some(log) = &self.0 {
            log.close();
        }
    }
}

struct TemporaryProfile(std::path::PathBuf);
impl TemporaryProfile {
    fn new() -> std::io::Result<Self> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("cyberdog-session-{}-{nonce}", std::process::id()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for TemporaryProfile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("cyberdog: could not remove temporary profile: {error}");
        }
    }
}
