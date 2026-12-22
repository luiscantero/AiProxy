use std::sync::Arc;

use aiproxy_core::auth::{AuthProvider, AuthState, OpenAiCompatibleProvider, TokenStore};
use aiproxy_core::options::OpenAiCompatibleOptions;

use crate::support::{MemoryStore, strings};

fn create(state: Option<AuthState>, api_key: &str, models: &[&str]) -> (OpenAiCompatibleProvider, Arc<MemoryStore>) {
    let store = Arc::new(MemoryStore::default());
    if let Some(state) = state {
        store.save(&AuthState { provider: "openai".into(), ..state }).unwrap();
    }
    let options = OpenAiCompatibleOptions {
        name: "openai".into(),
        base_url: "https://api.openai.com/v1".into(),
        api_key: api_key.into(),
        models: strings(models),
    };
    (OpenAiCompatibleProvider::new(options, store.clone(), reqwest::Client::new()), store)
}

fn stored(key: &str) -> Option<AuthState> {
    Some(AuthState { api_key: Some(key.into()), ..Default::default() })
}

#[tokio::test]
async fn a_stored_key_wins_over_a_configured_one() {
    assert_eq!(create(stored("sk-stored"), "sk-config", &[]).0.access_token().await.unwrap(), "sk-stored");
    assert_eq!(create(None, "sk-config", &[]).0.access_token().await.unwrap(), "sk-config");

    let (provider, _) = create(None, "", &[]);
    assert!(!provider.is_connected());
    assert!(provider.access_token().await.unwrap_err().to_string().contains("connect openai"));
}

#[test]
fn stored_models_and_address_win_over_configured_ones() {
    let state = AuthState {
        selected_models: strings(&["gpt-4o"]),
        upstream_api_base_url: Some("https://stored/v1".into()),
        ..Default::default()
    };
    let (provider, _) = create(Some(state), "", &["gpt-3.5"]);
    assert_eq!(provider.selected_models(), ["gpt-4o"]);
    assert_eq!(provider.upstream_base_url().as_deref(), Some("https://stored/v1"));

    let (provider, _) = create(None, "", &["gpt-4o-mini"]);
    assert_eq!(provider.selected_models(), ["gpt-4o-mini"]);
    assert_eq!(provider.upstream_base_url().as_deref(), Some("https://api.openai.com/v1"));
}

#[test]
fn logout_removes_the_stored_state() {
    let (provider, store) = create(stored("sk"), "", &[]);
    assert!(provider.logout().unwrap());
    assert!(store.load("openai").unwrap().is_none());
    assert!(!provider.logout().unwrap());
}

#[tokio::test]
async fn requests_carry_the_key_as_a_bearer_token() {
    let (provider, _) = create(stored("sk-abc"), "", &[]);
    let request = provider.prepare_request(reqwest::Client::new().post("https://example/chat")).await.unwrap();
    assert_eq!(request.build().unwrap().headers()["authorization"], "Bearer sk-abc");
}

/// The files written by the C# version have to stay readable, or everyone would have to sign in again.
#[test]
fn reads_and_writes_the_established_file_format() {
    let json = r#"{"Provider":"copilot","GhOAuthToken":"gh","CopilotToken":"t","CopilotTokenExpiresAt":"2026-12-22T16:10:27+00:00","UpstreamApiBaseUrl":"https://api","SelectedModels":["a"],"ModelInfos":{"a":{"Name":"A","MaxContextWindowTokens":1000000,"SupportsVision":true,"UsesResponsesApi":true,"ReasoningEfforts":["low"]}},"Replacements":{"old":"a"}}"#;
    let state: AuthState = serde_json::from_str(json).unwrap();
    assert_eq!(state.gh_oauth_token.as_deref(), Some("gh"));
    assert_eq!(state.copilot_token_expires_at.unwrap().timestamp(), 1_797_955_827);
    assert_eq!(state.model_infos["a"].max_context_window_tokens, Some(1_000_000));
    assert!(state.model_infos["a"].uses_responses_api);
    assert_eq!(state.replacements["old"], "a");

    let written: serde_json::Value = serde_json::to_value(&state).unwrap();
    assert_eq!(written["GhOAuthToken"], "gh");
    assert_eq!(written["ModelInfos"]["a"]["ReasoningEfforts"][0], "low");
    assert!(written.get("ApiKey").is_none());
}

#[cfg(windows)]
#[test]
fn the_encrypted_store_round_trips() {
    let directory = std::env::temp_dir().join(format!("aiproxy-test-{}", std::process::id()));
    let store = aiproxy_core::auth::EncryptedStore::new(directory.clone()).unwrap();
    let state = AuthState { provider: "openai".into(), api_key: Some("sk-secret".into()), ..Default::default() };
    store.save(&state).unwrap();

    let file = std::fs::read(store.path("openai")).unwrap();
    assert!(!file.windows(9).any(|w| w == b"sk-secret"));
    assert_eq!(store.load("openai").unwrap().unwrap().api_key.as_deref(), Some("sk-secret"));
    assert!(store.delete("openai").unwrap());
    assert!(store.load("openai").unwrap().is_none());
    std::fs::remove_dir_all(directory).unwrap();
}
