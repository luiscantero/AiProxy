use std::time::Instant;

use async_stream::try_stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::Value;

use super::length;
use crate::error::ProxyError;
use crate::pipeline::{ChatContext, ChatMiddleware, Next, chunks};

/// Logs every request, and its response once it is complete. Also an example of a middleware
/// that watches a response while it streams.
pub struct Logging;

#[async_trait]
impl ChatMiddleware for Logging {
    fn name(&self) -> &'static str {
        "Logging"
    }

    fn description(&self) -> String {
        "Logs one line per chat request and, once the response has streamed, its size, duration and share of the model \
         context window. Always on; watch this console."
            .into()
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError> {
        let started = Instant::now();
        let messages = context.request.get("messages").and_then(Value::as_array).map_or(0, Vec::len);
        log::info!(
            "Chat request: surface={:?} model={} stream={} messages={messages}",
            context.surface,
            context.model,
            context.streaming
        );

        next.run(context).await?;

        // Read afterwards, because the request may have moved to another model.
        let model = context.model.clone();
        let window = context.provider.model_infos().remove(&model).and_then(|i| i.max_context_window_tokens);
        let mut source = std::mem::replace(&mut context.chunks, chunks(vec![]));
        context.chunks = Box::pin(try_stream! {
            let mut characters = 0;
            let (mut finish, mut prompt, mut completion) = (None, None, None);
            while let Some(chunk) = source.next().await {
                let chunk = chunk?;
                characters += chunk.content.as_deref().map_or(0, length);
                finish = finish.or_else(|| chunk.finish_reason.clone());
                prompt = chunk.prompt_tokens.or(prompt);
                completion = chunk.completion_tokens.or(completion);
                yield chunk;
            }
            // The tokens the provider counted, so after all compression. An editor's own gauge
            // shows what it sent before that.
            let usage = match (prompt, window) {
                (Some(used), Some(max)) if max > 0 => {
                    format!("{used}/{max} ({:.1}%)", used as f64 * 100.0 / max as f64)
                }
                (Some(used), _) => used.to_string(),
                _ => "?".into(),
            };
            log::info!(
                "Chat response: model={model} chars={characters} contextUsage={usage} completionTokens={} finish={} \
                 elapsedMs={}",
                completion.map_or("?".into(), |tokens| tokens.to_string()),
                finish.as_deref().unwrap_or("?"),
                started.elapsed().as_millis()
            );
        });
        Ok(())
    }
}
