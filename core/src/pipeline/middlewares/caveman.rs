use std::sync::Arc;

use async_stream::try_stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::{Value, json};

use super::{has_role, length, role_names};
use crate::auth::ProviderRef;
use crate::error::ProxyError;
use crate::models::resolver::ProviderModels;
use crate::options::SharedOptions;
use crate::pipeline::{ChatChunk, ChatContext, ChatMiddleware, Next, chunks};

/// Has a second, cheap model rewrite prompts in terse "caveman" language to save tokens, and
/// optionally expand such answers again. Any failure leaves the text as it was.
pub struct Caveman {
    options: SharedOptions,
    transformer: Arc<dyn CavemanTransformer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CavemanDirection {
    Compress,
    Decompress,
}

#[async_trait]
pub trait CavemanTransformer: Send + Sync {
    /// `None` when the text could not be transformed.
    async fn transform(&self, text: &str, direction: CavemanDirection) -> Option<String>;
}

impl Caveman {
    pub fn new(options: SharedOptions, transformer: Arc<dyn CavemanTransformer>) -> Self {
        Self { options, transformer }
    }

    async fn compress(&self, context: &mut ChatContext) {
        let options = self.options.read().caveman.clone();
        let (mut saved, mut count) = (0, 0);
        for (role, text) in context.texts_mut() {
            let before = length(text);
            if !has_role(&options.roles, role.as_deref()) || before < options.min_characters {
                continue;
            }
            let compressed = self.transformer.transform(text, CavemanDirection::Compress).await;
            if let Some(compressed) = compressed.filter(|c| length(c) < before) {
                saved += before - length(&compressed);
                count += 1;
                *text = compressed;
            }
        }
        if count > 0 {
            log::info!("Caveman: compressed {count} message block(s), saved {saved} chars before upstream.");
        }
    }

    /// Expanding needs the whole text, so the response is collected first.
    fn decompress(&self, context: &mut ChatContext, min_characters: usize) {
        let transformer = self.transformer.clone();
        let mut source = std::mem::replace(&mut context.chunks, chunks(vec![]));
        context.chunks = Box::pin(try_stream! {
            let mut received = Vec::new();
            while let Some(chunk) = source.next().await {
                received.push(chunk?);
            }
            let text: String = received.iter().filter_map(|c| c.content.as_deref()).collect();
            let has_tool_calls = received.iter().any(|c| !c.tool_calls.is_empty());

            let expanded = if has_tool_calls || length(&text) < min_characters {
                None
            } else {
                transformer.transform(&text, CavemanDirection::Decompress).await
            };
            if let Some(expanded) = expanded {
                log::info!("Caveman: expanded assistant response from {} to {} chars.", length(&text), length(&expanded));
                yield ChatChunk { content: Some(expanded), ..Default::default() };
                // What is left carries the finish reason and the token counts.
                received.iter_mut().for_each(|chunk| chunk.content = None);
                received.retain(|chunk| *chunk != ChatChunk::default());
            }
            for chunk in received {
                yield chunk;
            }
        });
    }
}

#[async_trait]
impl ChatMiddleware for Caveman {
    fn name(&self) -> &'static str {
        "Caveman"
    }

    fn description(&self) -> String {
        let options = &self.options.read().caveman;
        format!(
            "Uses {}/{} to rewrite {} messages longer than {} characters into terse caveman text before they go \
             upstream. Point it at a cheap local model via Caveman.* in appsettings.json.",
            options.provider,
            options.model,
            role_names(&options.roles),
            options.min_characters
        )
    }

    fn is_enabled(&self) -> bool {
        self.options.read().caveman.enabled
    }

