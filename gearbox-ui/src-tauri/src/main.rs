#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

//! AiProxy as a desktop app: shifts gears, chooses models, and runs the proxy.
//!
//! At startup the app tries to listen at the proxy's address. If that works, it runs the proxy
//! itself, with the same engine as the command line. If an AiProxy is already there, it controls
//! that one instead. Either way it talks to the proxy over HTTP, so both cases behave the same.
//!
//! Signing in is the exception. It goes through the local engine, because the login is stored on
//! this machine, where every AiProxy process reads it.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aiproxy_core::auth::{self, AuthProvider, DeviceCode};
use aiproxy_core::error::ProxyError;
use aiproxy_core::models::resolver::list_all;
use aiproxy_core::options::{self, AiProxyOptions};
use aiproxy_core::server::{self, App, Occupant, Server, StartError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{Manager, State};

/// Model calls may make the proxy ask every provider for its list first.
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    /// Empty means the address from `appsettings.json`.
    base_url: String,
    /// Empty means the language of the platform.
    language: String,
}

struct Desktop {
    engine: Arc<App>,
    /// Why `appsettings.json` could not be used. The proxy is not started in that case.
    configuration_error: Option<String>,
    /// `ListenUrl` from `appsettings.json`.
    configured_url: String,
    settings: Mutex<Settings>,
    settings_path: PathBuf,
    http: reqwest::Client,
    hosted: tokio::sync::Mutex<Option<Hosted>>,
    sign_in: Mutex<Option<DeviceCode>>,
}

/// The proxy running in this app.
struct Hosted {
    url: String,
    server: Server,
    refresh: tokio::task::JoinHandle<()>,
}

#[derive(Serialize)]
struct ProxyStatus {
    url: String,
    /// This app runs the proxy.
    hosting: bool,
    /// The proxy is on this machine.
    local: bool,
}

type Answer<T> = Result<T, Failure>;

