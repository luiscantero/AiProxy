use std::sync::Mutex;

use aiproxy_core::auth::{ModelInfo, ProviderRef};
use aiproxy_core::error::ProxyError;
use aiproxy_core::models::resolver::ProviderModels;
use aiproxy_core::options::{AiProxyOptions, FallbackChain, FallbackMode, FallbackOptions, SharedOptions};
use aiproxy_core::pipeline::ChatMiddleware;
use aiproxy_core::pipeline::middlewares::ModelFallback;
use serde_json::json;

use crate::support::{context, invoke, object, request, strings, stub, stub_with};

fn on() -> FallbackOptions {
    FallbackOptions { enabled: true, ..Default::default() }
}

fn chain(models: &[&str]) -> FallbackOptions {
    FallbackOptions { chains: vec![FallbackChain { models: strings(models) }], ..on() }
}

fn options(fallback: FallbackOptions, priority: &[&str]) -> SharedOptions {
    SharedOptions::new(AiProxyOptions { fallback, model_priority_high_to_low: strings(priority), ..Default::default() })
}

fn status(status: u16) -> ProxyError {
    ProxyError::Upstream { status, body: "failed".into() }
}

/// Requests the first provider's first model while the `failing` models answer with an error.
/// Returns the models tried, the provider reached and the outcome.
async fn try_models(
    fallback: FallbackOptions,
    priority: &[&str],
    providers: Vec<ProviderRef>,
    failing: &[(&str, ProxyError)],
) -> (Vec<String>, String, Result<(), ProxyError>) {
    let primary = providers[0].selected_models()[0].clone();
    let mut context = context(&primary, providers[0].clone(), request("user", "hi"));
    let middleware = ModelFallback::new(options(fallback, priority), providers);
    let tried = Mutex::new(Vec::new());
    let result = invoke(&middleware, &mut context, |c| {
        assert_eq!(c.request["model"], c.model.as_str());
        tried.lock().unwrap().push(c.model.clone());
        match failing.iter().find(|(model, _)| *model == c.model) {
            Some((_, error)) => Err(error.clone()),
            None => Ok(()),
        }
    })
    .await;
    (tried.into_inner().unwrap(), context.provider.name().into(), result)
}

#[tokio::test]
async fn passes_through_when_disabled() {
    let providers = vec![stub(&["primary", "backup"])];
    let (tried, _, result) = try_models(FallbackOptions::default(), &[], providers, &[("primary", status(503))]).await;
    assert_eq!(tried, ["primary"]);
    assert_eq!(result, Err(status(503)));
}

#[tokio::test]
async fn follows_an_explicit_chain_across_providers_and_skips_unknown_models() {
    let providers = vec![stub(&["primary"]), stub(&["third"])];
    let chain = chain(&["primary", "missing", "third"]);
    let (tried, provider, result) = try_models(chain, &[], providers, &[("primary", status(500))]).await;
    assert_eq!(tried, ["primary", "third"]);
    assert_eq!(provider, "third");
    assert_eq!(result, Ok(()));
}

#[tokio::test]
async fn does_not_retry_a_bad_request() {
    let providers = vec![stub(&["primary", "backup"])];
    let (tried, _, result) =
        try_models(chain(&["primary", "backup"]), &[], providers, &[("primary", status(400))]).await;
    assert_eq!(tried, ["primary"]);
    assert_eq!(result, Err(status(400)));
}

#[tokio::test]
async fn reports_the_last_error_when_every_model_fails() {
    for error in [status(429), ProxyError::Transport("connection reset".into())] {
        let failing = [("primary", status(503)), ("backup", error.clone())];
        let (tried, _, result) = try_models(on(), &[], vec![stub(&["primary", "backup"])], &failing).await;
        assert_eq!(tried, ["primary", "backup"]);
        assert_eq!(result, Err(error));
    }
}

#[tokio::test]
async fn auto_mode_needs_no_configuration_and_honours_exclusions() {
    let models = || vec![stub(&["primary", "backup"])];
    let (tried, ..) = try_models(on(), &[], models(), &[("primary", status(503))]).await;
    assert_eq!(tried, ["primary", "backup"]);

    let excluded = FallbackOptions { exclude: strings(&["backup"]), ..on() };
    let (tried, ..) = try_models(excluded, &[], models(), &[("primary", status(503))]).await;
    assert_eq!(tried, ["primary"]);

    let chains_only = FallbackOptions { mode: FallbackMode::Chains, ..on() };
    let (tried, ..) = try_models(chains_only, &[], models(), &[("primary", status(503))]).await;
    assert_eq!(tried, ["primary"]);
}

