use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use reqwest::RequestBuilder;
use serde::Deserialize;
use serde_json::Value;

use super::{AuthProvider, AuthState, ModelCatalog, ModelInfo, ModelInfos, SignIn, TokenStore, read_json};
use crate::error::{ProxyError, internal};
use crate::options::SharedOptions;

const NAME: &str = "copilot";
const DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
const ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
const COPILOT_TOKEN_URL: &str = "https://api.github.com/copilot_internal/v2/token";
const CLIENT: &str = "AiProxy/1.0";
const TIMEOUT: Duration = Duration::from_secs(100);
/// Tokens are renewed this long before they expire.
const REFRESH_LEEWAY: TimeDelta = TimeDelta::minutes(2);

/// GitHub Copilot: a GitHub login, exchanged for short-lived Copilot tokens.
pub struct CopilotProvider {
    options: SharedOptions,
    store: Arc<dyn TokenStore>,
    http: reqwest::Client,
    /// Held while the stored state is read, changed and written back.
    write_lock: Mutex<()>,
    /// Held while a token is requested, so parallel requests share one.
    refresh_lock: tokio::sync::Mutex<()>,
}

/// A started GitHub login: the user enters `user_code` at `verification_uri`.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCode {
    device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    expires_in: u64,
    #[serde(default)]
    interval: u64,
}

struct CopilotToken {
    token: String,
    expires_at: DateTime<Utc>,
    /// Differs by plan; the wrong host answers 421.
    api_base_url: Option<String>,
}

impl CopilotProvider {
    pub fn new(options: SharedOptions, store: Arc<dyn TokenStore>, http: reqwest::Client) -> Self {
        Self { options, store, http, write_lock: Mutex::new(()), refresh_lock: tokio::sync::Mutex::new(()) }
    }

    pub async fn begin_sign_in(&self) -> Result<DeviceCode, ProxyError> {
        let client_id = self.options.read().copilot.client_id.clone();
        let form = [("client_id", client_id.as_str()), ("scope", "read:user")];
        let response = self.github(self.http.post(DEVICE_CODE_URL)).form(&form).send().await?;
        serde_json::from_value(read_json(response).await?)
            .map_err(|e| internal(format!("Unexpected answer from GitHub: {e}")))
    }

    /// Waits until the user has entered the code, then stores the login. An earlier model
    /// selection is kept.
    pub async fn finish_sign_in(&self, code: &DeviceCode) -> Result<(), ProxyError> {
        let gh_token = self.poll(code).await?;
        let copilot = self.exchange(&gh_token).await?;
        self.write(|state| {
            let mut state = state.unwrap_or_default();
            state.provider = NAME.into();
            state.gh_oauth_token = Some(gh_token);
            copilot.apply(&mut state);
            Ok(state)
        })
    }

