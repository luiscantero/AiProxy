//! Providers: who answers a model, and how requests to them are authenticated.

mod copilot;
mod openai_compatible;
mod state;
mod store;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;

pub use copilot::{CopilotProvider, DeviceCode};
pub use openai_compatible::OpenAiCompatibleProvider;
pub use state::{AuthState, ModelInfo, ModelInfos};
pub use store::{EncryptedStore, TokenStore};

use crate::error::{ProxyError, internal};

pub type ProviderRef = Arc<dyn AuthProvider>;

/// How a user connects to a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SignIn {
    DeviceCode,
    ApiKey,
}

/// What a provider offers right now, as opposed to what was selected.
#[derive(Debug, Clone, Default)]
pub struct ModelCatalog {
    /// The models this proxy can use.
    pub models: ModelInfos,
    /// Every listed id, including the excluded ones. A hidden model may keep working, so only an
    /// id missing from this wider set counts as retired before a request has failed.
    pub listed: HashSet<String>,
    /// Listed models this proxy cannot use, and why.
    pub excluded: Vec<(String, String)>,
}

/// An authenticated upstream. State lives in the [`TokenStore`] and is read on every call, so a
/// login or selection made by another AiProxy process takes effect immediately.
#[async_trait]
pub trait AuthProvider: Send + Sync {
    fn name(&self) -> &str;
    fn sign_in(&self) -> SignIn;
    fn is_connected(&self) -> bool;

    /// The models offered to clients.
    fn selected_models(&self) -> Vec<String>;
    fn model_infos(&self) -> ModelInfos;
    fn upstream_base_url(&self) -> Option<String>;

    /// Retired model ids and the selected model answering for each.
    fn replacements(&self) -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    /// The replaced ids whose replacement the user has accepted.
    fn accepted_replacements(&self) -> BTreeSet<String> {
        BTreeSet::new()
    }

    /// Changes the stored state, serialized with the provider's own writes. An unchanged state is
    /// not written.
    fn update_models(
        &self,
        _change: &mut dyn FnMut(AuthState) -> Result<AuthState, ProxyError>,
    ) -> Result<(), ProxyError> {
        Err(internal(format!("Provider '{}' does not store a model selection.", self.name())))
    }

    /// Removes the stored state. False when there was none.
    fn logout(&self) -> Result<bool, ProxyError> {
        Ok(false)
    }

    async fn access_token(&self) -> Result<String, ProxyError>;

    /// Reads what the upstream offers right now. `None` when not connected.
    async fn fetch_catalog(&self) -> Result<Option<ModelCatalog>, ProxyError> {
        Ok(None)
    }

    /// Adds authentication and any provider-specific headers.
    async fn prepare_request(&self, request: reqwest::RequestBuilder) -> Result<reqwest::RequestBuilder, ProxyError> {
        Ok(request.bearer_auth(self.access_token().await?))
    }
}

/// Reads a JSON response, turning an error status into an error.
async fn read_json(response: reqwest::Response) -> Result<Value, ProxyError> {
    let status = response.status();
    if !status.is_success() {
        return Err(ProxyError::Transport(format!("The provider answered with {status}.")));
    }
    Ok(response.json().await?)
}

/// Opens a page in the default browser, if there is one.
pub fn open_browser(url: &str) {
    #[cfg(windows)]
    let command = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(not(windows))]
    let command = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(error) = command {
        log::debug!("Could not open the browser: {error}");
    }
}
