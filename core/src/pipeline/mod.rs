//! A chat request on its way through the middlewares to the upstream and back.
//!
//! The pipeline speaks one format, OpenAI's chat completions. The HTTP surfaces translate to and
//! from it, and [`upstream`] translates for models that need the Responses API.

pub mod middlewares;
pub mod responses_api;
pub mod upstream;

use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use futures_util::{Stream, stream};
use serde_json::Value;

use crate::auth::ProviderRef;
use crate::error::ProxyError;
use crate::models::resolver::ProviderModels;

pub type JsonObject = serde_json::Map<String, Value>;
pub type ChunkStream = Pin<Box<dyn Stream<Item = Result<ChatChunk, ProxyError>> + Send>>;

/// The API a client used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    OpenAi,
    Ollama,
}

/// A piece of the response: one event of a stream, or a whole response that was not streamed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatChunk {
    pub content: Option<String>,
    /// Tool calls or fragments of them, as the upstream sent them.
    pub tool_calls: Vec<Value>,
    pub finish_reason: Option<String>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

pub struct ChatContext {
    pub surface: Surface,
    /// The model the request goes to. Middlewares may change it together with `provider` and
    /// `request["model"]`; [`ChatContext::redirect`] does all three.
    pub model: String,
    pub streaming: bool,
    pub request: JsonObject,
    pub provider: ProviderRef,
    /// Set by the upstream call. Middlewares may wrap it to change the response.
    pub chunks: ChunkStream,
}

impl ChatContext {
    pub fn new(surface: Surface, model: String, streaming: bool, request: JsonObject, provider: ProviderRef) -> Self {
        Self { surface, model, streaming, request, provider, chunks: chunks(vec![]) }
    }

    pub fn redirect(&mut self, provider: ProviderRef, model: &str) {
        self.provider = provider;
        self.model = model.into();
        self.request.insert("model".into(), model.into());
    }

    /// Every text in the messages with the role of its message, whether the content is plain text
    /// or a list of parts.
    pub fn texts_mut(&mut self) -> Vec<(Option<String>, &mut String)> {
        let mut texts = Vec::new();
        for message in self.messages_mut() {
            let role = message.get("role").and_then(Value::as_str).map(str::to_string);
            match message.get_mut("content") {
                Some(Value::String(text)) => texts.push((role, text)),
                Some(Value::Array(parts)) => {
                    for part in parts {
                        if let Some(Value::String(text)) = part.get_mut("text") {
                            texts.push((role.clone(), text));
                        }
                    }
                }
                _ => {}
            }
        }
        texts
    }

    pub fn messages_mut(&mut self) -> impl Iterator<Item = &mut JsonObject> {
        let messages = self.request.get_mut("messages").and_then(Value::as_array_mut);
        messages.into_iter().flatten().filter_map(Value::as_object_mut)
    }
}

/// A response made of the given chunks.
pub fn chunks(chunks: Vec<ChatChunk>) -> ChunkStream {
    Box::pin(stream::iter(chunks.into_iter().map(Ok)))
}

/// A step of the pipeline. It may change the request before calling `next`, and wrap
/// `context.chunks` afterwards to change the response.
#[async_trait]
pub trait ChatMiddleware: Send + Sync {
    fn name(&self) -> &'static str;

    /// What it does, for the startup banner.
    fn description(&self) -> String;

    fn is_enabled(&self) -> bool {
        true
    }

    /// Checks configured model ids against the connected models. Returns the problems found and
    /// carries on with what is left, switching itself off if necessary.
    fn validate_models(&self, _connected: &[ProviderModels]) -> Vec<String> {
        vec![]
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError>;
}

/// The end of the pipeline, which sends the request.
#[async_trait]
pub trait Terminal: Send + Sync {
    async fn send(&self, context: &mut ChatContext) -> Result<(), ProxyError>;
}

/// The rest of the pipeline. A middleware may run it more than once, for example to retry.
#[derive(Clone, Copy)]
pub struct Next<'a> {
    middlewares: &'a [Arc<dyn ChatMiddleware>],
    terminal: &'a dyn Terminal,
}

impl<'a> Next<'a> {
    pub fn new(middlewares: &'a [Arc<dyn ChatMiddleware>], terminal: &'a dyn Terminal) -> Self {
        Self { middlewares, terminal }
    }

    pub async fn run(self, context: &mut ChatContext) -> Result<(), ProxyError> {
        match self.middlewares.split_first() {
            Some((first, rest)) => first.invoke(context, Next { middlewares: rest, ..self }).await,
            None => self.terminal.send(context).await,
        }
    }
}

pub struct ChatPipeline {
    /// Outermost first.
    pub middlewares: Vec<Arc<dyn ChatMiddleware>>,
    pub terminal: Box<dyn Terminal>,
}

impl ChatPipeline {
    pub async fn run(&self, context: &mut ChatContext) -> Result<(), ProxyError> {
        Next::new(&self.middlewares, &*self.terminal).run(context).await
    }
}