    async fn poll(&self, code: &DeviceCode) -> Result<String, ProxyError> {
        let client_id = self.options.read().copilot.client_id.clone();
        let form = [
            ("client_id", client_id.as_str()),
            ("device_code", code.device_code.as_str()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ];
        let mut interval = Duration::from_secs(code.interval.max(1));
        let deadline = tokio::time::Instant::now() + Duration::from_secs(code.expires_in);

        while tokio::time::Instant::now() < deadline {
            tokio::time::sleep(interval).await;
            let response = self.github(self.http.post(ACCESS_TOKEN_URL)).form(&form).send().await?;
            let answer = read_json(response).await?;
            if let Some(token) = text(&answer, "access_token") {
                return Ok(token);
            }
            match answer["error"].as_str() {
                Some("authorization_pending") => {}
                Some("slow_down") => interval += Duration::from_secs(5),
                error => {
                    return Err(internal(format!(
                        "GitHub did not complete the login: {} ({})",
                        error.unwrap_or("no error given"),
                        answer["error_description"].as_str().unwrap_or("no description")
                    )));
                }
            }
        }
        Err(internal("The code expired before it was entered."))
    }

    async fn exchange(&self, gh_token: &str) -> Result<CopilotToken, ProxyError> {
        let request = self
            .github(self.http.get(COPILOT_TOKEN_URL))
            .header("Authorization", format!("token {gh_token}"))
            .header("Editor-Version", CLIENT)
            .header("Editor-Plugin-Version", CLIENT);
        let answer = read_json(request.send().await?).await?;
        let expires_at = answer["expires_at"].as_i64().and_then(|seconds| DateTime::from_timestamp(seconds, 0));
        match (text(&answer, "token"), expires_at) {
            (Some(token), Some(expires_at)) => {
                Ok(CopilotToken { token, expires_at, api_base_url: text(&answer["endpoints"], "api") })
            }
            _ => Err(internal("GitHub's answer contains no Copilot token.")),
        }
    }

    fn github(&self, request: RequestBuilder) -> RequestBuilder {
        request.timeout(TIMEOUT).header("Accept", "application/json").header("User-Agent", CLIENT)
    }

    fn load(&self) -> Option<AuthState> {
        self.store.load(NAME).unwrap_or_else(|error| {
            log::warn!("{error}");
            None
        })
    }

    fn require(&self) -> Result<AuthState, ProxyError> {
        self.store.load(NAME)?.ok_or_else(not_connected)
    }

    fn write(&self, change: impl FnOnce(Option<AuthState>) -> Result<AuthState, ProxyError>) -> Result<(), ProxyError> {
        let _guard = self.write_lock.lock().unwrap_or_else(PoisonError::into_inner);
        let current = self.store.load(NAME)?;
        let changed = change(current.clone())?;
        if current.as_ref() == Some(&changed) { Ok(()) } else { self.store.save(&changed) }
    }
}

impl CopilotToken {
    fn apply(self, state: &mut AuthState) {
        state.copilot_token = Some(self.token);
        state.copilot_token_expires_at = Some(self.expires_at);
        if self.api_base_url.is_some() {
            state.upstream_api_base_url = self.api_base_url;
        }
    }
}

fn not_connected() -> ProxyError {
    internal("GitHub Copilot is not connected. Run 'AiProxy connect copilot' first.")
}

fn current_token(state: &AuthState) -> Option<String> {
    let expires_at = state.copilot_token_expires_at?;
    state.copilot_token.clone().filter(|token| !token.is_empty() && expires_at - Utc::now() > REFRESH_LEEWAY)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

#[async_trait]
impl AuthProvider for CopilotProvider {
    fn name(&self) -> &str {
        NAME
    }

    fn sign_in(&self) -> SignIn {
        SignIn::DeviceCode
    }

    fn is_connected(&self) -> bool {
        self.load().is_some()
    }

    fn selected_models(&self) -> Vec<String> {
        self.load().map(|s| s.selected_models).unwrap_or_default()
    }

    fn model_infos(&self) -> ModelInfos {
        self.load().map(|s| s.model_infos).unwrap_or_default()
    }

    fn upstream_base_url(&self) -> Option<String> {
        self.load().and_then(|s| s.upstream_api_base_url)
    }

    fn replacements(&self) -> BTreeMap<String, String> {
        self.load().map(|s| s.replacements).unwrap_or_default()
    }

    fn accepted_replacements(&self) -> BTreeSet<String> {
        self.load().map(|s| s.accepted_replacements).unwrap_or_default()
    }

    fn update_models(
        &self,
        change: &mut dyn FnMut(AuthState) -> Result<AuthState, ProxyError>,
    ) -> Result<(), ProxyError> {
        self.write(|state| change(state.ok_or_else(not_connected)?))
    }

    fn logout(&self) -> Result<bool, ProxyError> {
        self.store.delete(NAME)
    }

    async fn access_token(&self) -> Result<String, ProxyError> {
        if let Some(token) = current_token(&self.require()?) {
            return Ok(token);
        }

        let _guard = self.refresh_lock.lock().await;
        let state = self.require()?;
        if let Some(token) = current_token(&state) {
            return Ok(token);
        }
        let gh_token = state.gh_oauth_token.filter(|t| !t.is_empty()).ok_or_else(not_connected)?;

        log::info!("Refreshing Copilot bearer token.");
        let copilot = self.exchange(&gh_token).await?;
        let token = copilot.token.clone();
        self.write(|state| {
            let mut state = state.ok_or_else(not_connected)?;
            copilot.apply(&mut state);
            Ok(state)
        })?;
        Ok(token)
    }

    async fn fetch_catalog(&self) -> Result<Option<ModelCatalog>, ProxyError> {
        if !self.is_connected() {
            return Ok(None);
        }
        let token = self.access_token().await?;
        let base = self.upstream_base_url().unwrap_or_else(|| self.options.read().copilot.upstream_base_url.clone());
        let request = self.http.get(format!("{}/models", base.trim_end_matches('/'))).bearer_auth(token);
        let request = request.timeout(TIMEOUT).header("Accept", "application/json");
        Ok(Some(parse_catalog(&read_json(editor_headers(request).send().await?).await?)))
    }

    async fn prepare_request(&self, request: RequestBuilder) -> Result<RequestBuilder, ProxyError> {
        Ok(editor_headers(request.bearer_auth(self.access_token().await?))
            .header("OpenAI-Intent", "conversation-panel")
            // Copilot rejects images unless the client opts in.
            .header("Copilot-Vision-Request", "true"))
    }
}

fn editor_headers(request: RequestBuilder) -> RequestBuilder {
    request
        .header("Editor-Version", CLIENT)
        .header("Editor-Plugin-Version", CLIENT)
        .header("User-Agent", CLIENT)
        .header("Copilot-Integration-Id", "vscode-chat")
}

fn parse_catalog(answer: &Value) -> ModelCatalog {
    let mut catalog = ModelCatalog::default();
    for model in answer["data"].as_array().into_iter().flatten() {
        let Some(id) = text(model, "id") else { continue };
        catalog.listed.insert(id.clone());
        match rejection_reason(model) {
            Some(reason) => catalog.excluded.push((id, reason)),
            None => {
                catalog.models.insert(id, model_info(model));
            }
        }
    }
    catalog.excluded.sort();
    catalog
}

/// Why this proxy cannot use a model, or `None` if it can. Missing fields count as fine.
fn rejection_reason(model: &Value) -> Option<String> {
    if model["model_picker_enabled"] == false {
        return Some("model_picker_enabled=false".into());
    }
    let endpoints = endpoints(model);
    if !endpoints.is_empty() && !serves(&endpoints, "/chat/completions") && !serves(&endpoints, "/responses") {
        return Some(format!("no /chat/completions or /responses endpoint (supports: {})", endpoints.join(", ")));
    }
    let capabilities = &model["capabilities"];
    if let Some(kind) = text(capabilities, "type").filter(|kind| !kind.eq_ignore_ascii_case("chat")) {
        return Some(format!("capabilities.type={kind}"));
    }
    (capabilities["supports"]["streaming"] == false).then(|| "streaming not supported".into())
}

fn model_info(model: &Value) -> ModelInfo {
    let capabilities = &model["capabilities"];
    let (limits, supports) = (&capabilities["limits"], &capabilities["supports"]);
    let endpoints = endpoints(model);
    ModelInfo {
        name: text(model, "name"),
        family: text(capabilities, "family"),
        max_context_window_tokens: limits["max_context_window_tokens"].as_u64(),
        max_output_tokens: limits["max_output_tokens"].as_u64(),
        supports_vision: supports["vision"].as_bool(),
        supports_tool_calls: supports["tool_calls"].as_bool(),
        uses_responses_api: !serves(&endpoints, "/chat/completions") && serves(&endpoints, "/responses"),
        reasoning_efforts: strings(&supports["reasoning_effort"]).into_iter().map(str::to_string).collect(),
    }
}

fn endpoints(model: &Value) -> Vec<&str> {
    strings(&model["supported_endpoints"])
}

fn strings(value: &Value) -> Vec<&str> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|s| !s.is_empty()).collect()
}

/// Ignores WebSocket variants ("ws:/responses"), which this proxy does not speak.
fn serves(endpoints: &[&str], path: &str) -> bool {
    endpoints.iter().map(|e| e.to_ascii_lowercase()).any(|e| !e.starts_with("ws:") && e.ends_with(path))
}
