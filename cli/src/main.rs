//! AiProxy on the command line. The proxy itself lives in `aiproxy-core`.

mod banner;
mod connect;

use std::process::ExitCode;
use std::sync::Arc;

use aiproxy_core::auth::ProviderRef;
use aiproxy_core::server::{self, App, Occupant, StartError};
use aiproxy_core::{logging, options};

const USAGE: &str = "\
AiProxy - local OpenRouter-shaped proxy to bring-your-own AI models into VS Code.

Usage:
  AiProxy                       Start the proxy (default).
  AiProxy connect [provider]    Connect a provider (default: copilot).
  AiProxy models  [provider]    Re-select models for a connected provider (default: copilot).
  AiProxy logout  [provider]    Remove the stored login (default: copilot).
  AiProxy help                  Show this message.

Configuration is read from appsettings.json.";

/// What went wrong, for the user, and the exit code.
struct Failure(String, u8);

impl<E: std::error::Error> From<E> for Failure {
    fn from(error: E) -> Self {
        Self(error.to_string(), 1)
    }
}

#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure(message, code)) => {
            eprintln!("{message}");
            ExitCode::from(code)
        }
    }
}

async fn run(arguments: &[String]) -> Result<(), Failure> {
    let command = arguments.first().map(|c| c.to_ascii_lowercase());
    let provider = arguments.get(1).map_or("copilot", String::as_str);
    match command.as_deref() {
        None => serve().await,
        Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            Ok(())
        }
        Some("connect") => {
            let app = create_app()?;
            connect::connect(&app, &find_provider(&app, provider)?).await
        }
        Some("models") => {
            let app = create_app()?;
            connect::select_models(&app, &find_provider(&app, provider)?).await
        }
        Some("logout") => {
            let provider = find_provider(&*create_app()?, provider)?;
            if provider.logout()? {
                println!("Logged out of '{}'. Stored login removed.", provider.name());
            } else {
                println!("No stored login for '{}'. Nothing to do.", provider.name());
            }
            Ok(())
        }
        Some(unknown) => Err(Failure(format!("Unknown command: '{unknown}'.\n\n{USAGE}"), 2)),
    }
}

fn create_app() -> Result<Arc<App>, Failure> {
    let (options, _) = options::load().map_err(|message| Failure(message, 1))?;
    logging::init(&options.logging);
    Ok(App::new(options)?)
}

fn find_provider(app: &App, name: &str) -> Result<ProviderRef, Failure> {
    let providers = app.providers();
    providers.iter().find(|p| p.name().eq_ignore_ascii_case(name)).cloned().ok_or_else(|| {
        let names: Vec<_> = providers.iter().map(|p| format!("  - {}", p.name())).collect();
        Failure(format!("Unknown provider: '{name}'.\nAvailable providers:\n{}", names.join("\n")), 2)
    })
}

async fn serve() -> Result<(), Failure> {
    let (options, path) = options::load().map_err(|message| Failure(message, 1))?;
    logging::init(&options.logging);
    let app = App::new(options)?;

    let report = app.prepare();
    let server = match server::start(app.clone()).await {
        Ok(server) => server,
        Err(StartError::AddressInUse(_)) => {
            let url = server::client_url(&app.options.read().listen_url);
            let message = match server::occupant(&url).await {
                Occupant::AiProxy => format!(
                    "AiProxy is already running at {url}, in another console or in the Gearbox app. Close it first to \
                     run it here."
                ),
                _ => format!(
                    "Another program already uses {url}. Ollama uses the same port by default. Stop it, or change \
                     ListenUrl in appsettings.json."
                ),
            };
            return Err(Failure(message, 1));
        }
        Err(error) => return Err(error.into()),
    };
    banner::print(&app, &report, path.as_deref());

    let refresh = app.keep_models_current();
    let _ = tokio::signal::ctrl_c().await;
    refresh.abort();
    drop(server);
    Ok(())
}