/// What went wrong, in a form the page can show in the user's language.
#[derive(Serialize)]
#[serde(untagged)]
enum Failure {
    /// A text from `ui/locales` and the values for its placeholders.
    Known { key: &'static str, values: Value },
    /// The proxy's own words.
    Text(String),
}

fn failure(key: &'static str, values: Value) -> Failure {
    Failure::Known { key, values }
}

/// A failure with a technical reason, which is not translated.
fn because(key: &'static str, reason: impl std::fmt::Display) -> Failure {
    failure(key, json!({ "detail": reason.to_string() }))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desktop {
    fn new(settings_path: PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        let (mut options, configuration_error) = match options::load() {
            Ok((options, _)) => (options, None),
            Err(message) => (AiProxyOptions::default(), Some(message)),
        };
        // Shifting gears is what this app is for. Neutral changes nothing until a gear is engaged.
        options.gearbox.enabled = true;
        let configured_url = options.listen_url.clone();
        let engine = App::new(options)?;
        engine.prepare();

        // A missing or damaged file is not worth failing over; the address can be set again.
        let settings = fs::read_to_string(&settings_path).ok().and_then(|text| serde_json::from_str(&text).ok());
        Ok(Self {
            engine,
            configuration_error,
            configured_url,
            settings: Mutex::new(settings.unwrap_or_default()),
            settings_path,
            // The proxy is addressed directly, never through a corporate web proxy.
            http: reqwest::Client::builder().timeout(TIMEOUT).no_proxy().build()?,
            hosted: Default::default(),
            sign_in: Default::default(),
        })
    }

    fn url(&self) -> String {
        let configured = lock(&self.settings).base_url.clone();
        if configured.is_empty() {
            server::client_url(&self.configured_url)
        } else {
            configured
        }
    }

    async fn ensure_proxy(&self) -> Answer<ProxyStatus> {
        let url = self.url();
        let local = server::is_local(&url);
        let mut hosted = self.hosted.lock().await;
        if let Some(old) = hosted.take_if(|h| h.url != url) {
            old.refresh.abort();
            old.server.stop().await;
        }
        if hosted.is_none() && local {
            if let Some(message) = &self.configuration_error {
                return Err(because("errors.configuration", message));
            }
            *hosted = self.host(&url).await?;
        }
        Ok(ProxyStatus { url, hosting: hosted.is_some(), local })
    }

    /// Runs the proxy, or returns `None` when an AiProxy is already running at the address.
    async fn host(&self, url: &str) -> Answer<Option<Hosted>> {
        // The configured address may cover more than the one this app uses, such as all interfaces.
        let is_configured = url == server::client_url(&self.configured_url);
        self.engine.options.write().listen_url = if is_configured { self.configured_url.clone() } else { url.into() };

        match server::start(self.engine.clone()).await {
            Ok(server) => {
                // The selection may have changed since this app started.
                self.engine.gearbox.rebuild_auto_gears(&list_all(&self.engine.providers()));
                Ok(Some(Hosted { url: url.into(), server, refresh: self.engine.keep_models_current() }))
            }
            Err(StartError::AddressInUse(_)) => match server::occupant(url).await {
                Occupant::AiProxy => Ok(None),
                _ => Err(failure("errors.portInUse", json!({ "url": url }))),
            },
            Err(error) => Err(because("errors.startFailed", error)),
        }
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Answer<Value> {
        let response = request.send().await.map_err(|error| {
            let key = if error.is_timeout() { "errors.timeout" } else { "errors.unreachable" };
            failure(key, json!({ "url": self.url() }))
        })?;
        let status = response.status();
        let body = response.json::<Value>().await;
        if status == reqwest::StatusCode::NOT_FOUND && body.is_err() {
            return Err(failure("errors.outdated", json!({})));
        }
        let body = body.map_err(|e| because("errors.unexpected", e))?;
        if status.is_success() {
            return Ok(body);
        }
        Err(Failure::Text(body["error"].as_str().map_or_else(|| status.to_string(), str::to_string)))
    }

    fn change_settings(&self, change: impl FnOnce(&mut Settings)) -> Answer<()> {
        let mut settings = lock(&self.settings);
        let mut changed = settings.clone();
        change(&mut changed);
        let text = serde_json::to_string_pretty(&changed).map_err(|e| because("errors.saveFailed", e))?;
        fs::write(&self.settings_path, text).map_err(|e| because("errors.saveFailed", e))?;
        *settings = changed;
        Ok(())
    }

    async fn get(&self, path: &str) -> Answer<Value> {
        self.send(self.http.get(format!("{}{path}", self.url()))).await
    }

    async fn post(&self, path: &str, body: Value) -> Answer<Value> {
        self.send(self.http.post(format!("{}{path}", self.url())).json(&body)).await
    }
}

#[tauri::command]
fn load_settings(desktop: State<'_, Desktop>) -> Settings {
    Settings { base_url: desktop.url(), language: lock(&desktop.settings).language.clone() }
}

#[tauri::command]
fn save_language(language: String, desktop: State<'_, Desktop>) -> Answer<()> {
    desktop.change_settings(|settings| settings.language = language)
}

#[tauri::command]
fn save_address(base_url: String, desktop: State<'_, Desktop>) -> Answer<Settings> {
    let mut url = base_url.trim().trim_end_matches('/').to_string();
    if url == server::client_url(&desktop.configured_url) {
        // Keep following appsettings.json.
        url.clear();
    }
    if !url.is_empty() {
        reqwest::Url::parse(&url).map_err(|e| because("errors.invalidAddress", e))?;
    }
    desktop.change_settings(|settings| settings.base_url = url)?;
    Ok(load_settings(desktop))
}

#[tauri::command]
async fn ensure_proxy(desktop: State<'_, Desktop>) -> Answer<ProxyStatus> {
    desktop.ensure_proxy().await
}

#[tauri::command]
async fn fetch_state(desktop: State<'_, Desktop>) -> Answer<Value> {
    desktop.get("/gearbox/state").await
}

#[tauri::command]
async fn shift(position: String, desktop: State<'_, Desktop>) -> Answer<Value> {
    desktop.post("/gearbox/shift", json!({ "position": position })).await
}

#[tauri::command]
async fn fetch_models(desktop: State<'_, Desktop>) -> Answer<Value> {
    desktop.get("/models/state").await
}

#[tauri::command]
async fn refresh_models(desktop: State<'_, Desktop>) -> Answer<Value> {
    desktop.post("/models/refresh", json!({})).await
}

#[tauri::command]
async fn select_model(provider: String, model: String, selected: bool, desktop: State<'_, Desktop>) -> Answer<Value> {
    let body = json!({ "provider": provider, "model": model, "selected": selected });
    desktop.post("/models/select", body).await
}

#[tauri::command]
async fn replace_model(provider: String, from: String, to: String, desktop: State<'_, Desktop>) -> Answer<Value> {
    desktop.post("/models/replace", json!({ "provider": provider, "from": from, "to": to })).await
}

#[tauri::command]
async fn accept_replacement(provider: String, from: String, desktop: State<'_, Desktop>) -> Answer<Value> {
    desktop.post("/models/accept", json!({ "provider": provider, "from": from })).await
}

#[tauri::command]
async fn forget_model(provider: String, from: String, desktop: State<'_, Desktop>) -> Answer<Value> {
    desktop.post("/models/forget", json!({ "provider": provider, "from": from })).await
}

/// Starts signing in to GitHub Copilot and opens the page where the returned code is entered.
#[tauri::command]
async fn begin_sign_in(desktop: State<'_, Desktop>) -> Answer<Value> {
    let code = desktop.engine.copilot.begin_sign_in().await.map_err(|e| because("errors.signInFailed", e))?;
    auth::open_browser(&code.verification_uri);
    let shown = json!({ "userCode": code.user_code, "verificationUri": code.verification_uri });
    *lock(&desktop.sign_in) = Some(code);
    Ok(shown)
}

/// Waits until the code has been entered.
#[tauri::command]
async fn finish_sign_in(desktop: State<'_, Desktop>) -> Answer<()> {
    let code = lock(&desktop.sign_in).take().ok_or_else(|| because("errors.signInFailed", "no code"))?;
    desktop.engine.copilot.finish_sign_in(&code).await.map_err(|e| because("errors.signInFailed", e))
}

#[tauri::command]
async fn connect_with_key(provider: String, key: String, desktop: State<'_, Desktop>) -> Answer<()> {
    let key = key.trim();
    if key.is_empty() {
        return Err(failure("errors.keyMissing", json!({})));
    }
    let found = desktop.engine.compatible.iter().find(|p| p.name() == provider);
    let found = found.ok_or_else(|| failure("errors.providerUnknown", json!({ "provider": provider })))?;
    let failed =
        |e: ProxyError| failure("errors.connectFailed", json!({ "provider": provider, "detail": e.to_string() }));
    found.connect(key).await.map_err(failed)
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let directory = app.path().app_config_dir()?;
            fs::create_dir_all(&directory)?;
            app.manage(Desktop::new(directory.join("settings.json"))?);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            load_settings,
            save_language,
            save_address,
            ensure_proxy,
            fetch_state,
            shift,
            fetch_models,
            refresh_models,
            select_model,
            replace_model,
            accept_replacement,
            forget_model,
            begin_sign_in,
            finish_sign_in,
            connect_with_key
        ])
        .run(tauri::generate_context!())
        .expect("failed to start the desktop app");
}
