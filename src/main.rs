use std::process::ExitCode;
use std::sync::Arc;

use mail::app::{App, AppDeps, ProviderFactory};
use mail::config::{AppConfig, Paths};
use mail::credentials::SystemCredentials;
use mail::provider::{Credential, ImapSmtpProvider, MailProvider};
use mail::store::Store;

const HELP: &str = "Mail — a terminal email client

Usage: mail [OPTIONS]

Options:
  --demo       Explore the interface with sample data (no network, nothing is sent)
  --version    Print the version
  -h, --help   Print this help

Environment:
  MAIL_CONFIG_DIR, MAIL_DATA_DIR   Override configuration and cache locations
  NO_COLOR                         Disable colors
  MAIL_ASCII                       Use ASCII-only symbols
";

fn real_deps() -> anyhow::Result<AppDeps> {
    let paths = Paths::discover()?;
    let config = AppConfig::load(&paths.config_file)?;
    let store = Store::open(&paths.database)?;
    let factory: ProviderFactory = Arc::new(|account, credential: Credential| {
        Arc::new(ImapSmtpProvider::new(account.clone(), credential)) as Arc<dyn MailProvider>
    });
    Ok(AppDeps {
        config,
        paths: Some(paths),
        store,
        credentials: Arc::new(SystemCredentials::new()),
        factory,
        browser: Arc::new(|url| {
            // If no browser can be launched the sign-in dialog still shows
            // the address to open by hand.
            let _ = open::that_detached(url);
        }),
        oauth_endpoints: None,
    })
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut demo = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--demo" => demo = true,
            "--version" | "-V" => {
                println!("mail {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                print!("{HELP}");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("mail: unknown option '{other}'\n\n{HELP}");
                return ExitCode::from(2);
            }
        }
    }

    let deps = if demo {
        mail::demo::deps()
    } else {
        real_deps()
    };
    let deps = match deps {
        Ok(deps) => deps,
        Err(err) => {
            eprintln!("mail: {err:#}");
            return ExitCode::FAILURE;
        }
    };
    let (app, rx) = App::new(deps);
    match mail::tui::run(app, rx).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("mail: {err:#}");
            ExitCode::FAILURE
        }
    }
}