    fn validate_models(&self, connected: &[ProviderModels]) -> Vec<String> {
        let options = &mut self.options.write().caveman;
        if !options.enabled {
            return vec![];
        }
        let (provider, model) = (&options.provider, &options.model);
        let problem = match connected.iter().find(|p| p.provider.name().eq_ignore_ascii_case(provider)) {
            None => {
                format!("Caveman.Provider '{provider}' is not a connected provider (run 'AiProxy connect {provider}')")
            }
            Some(_) if model.trim().is_empty() => "Caveman.Model is not set".into(),
            Some(found) if !found.models.contains(model) => {
                format!("Caveman.Model '{model}' is not exposed by provider '{provider}'")
            }
            Some(_) => return vec![],
        };
        options.enabled = false;
        vec![problem]
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError> {
        let options = self.options.read().caveman.clone();
        if options.enabled && options.compress_requests {
            self.compress(context).await;
        }
        next.run(context).await?;
        if options.enabled && options.decompress_responses {
            self.decompress(context, options.min_characters);
        }
        Ok(())
    }
}

/// Asks the configured model to do the transformation.
pub struct LlmTransformer {
    options: SharedOptions,
    providers: Vec<ProviderRef>,
    http: reqwest::Client,
}

impl LlmTransformer {
    pub fn new(options: SharedOptions, providers: Vec<ProviderRef>, http: reqwest::Client) -> Self {
        Self { options, providers, http }
    }

    async fn ask(&self, text: &str, direction: CavemanDirection) -> Result<String, ProxyError> {
        let (name, model) = {
            let options = &self.options.read().caveman;
            (options.provider.clone(), options.model.clone())
        };
        let missing = || ProxyError::Internal(format!("provider '{name}' is not connected"));
        let provider = self.providers.iter().find(|p| p.name().eq_ignore_ascii_case(&name)).ok_or_else(missing)?;
        let base = provider.upstream_base_url().ok_or_else(missing)?;

        let prompt = match direction {
            CavemanDirection::Compress => COMPRESS_PROMPT,
            CavemanDirection::Decompress => DECOMPRESS_PROMPT,
        };
        let body = json!({
            "model": model,
            "stream": false,
            "temperature": 0,
            "messages": [{ "role": "system", "content": prompt }, { "role": "user", "content": text }]
        });
        let request = self.http.post(format!("{}/chat/completions", base.trim_end_matches('/')));
        let request = request.header("Accept", "application/json").json(&body);
        let response = provider.prepare_request(request).await?.send().await?;
        let status = response.status();
        if !status.is_success() {
            return Err(ProxyError::Upstream { status: status.as_u16(), body: response.text().await? });
        }
        let answer: Value = response.json().await?;
        let content = answer["choices"][0]["message"]["content"].as_str().unwrap_or_default().trim();
        if content.is_empty() {
            return Err(ProxyError::Internal("the model returned nothing".into()));
        }
        Ok(content.into())
    }
}

#[async_trait]
impl CavemanTransformer for LlmTransformer {
    async fn transform(&self, text: &str, direction: CavemanDirection) -> Option<String> {
        if text.trim().is_empty() {
            return None;
        }
        match self.ask(text, direction).await {
            Ok(transformed) => Some(transformed),
            Err(error) => {
                log::warn!("Caveman: using the original text because the transform failed: {error}");
                None
            }
        }
    }
}

const COMPRESS_PROMPT: &str = r#"You are a lossless semantic compressor ("caveman compression"). Rewrite the user's text so an
LLM can still reconstruct every fact, while using far fewer tokens. Remove only what is
predictable; keep everything unpredictable.

Rules:
- One atomic thought per sentence. Aim for 2-5 words per sentence.
- Drop articles (a, an, the), auxiliaries (is, are, was, be, have), and pure intensifiers
  (very, quite, really, extremely).
- Remove connectives (because, since, however, therefore, so that). Express cause/effect as
  adjacent sentences instead.
- Use active voice, present tense.
- NEVER drop or alter numbers, names, dates, units, code, technical terms, constraints, or
  negations (not, no, never, without). Keep uncertainty qualifiers (might, seems, approximately).
- Never invent facts that are not in the original.
- Keep every reasoning step explicit; the reader must reconstruct the full logic chain.

Output ONLY the compressed text. No preamble, no explanation, no code fences."#;

const DECOMPRESS_PROMPT: &str = r#"You expand caveman-compressed text back into fluent, natural English. The input uses
clipped, telegraphic sentences with grammar stripped out.

Rules:
- Restore articles, auxiliaries, and connectives so the prose reads naturally.
- Use active voice and present tense unless the content clearly implies otherwise.
- Preserve every fact, number, name, date, unit, technical term, constraint, and negation
  exactly as given. Do not add new facts.

Output ONLY the expanded text. No preamble, no explanation, no code fences."#;
