use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub type ModelInfos = BTreeMap<String, ModelInfo>;

/// Everything stored for one provider.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct AuthState {
    pub provider: String,
    #[serde(rename = "GhOAuthToken", skip_serializing_if = "Option::is_none")]
    pub gh_oauth_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copilot_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copilot_token_expires_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// For Copilot this differs by plan and comes with the token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_api_base_url: Option<String>,
    pub selected_models: Vec<String>,
    pub model_infos: ModelInfos,
    /// Retired model ids and the selected model answering for each.
    pub replacements: BTreeMap<String, String>,
    /// Replaced ids the user has accepted. They keep working but need no more attention.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub accepted_replacements: BTreeSet<String>,
}

/// What a provider reports about a model. `None` means it did not say.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct ModelInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_context_window_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_tool_calls: Option<bool>,
    /// The model only accepts `/responses`, not `/chat/completions`.
    pub uses_responses_api: bool,
    /// The thinking-effort levels the model accepts, in the provider's spelling.
    pub reasoning_efforts: Vec<String>,
}