#[tokio::test]
async fn auto_mode_skips_models_that_cannot_serve_the_request() {
    let infos = [
        ("no-tools", ModelInfo { supports_tool_calls: Some(false), ..Default::default() }),
        ("tool-capable", ModelInfo { supports_tool_calls: Some(true), ..Default::default() }),
    ];
    let provider = stub_with(&infos, &["primary", "no-tools", "tool-capable"]);
    let middleware = ModelFallback::new(options(on(), &[]), vec![provider.clone()]);
    let body = object(json!({ "messages": [], "tools": [{ "type": "function" }] }));
    let mut context = context("primary", provider, body);

    invoke(&middleware, &mut context, |c| if c.model == "primary" { Err(status(429)) } else { Ok(()) }).await.unwrap();

    assert_eq!(context.model, "tool-capable");
}

fn sized(family: &str, window: u64) -> ModelInfo {
    ModelInfo { family: Some(family.into()), max_context_window_tokens: Some(window), ..Default::default() }
}

#[tokio::test]
async fn auto_mode_prefers_the_family_and_a_large_enough_context_window() {
    let one = FallbackOptions { max_candidates: 1, ..on() };
    let infos =
        [("primary", sized("gpt", 100_000)), ("other", sized("claude", 200_000)), ("same", sized("gpt", 128_000))];
    let provider = stub_with(&infos, &["primary", "other", "same"]);
    let (tried, ..) = try_models(one, &[], vec![provider], &[("primary", status(503))]).await;
    assert_eq!(tried, ["primary", "same"]);

    let infos = [("primary", sized("a", 200_000)), ("small", sized("a", 8_000)), ("big", sized("b", 200_000))];
    let provider = stub_with(&infos, &["primary", "small", "big"]);
    let (tried, ..) = try_models(on(), &[], vec![provider], &[("primary", status(503))]).await;
    assert_eq!(tried, ["primary", "big"]);
}

#[tokio::test]
async fn auto_mode_steps_down_the_priority_order_and_up_only_as_a_last_resort() {
    let priority = ["Opus", "Sonnet", "Haiku"];
    let models = || vec![stub(&["claude-sonnet-5", "claude-opus-5", "claude-haiku-5"])];

    let (tried, ..) = try_models(on(), &priority, models(), &[("claude-sonnet-5", status(503))]).await;
    assert_eq!(tried, ["claude-sonnet-5", "claude-haiku-5"]);

    let failing = [("claude-sonnet-5", status(503)), ("claude-haiku-5", status(503))];
    let (tried, ..) = try_models(on(), &priority, models(), &failing).await;
    assert_eq!(tried, ["claude-sonnet-5", "claude-haiku-5", "claude-opus-5"]);
}

#[tokio::test]
async fn auto_mode_tries_another_version_of_the_same_model_first() {
    let one = FallbackOptions { max_candidates: 1, ..on() };
    let providers = vec![stub(&["claude-opus-5.6", "claude-sonnet-5", "claude-opus-5.5"])];
    let (tried, ..) = try_models(one, &["Opus", "Sonnet"], providers, &[("claude-opus-5.6", status(503))]).await;
    assert_eq!(tried, ["claude-opus-5.6", "claude-opus-5.5"]);
}

#[test]
fn validation_prunes_unknown_models_and_disables_only_a_useless_fallback() {
    let chains_only = |models: &[&str]| FallbackOptions { mode: FallbackMode::Chains, ..chain(models) };
    let off = FallbackOptions { enabled: false, ..chain(&["primary", "missing"]) };
    for (fallback, enabled, problems, remaining) in [
        (off, false, 0, vec!["primary", "missing"]),
        (chain(&["primary", "secondary"]), true, 0, vec!["primary", "secondary"]),
        (chain(&["primary", "missing", "secondary"]), true, 1, vec!["primary", "secondary"]),
        (chains_only(&["primary", "missing"]), false, 1, vec!["primary"]),
        (chain(&["primary", "missing"]), true, 1, vec!["primary"]),
    ] {
        let options = options(fallback, &[]);
        let models = ["primary", "secondary"];
        let connected = [ProviderModels { provider: stub(&models), models: strings(&models) }];

        let found = ModelFallback::new(options.clone(), vec![]).validate_models(&connected);

        assert_eq!(found.len(), problems);
        assert!(found.iter().all(|p| p.contains("missing")));
        assert_eq!(options.read().fallback.enabled, enabled);
        assert_eq!(options.read().fallback.chains[0].models, remaining);
    }

    let auto = options(on(), &[]);
    assert!(ModelFallback::new(auto.clone(), vec![]).validate_models(&[]).is_empty());
    assert!(auto.read().fallback.enabled);
}
