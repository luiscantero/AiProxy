use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use aiproxy_core::models::resolver::ProviderModels;
use aiproxy_core::options::{AiProxyOptions, CavemanOptions, SharedOptions};
use aiproxy_core::pipeline::middlewares::{Caveman, CavemanDirection, CavemanTransformer};
use aiproxy_core::pipeline::{ChatChunk, ChatMiddleware, chunks};
use async_trait::async_trait;
use futures_util::TryStreamExt;
use serde_json::json;

use crate::support::{context, invoke, named, request, strings, stub, transform_text};

#[derive(Default)]
struct FakeTransformer {
    compressed: Option<String>,
    expanded: Option<String>,
    compress_calls: AtomicUsize,
    decompress_calls: AtomicUsize,
}

#[async_trait]
impl CavemanTransformer for FakeTransformer {
    async fn transform(&self, _: &str, direction: CavemanDirection) -> Option<String> {
        let (calls, result) = match direction {
            CavemanDirection::Compress => (&self.compress_calls, &self.compressed),
            CavemanDirection::Decompress => (&self.decompress_calls, &self.expanded),
        };
        calls.fetch_add(1, Ordering::Relaxed);
        result.clone()
    }
}

fn enabled() -> CavemanOptions {
    CavemanOptions {
        enabled: true,
        provider: "ollama".into(),
        model: "test-model".into(),
        compress_requests: true,
        decompress_responses: false,
        roles: strings(&["user"]),
        min_characters: 10,
    }
}

fn create(transformer: FakeTransformer, options: CavemanOptions) -> (Caveman, Arc<FakeTransformer>, SharedOptions) {
    let options = SharedOptions::new(AiProxyOptions { caveman: options, ..Default::default() });
    let transformer = Arc::new(transformer);
    (Caveman::new(options.clone(), transformer.clone()), transformer, options)
}

fn long_text() -> String {
    ["the quick brown fox jumps over the lazy dog."; 20].join(" ")
}

async fn compress(result: Option<&str>, options: CavemanOptions, role: &str, text: &str) -> (String, usize) {
    let fake = FakeTransformer { compressed: result.map(str::to_string), ..Default::default() };
    let (middleware, transformer, _) = create(fake, options);
    let content = transform_text(&middleware, role, text).await;
    (content, transformer.compress_calls.load(Ordering::Relaxed))
}

#[tokio::test]
async fn compresses_a_message_when_the_result_is_shorter() {
    let (content, calls) = compress(Some("fox jumps. dog lazy."), enabled(), "user", &long_text()).await;
    assert_eq!((content.as_str(), calls), ("fox jumps. dog lazy.", 1));
}

#[tokio::test]
async fn does_not_call_the_model_when_there_is_nothing_to_do() {
    let text = long_text();
    let off = CavemanOptions { enabled: false, ..enabled() };
    assert_eq!(compress(Some("x"), off, "user", &text).await, (text.clone(), 0));
    assert_eq!(compress(Some("x"), enabled(), "system", &text).await, (text.clone(), 0));
    let long_only = CavemanOptions { min_characters: 1000, ..enabled() };
    assert_eq!(compress(Some("x"), long_only, "user", "short message").await, ("short message".into(), 0));
}

#[tokio::test]
async fn keeps_the_original_when_the_result_is_longer_or_missing() {
    let text = long_text();
    let longer = text.repeat(2);
    assert_eq!(compress(Some(&longer), enabled(), "user", &text).await.0, text);
    assert_eq!(compress(None, enabled(), "user", &text).await.0, text);
}

async fn respond(middleware: &Caveman, upstream: Vec<ChatChunk>) -> Vec<ChatChunk> {
    let mut context = context("gpt-4o", stub(&["gpt-4o"]), request("user", "hi"));
    invoke(middleware, &mut context, |c| {
        c.chunks = chunks(upstream.clone());
        Ok(())
    })
    .await
    .unwrap();
    context.chunks.try_collect().await.unwrap()
}

fn expanding() -> CavemanOptions {
    CavemanOptions { compress_requests: false, decompress_responses: true, ..enabled() }
}

#[tokio::test]
async fn expands_the_response_and_keeps_its_metadata() {
    let fake = FakeTransformer { expanded: Some("The fox jumps in full prose.".into()), ..Default::default() };
    let (middleware, transformer, _) = create(fake, expanding());

    let received = respond(
        &middleware,
        vec![
            ChatChunk { content: Some("fox jump. dog lazy.".into()), ..Default::default() },
            ChatChunk { finish_reason: Some("stop".into()), completion_tokens: Some(12), ..Default::default() },
        ],
    )
    .await;

    assert_eq!(received[0].content.as_deref(), Some("The fox jumps in full prose."));
    assert_eq!(received[1].finish_reason.as_deref(), Some("stop"));
    assert_eq!(received[1].completion_tokens, Some(12));
    assert_eq!(transformer.decompress_calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn never_expands_tool_call_responses() {
    let fake = FakeTransformer { expanded: Some("unused".into()), ..Default::default() };
    let (middleware, transformer, _) = create(fake, expanding());
    let chunk = ChatChunk {
        content: Some("call tool now. call tool now.".into()),
        tool_calls: vec![json!({ "id": "1" })],
        ..Default::default()
    };

    assert_eq!(respond(&middleware, vec![chunk.clone()]).await, [chunk]);
    assert_eq!(transformer.decompress_calls.load(Ordering::Relaxed), 0);
}

#[test]
fn validation_switches_caveman_off_when_its_model_is_missing() {
    for (start_enabled, provider, model, stays_enabled, problem) in [
        (false, "none", "none", false, None),
        (true, "ollama", "test-model", true, None),
        (true, "other", "test-model", false, Some("ollama")),
        (true, "ollama", "some-other-model", false, Some("test-model")),
    ] {
        let (middleware, _, options) =
            create(FakeTransformer::default(), CavemanOptions { enabled: start_enabled, ..enabled() });
        let connected = [ProviderModels { provider: named(provider, &[]), models: strings(&[model]) }];

        let problems = middleware.validate_models(&connected);

        assert_eq!(options.read().caveman.enabled, stays_enabled);
        assert_eq!(problems.len(), usize::from(problem.is_some()));
        assert!(problem.is_none_or(|expected| problems[0].contains(expected)));
    }
}
