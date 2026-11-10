mod shell;

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use cyberdog_core::{default_profile, Browser};

#[derive(Parser)]
#[command(
    name = "cyberdog",
    about = "CyberDog, a small browser that fixes pages with FixScript"
)]
struct Cli {
    /// Serve the agent API and do not open a window.
    #[arg(long)]
    api_only: bool,
    /// Loopback port for the agent API. The default is 8731.
    #[arg(long)]
    port: Option<u16>,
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
    let profile = default_profile();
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
    let bound = match cyberdog_api::spawn(browser.clone(), port, token) {
        Ok(bound) => bound,
        Err(err) => {
            eprintln!("cyberdog: {err}");
            return ExitCode::from(1);
        }
    };
    eprintln!("CyberDog API at http://127.0.0.1:{bound}");

    if cli.api_only {
        if let Some(url) = cli.url {
            if let Err(err) = browser.navigate(&url) {
                eprintln!("cyberdog: {err}");
                return ExitCode::from(1);
            }
        }
        loop {
            std::thread::park();
        }
    }

    if let Err(err) = shell::run(browser, cli.url) {
        eprintln!("cyberdog: {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
