//! Retirement end to end: the real server, pipeline and provider against an upstream whose model
//! list changes.

use aiproxy_core::auth::ModelInfo;
use aiproxy_core::error::ProxyError;
use aiproxy_core::models::replacement::{ModelReplacement, SelectableModel, replace};
use aiproxy_core::models::resolver::{list_published, resolve_requested};
use aiproxy_core::models::retired;
use aiproxy_core::options::{FallbackChain, GearOptions, ReasoningEffortOptions};
use serde_json::json;

use crate::server::Proxy;
use crate::support::strings;

#[test]
fn recognizes_errors_that_mean_a_model_is_gone() {
    let gone = r#"{"error":{"message":"The requested model \"x\" has been deprecated and is no longer available.","code":"model_deprecated"}}"#;
    for (status, body, expected) in [
        (400, r#"{"error":{"message":"The requested model is not supported.","code":"model_not_supported"}}"#, true),
        (400, gone, true),
        (
            404,
            r#"{"error":{"message":"The model `x` does not exist or you do not have access to it.","code":"model_not_found"}}"#,
            true,
        ),
        (404, r#"{"type":"error","error":{"type":"not_found_error","message":"model: claude-opus-5"}}"#, true),
        (400, r#"{"error":{"message":"foo/bar is not a valid model ID","code":400}}"#, true),
        (400, "The requested model is not supported.", true),
        (400, r#"{"error":{"message":"This model does not support image input.","code":"invalid_request"}}"#, false),
        (400, r#"{"error":{"message":"max_tokens is too large for this model"}}"#, false),
        (404, r#"{"error":{"message":"No endpoints found that support tool use.","code":404}}"#, false),
        (503, r#"{"error":{"code":"model_not_found"}}"#, false),
    ] {
        assert_eq!(retired::is_retired(status, body), expected, "{status} {body}");
    }
}

#[tokio::test]
async fn a_retired_model_is_replaced_and_the_request_still_succeeds() {
    let proxy = Proxy::start(&["claude-opus-5", "gpt-5.6-sol"]).await;
    proxy.upstream.offer(&["claude-opus-5.5", "claude-opus-5.6", "gpt-5.6-sol"]);

    assert_eq!(proxy.chat("claude-opus-5").await, "answer from claude-opus-5.6");
    assert_eq!(proxy.upstream.take_requested(), ["claude-opus-5", "claude-opus-5.6"]);
    assert_eq!(proxy.selected(), ["claude-opus-5.6", "gpt-5.6-sol"]);

    // From then on the old id goes straight to the new model and stays listed.
    assert_eq!(proxy.chat("claude-opus-5").await, "answer from claude-opus-5.6");
    assert_eq!(proxy.upstream.take_requested(), ["claude-opus-5.6"]);
    let published: Vec<_> = list_published(&*proxy.provider()).into_iter().map(|p| p.id).collect();
    assert_eq!(published, ["claude-opus-5.6", "gpt-5.6-sol", "claude-opus-5"]);
}

#[tokio::test]
async fn without_a_successor_another_selected_model_answers_and_the_selection_is_kept() {
    let proxy = Proxy::start(&["claude-opus-5", "gpt-5.6-sol"]).await;
    proxy.upstream.offer(&["gpt-5.6-sol", "claude-sonnet-6"]);

    assert!(!proxy.app.options.read().fallback.enabled);
    assert_eq!(proxy.chat("claude-opus-5").await, "answer from gpt-5.6-sol");
    assert_eq!(proxy.selected(), ["claude-opus-5", "gpt-5.6-sol"]);
}

#[tokio::test]
async fn a_model_that_is_refused_but_still_listed_is_not_replaced() {
    let proxy = Proxy::start(&["claude-opus-5"]).await;
    proxy.upstream.offer(&["claude-opus-5", "claude-opus-5.6"]);
    proxy.upstream.refuse("claude-opus-5");

    assert_eq!(proxy.try_chat("claude-opus-5").await.0, 404);
    assert_eq!(proxy.selected(), ["claude-opus-5"]);
}

#[tokio::test]
async fn nothing_is_replaced_when_switched_off() {
    let proxy = Proxy::start(&["claude-opus-5", "gpt-5.6-sol"]).await;
    proxy.app.options.write().model_replacement.enabled = false;
    proxy.upstream.offer(&["claude-opus-5.6", "gpt-5.6-sol"]);

    proxy.app.replacements.refresh_all().await;

    assert_eq!(proxy.try_chat("claude-opus-5").await.0, 404);
    assert_eq!(proxy.selected(), ["claude-opus-5", "gpt-5.6-sol"]);
}

#[tokio::test]
async fn refresh_replaces_a_retired_model_everywhere_it_is_referenced() {
    let proxy = Proxy::start(&["claude-opus-5"]).await;
    {
        let mut options = proxy.app.options.write();
        options.gearbox.gears =
            vec![GearOptions { position: "1".into(), label: "Opus".into(), model: "claude-opus-5".into() }];
        options.fallback.exclude = strings(&["claude-opus-5"]);
        options.fallback.chains = vec![FallbackChain { models: strings(&["gpt-5.6-sol", "claude-opus-5"]) }];
    }
    proxy.app.options.write().caveman.model = "claude-opus-5".into();
    proxy.app.options.write().caveman.provider = "fake".into();
    proxy.upstream.offer(&["claude-opus-5.6"]);

    proxy.app.replacements.refresh_all().await;

    assert_eq!(proxy.selected(), ["claude-opus-5.6"]);
    let options = proxy.app.options.read();
    assert_eq!(options.fallback.exclude, ["claude-opus-5.6"]);
    assert_eq!(options.fallback.chains[0].models, ["gpt-5.6-sol", "claude-opus-5.6"]);
    assert_eq!(options.caveman.model, "claude-opus-5.6");
}

#[tokio::test]
async fn refresh_keeps_the_selection_when_the_list_is_empty_or_unavailable() {
    let proxy = Proxy::start(&["claude-opus-5"]).await;
    proxy.upstream.offer(&[]);
    proxy.app.replacements.refresh_all().await;
    proxy.upstream.go_down();
    proxy.app.replacements.refresh_all().await;
    assert_eq!(proxy.selected(), ["claude-opus-5"]);
}

#[tokio::test]
async fn refresh_leaves_a_model_the_upstream_never_listed_alone() {
    // A custom deployment name that works although /models does not mention it.
    let proxy = Proxy::start(&["gpt-4"]).await;
    proxy
        .provider()
        .update_models(&mut |mut state| {
            state.model_infos = [("gpt-4.1".to_string(), ModelInfo::default())].into();
            Ok(state)
        })
        .unwrap();
    proxy.upstream.offer(&["gpt-4.1"]);

    proxy.app.replacements.refresh_all().await;

    assert_eq!(proxy.selected(), ["gpt-4"]);
}

#[test]
fn replacing_a_replacement_redirects_every_older_id() {
    let mut state =
        aiproxy_core::auth::AuthState { selected_models: strings(&["opus-5", "sol"]), ..Default::default() };
    replace(&mut state, "opus-5", "opus-5.6");
    replace(&mut state, "opus-5.6", "opus-6");
    assert_eq!(state.selected_models, ["opus-6", "sol"]);
    assert_eq!(
        state.replacements,
        [("opus-5".to_string(), "opus-6".to_string()), ("opus-5.6".to_string(), "opus-6".to_string())].into()
    );
}

fn summary(models: &[SelectableModel]) -> Vec<(&str, bool, bool)> {
    models.iter().map(|m| (m.id.as_str(), m.selected, m.retired)).collect()
}

#[tokio::test]
async fn the_user_decides_what_replaces_a_model_without_a_successor() {
    let proxy = Proxy::start(&["gemini-3.6-flash", "gpt-5.6-sol"]).await;
    let service = &proxy.app.replacements;
    proxy.upstream.offer(&["gpt-5.6-sol", "claude-sonnet-6"]);
    service.refresh_all().await;

    let before = proxy.state().await;
    assert_eq!(
        summary(&before.models),
        [("gemini-3.6-flash", true, true), ("gpt-5.6-sol", true, false), ("claude-sonnet-6", false, false)]
    );

    service.replace("fake", "gemini-3.6-flash", "claude-sonnet-6").await.unwrap();
    let after = proxy.state().await;
    assert_eq!(summary(&after.models), [("claude-sonnet-6", true, false), ("gpt-5.6-sol", true, false)]);
    assert_eq!(
        after.replacements,
        [ModelReplacement { from: "gemini-3.6-flash".into(), to: "claude-sonnet-6".into(), accepted: false }]
    );
    assert_eq!(proxy.chat("gemini-3.6-flash").await, "answer from claude-sonnet-6");

    // Changing your mind redirects the same old id, and forgetting it stops accepting it.
    service.replace("fake", "gemini-3.6-flash", "gpt-5.6-sol").await.unwrap();
    assert_eq!(proxy.chat("gemini-3.6-flash").await, "answer from gpt-5.6-sol");
    service.forget("fake", "gemini-3.6-flash").await.unwrap();
    assert_eq!(proxy.try_chat("gemini-3.6-flash").await.0, 404);
}

#[tokio::test]
async fn an_accepted_replacement_keeps_working_until_the_next_swap() {
    let proxy = Proxy::start(&["claude-opus-5"]).await;
    let service = &proxy.app.replacements;
    let entries = async || {
        let replacements = proxy.state().await.replacements;
        replacements.into_iter().map(|r| (r.from, r.to, r.accepted)).collect::<Vec<_>>()
    };
    let entry = |from: &str, to: &str, accepted| (from.to_string(), to.to_string(), accepted);
    proxy.upstream.offer(&["claude-opus-5.6"]);
    service.refresh_all().await;
    assert_eq!(entries().await, [entry("claude-opus-5", "claude-opus-5.6", false)]);

    let accept = json!({ "provider": "fake", "from": "claude-opus-5" });
    assert_eq!(proxy.post("/models/accept", accept).await.0, 200);
    service.refresh_all().await;
    assert_eq!(entries().await, [entry("claude-opus-5", "claude-opus-5.6", true)]);
    assert_eq!(proxy.chat("claude-opus-5").await, "answer from claude-opus-5.6");
    assert!(matches!(service.accept("fake", "never-replaced").await, Err(ProxyError::Rejected(_))));

    // The next retirement is news, the accepted one is not.
    proxy.upstream.offer(&["claude-opus-6", "claude-sonnet-6"]);
    service.refresh_all().await;
    assert_eq!(
        entries().await,
        [entry("claude-opus-5", "claude-opus-6", true), entry("claude-opus-5.6", "claude-opus-6", false)]
    );

    service.replace("fake", "claude-opus-5", "claude-sonnet-6").await.unwrap();
    assert_eq!(entries().await[0], entry("claude-opus-5", "claude-sonnet-6", false));
}

#[tokio::test]
async fn a_retired_model_can_be_removed_without_a_stand_in() {
    let proxy = Proxy::start(&["gemini-3.6-flash", "gpt-5.6-sol"]).await;
    proxy.upstream.offer(&["gpt-5.6-sol"]);
    proxy.app.replacements.refresh_all().await;

    proxy.app.replacements.select("fake", "gemini-3.6-flash", false).await.unwrap();

    assert_eq!(summary(&proxy.state().await.models), [("gpt-5.6-sol", true, false)]);
    assert_eq!(proxy.try_chat("gemini-3.6-flash").await.0, 404);
}

#[tokio::test]
async fn deselecting_a_replacement_also_drops_the_old_id() {
    let proxy = Proxy::start(&["claude-opus-5", "gpt-5.6-sol"]).await;
    proxy.upstream.offer(&["claude-opus-5.6", "gpt-5.6-sol"]);
    proxy.app.replacements.refresh_all().await;

    proxy.app.replacements.select("fake", "claude-opus-5.6", false).await.unwrap();

    let state = proxy.state().await;
    assert!(state.replacements.is_empty());
    assert_eq!(proxy.selected(), ["gpt-5.6-sol"]);
}

#[tokio::test]
async fn rejects_selections_that_would_break_the_proxy() {
    let proxy = Proxy::start(&["gpt-5.6-sol"]).await;
    let service = &proxy.app.replacements;
    for result in [
        service.select("fake", "gpt-5.6-sol", false).await,
        service.select("fake", "made-up", true).await,
        service.replace("fake", "gpt-5.6-sol", "made-up").await,
        service.replace("fake", "never-selected", "gpt-5.6-sol").await,
        service.select("nobody", "gpt-5.6-sol", true).await,
    ] {
        assert!(matches!(result, Err(ProxyError::Rejected(_))));
    }
    assert_eq!(proxy.selected(), ["gpt-5.6-sol"]);
}

#[tokio::test]
async fn automatic_gears_follow_the_selection_and_keep_the_engaged_model() {
    let proxy = Proxy::start(&["claude-opus-5", "claude-sonnet-5"]).await;
    proxy.app.options.write().model_priority_high_to_low = strings(&["Opus", "Sonnet", "Haiku"]);
    proxy.app.replacements.select("fake", "claude-sonnet-5", true).await.unwrap();
    assert_eq!(proxy.gears(), ["claude-sonnet-5", "claude-opus-5"]);
    proxy.app.gearbox_state.select("2");

    proxy.upstream.offer(&["claude-opus-5.6", "claude-sonnet-5", "claude-haiku-5"]);
    proxy.app.replacements.refresh_all().await;
    proxy.app.replacements.select("fake", "claude-haiku-5", true).await.unwrap();

    assert_eq!(proxy.gears(), ["claude-haiku-5", "claude-sonnet-5", "claude-opus-5.6"]);
    assert_eq!(proxy.app.gearbox_state.selected(), "3");

    proxy.app.replacements.select("fake", "claude-opus-5.6", false).await.unwrap();
    assert!(proxy.app.gearbox_state.is_neutral());
}

#[tokio::test]
async fn an_effort_the_replacement_lacks_falls_back_to_its_default() {
    let proxy = Proxy::start(&["claude-opus-5.6"]).await;
    let info = ModelInfo { reasoning_efforts: strings(&["low", "high"]), ..Default::default() };
    proxy
        .provider()
        .update_models(&mut |mut state| {
            state.replacements = [("claude-opus-5".to_string(), "claude-opus-5.6".to_string())].into();
            state.model_infos = [("claude-opus-5.6".to_string(), info.clone())].into();
            Ok(state)
        })
        .unwrap();
    let efforts = ReasoningEffortOptions { enabled: true, levels: vec![] };
    let resolve = |id: &str| {
        let resolved = resolve_requested(&[proxy.provider()], id, &efforts)?;
        Some(json!([resolved.model, resolved.reasoning_effort]))
    };

    assert_eq!(resolve("claude-opus-5:high"), Some(json!(["claude-opus-5.6", "high"])));
    assert_eq!(resolve("claude-opus-5:max"), Some(json!(["claude-opus-5.6", null])));
    assert_eq!(resolve("claude-opus-5.6:max"), None);
}
