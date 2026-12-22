use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;

use super::{AuthProvider, AuthState, ModelCatalog, ModelInfo, ModelInfos, SignIn, TokenStore, read_json};
use crate::error::{ProxyError, internal};
use crate::options::OpenAiCompatibleOptions;

/// Any upstream that speaks the OpenAI wire format and takes an API key.
pub struct OpenAiCompatibleProvider {
    options: OpenAiCompatibleOptions,
    store: Arc<dyn TokenStore>,
    http: reqwest::Client,
    /// Held while the stored state is read, changed and written back.
    write_lock: Mutex<()>,
}

impl OpenAiCompatibleProvider {
    pub fn new(options: OpenAiCompatibleOptions, store: Arc<dyn TokenStore>, http: reqwest::Client) -> Self {
        Self { options, store, http, write_lock: Mutex::new(()) }
    }

    /// Checks an API key by listing the models with it, then stores it. An earlier model
    /// selection is kept.
    pub async fn connect(&self, api_key: &str) -> Result<(), ProxyError> {
        let catalog = self.list(&self.options.base_url, api_key).await?;
        if catalog.models.is_empty() {
            return Err(internal("The provider returned no models."));
        }
        self.write(|mut state| {
            state.api_key = Some(api_key.into());
            state.upstream_api_base_url = Some(self.options.base_url.clone());
            Ok(state)
        })
    }

    pub fn base_url(&self) -> &str {
        &self.options.base_url
    }

    async fn list(&self, base_url: &str, api_key: &str) -> Result<ModelCatalog, ProxyError> {
        let request = self
            .http
            .get(format!("{}/models", base_url.trim_end_matches('/')))
            .timeout(Duration::from_secs(100))
            .bearer_auth(api_key)
            .header("Accept", "application/json");
        let answer = read_json(request.send().await?).await?;

        let mut catalog = ModelCatalog::default();
        for model in answer["data"].as_array().into_iter().flatten() {
            let Some(id) = model["id"].as_str().filter(|id| !id.is_empty()) else { continue };
            catalog.listed.insert(id.into());
            catalog.models.insert(
                id.into(),
                ModelInfo {
                    name: model["name"].as_str().map(str::to_string),
                    family: Some(self.options.name.clone()),
                    max_context_window_tokens: model["context_length"].as_u64(),
                    ..Default::default()
                },
            );
        }
        Ok(catalog)
    }

    fn load(&self) -> Option<AuthState> {
        self.store.load(&self.options.name).unwrap_or_else(|error| {
            log::warn!("{error}");
            None
        })
    }

    fn api_key(&self) -> Option<String> {
        let stored = self.load().and_then(|s| s.api_key);
        stored.filter(|k| !k.is_empty()).or_else(|| Some(self.options.api_key.clone()).filter(|k| !k.is_empty()))
    }

    fn write(&self, change: impl FnOnce(AuthState) -> Result<AuthState, ProxyError>) -> Result<(), ProxyError> {
        let _guard = self.write_lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut state = self.store.load(&self.options.name)?.unwrap_or_default();
        state.provider = self.options.name.clone();
        // A provider set up in the configuration alone has nothing stored yet, so its first
        // change starts from the configured models. Key and address stay in the configuration.
        if state.selected_models.is_empty() {
            state.selected_models = self.options.models.clone();
        }
        let changed = change(state.clone())?;
        if changed == state { Ok(()) } else { self.store.save(&changed) }
    }
}

#[async_trait]
impl AuthProvider for OpenAiCompatibleProvider {
    fn name(&self) -> &str {
        &self.options.name
    }

    fn sign_in(&self) -> SignIn {
        SignIn::ApiKey
    }

    fn is_connected(&self) -> bool {
        self.api_key().is_some()
    }

    fn selected_models(&self) -> Vec<String> {
        let stored = self.load().map(|s| s.selected_models).filter(|m| !m.is_empty());
        stored.unwrap_or_else(|| self.options.models.clone())
    }

    fn model_infos(&self) -> ModelInfos {
        self.load().map(|s| s.model_infos).unwrap_or_default()
    }

    fn upstream_base_url(&self) -> Option<String> {
        let stored = self.load().and_then(|s| s.upstream_api_base_url).filter(|url| !url.is_empty());
        Some(stored.unwrap_or_else(|| self.options.base_url.clone()))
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
        self.write(change)
    }

    fn logout(&self) -> Result<bool, ProxyError> {
        self.store.delete(&self.options.name)
    }

    async fn access_token(&self) -> Result<String, ProxyError> {
        self.api_key().ok_or_else(|| {
            let name = &self.options.name;
            internal(format!("No API key for '{name}'. Run 'AiProxy connect {name}' first."))
        })
    }

    async fn fetch_catalog(&self) -> Result<Option<ModelCatalog>, ProxyError> {
        let Some(key) = self.api_key() else { return Ok(None) };
        let base_url = self.upstream_base_url().unwrap_or_default();
        self.list(&base_url, &key).await.map(Some)
    }
}
