//! The Ollama-shaped surface under `/api`, as far as VS Code's built-in Ollama provider needs it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_stream::try_stream;
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use chrono::{SecondsFormat, Utc};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{App, BodyStream};
use crate::error::ProxyError;
use crate::models::reasoning_effort;
use crate::models::resolver::{list_all, list_published, resolve_requested};
use crate::pipeline::{ChatContext, ChunkStream, JsonObject, Surface};

#[derive(Debug, Deserialize)]
pub struct ChatRequest {
    pub model: Option<String>,
    pub messages: Option<Vec<Message>>,
    pub stream: Option<bool>,
    pub options: Option<ChatOptions>,
    pub tools: Option<Vec<Value>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Message {
    pub role: Option<String>,
    pub content: Option<String>,
    pub name: Option<String>,
    pub tool_calls: Option<Vec<Value>>,
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
    /// Base64 without a media type.
    pub images: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct ChatOptions {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub num_predict: Option<i64>,
    pub stop: Option<Vec<String>>,
}

/// VS Code requires a minimum version, so this has to look like a recent Ollama.
pub async fn version() -> Json<Value> {
    Json(json!({ "version": "0.6.4" }))
}

pub async fn tags(State(app): State<Arc<App>>) -> Json<Value> {
    let modified_at = now();
    let efforts = app.options.read().reasoning_effort.clone();
    let mut models = Vec::new();
    for provider in list_all(&app.providers()).iter().map(|p| &p.provider) {
        let infos = provider.model_infos();
        for published in list_published(&**provider) {
            let info = infos.get(&published.model);
            let family = family(info.and_then(|i| i.family.as_deref()), provider.name());
            for id in reasoning_effort::expand(&published.id, info, &efforts) {
                models.push(json!({
                    "name": id,
                    "model": id,
                    "modified_at": modified_at,
                    "size": 0,
                    "digest": "",
                    "details": details(&family)
                }));
            }
        }
    }
    Json(json!({ "models": models }))
}

fn family(reported: Option<&str>, provider: &str) -> String {
    reported.filter(|f| !f.is_empty()).map_or_else(|| provider.into(), |f| f.replace('.', "_"))
}

fn details(family: &str) -> Value {
    json!({
        "parent_model": "",
        "format": "gguf",
        "family": family,
        "families": [family],
        "parameter_size": "",
        "quantization_level": ""
    })
}

pub async fn show(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let body: Value = match serde_json::from_slice(&body) {
        Ok(body) => body,
        Err(e) => return error(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {e}")),
    };
    let requested = body["model"].as_str().or_else(|| body["name"].as_str()).unwrap_or_default();
    let efforts = app.options.read().reasoning_effort.clone();
    let Some(resolved) = resolve_requested(&app.providers(), requested, &efforts) else {
        return error(StatusCode::NOT_FOUND, "model not found");
    };

    let provider = resolved.provider.name();
    let info = resolved.provider.model_infos().remove(&resolved.model).unwrap_or_default();
    let context = info.max_context_window_tokens.unwrap_or(0);
    let mut model_info = JsonObject::new();
    model_info.insert("general.architecture".into(), provider.into());
    model_info.insert("general.basename".into(), resolved.model.clone().into());
    model_info.insert("general.name".into(), info.name.unwrap_or_else(|| resolved.model.clone()).into());
    if context > 0 {
        model_info.insert(format!("{provider}.context_length"), context.into());
        model_info.insert("general.context_length".into(), context.into());
    }
    // Without this, clients assume 4096 and cut long answers short.
    if let Some(output) = info.max_output_tokens.filter(|tokens| *tokens > 0) {
        model_info.insert("max_output_tokens".into(), output.into());
        model_info.insert(format!("{provider}.max_output_tokens"), output.into());
    }

    // Claiming an ability the model lacks turns a clear message in the editor into an error in
    // the middle of a request.
    let mut capabilities = vec!["completion"];
    if info.supports_tool_calls != Some(false) {
        capabilities.push("tools");
    }
    if info.supports_vision == Some(true) {
        capabilities.push("vision");
    }
    Json(json!({
        "license": "",
        "modelfile": format!("# Proxied via AiProxy\nFROM {requested}\n"),
        "parameters": if context > 0 { format!("num_ctx {context}\n") } else { String::new() },
        "template": "",
        "details": details(&family(info.family.as_deref(), provider)),
        "model_info": model_info,
        "capabilities": capabilities
    }))
    .into_response()
}

pub async fn chat(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let request: ChatRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(e) => return error(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {e}")),
    };
    let Some(requested) = request.model.clone().filter(|m| !m.is_empty()) else {
        return error(StatusCode::BAD_REQUEST, "Missing 'model'.");
    };
    let efforts = app.options.read().reasoning_effort.clone();
    let Some(resolved) = resolve_requested(&app.providers(), &requested, &efforts) else {
        return error(StatusCode::NOT_FOUND, &format!("model '{requested}' not found"));
    };

    let streaming = request.stream.unwrap_or(true);
    let upstream = convert_request(request, &resolved.model, streaming, resolved.reasoning_effort);
    let mut context = ChatContext::new(Surface::Ollama, resolved.model, streaming, upstream, resolved.provider);
    if let Err(failure) = app.pipeline.run(&mut context).await {
        return describe_failure(failure);
    }
    if streaming {
        ([(header::CONTENT_TYPE, "application/x-ndjson")], stream(requested, context.chunks)).into_response()
    } else {
        collect(requested, context.chunks).await.unwrap_or_else(describe_failure)
    }
}

fn describe_failure(failure: ProxyError) -> Response {
    match failure {
        ProxyError::Upstream { status, body } => {
            log::warn!("Upstream returned {status}: {body}");
            error(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), &body)
        }
        ProxyError::Transport(message) => {
            log::warn!("Upstream request failed: {message}");
            error(StatusCode::BAD_GATEWAY, &format!("Upstream error: {message}"))
        }
        ProxyError::Rejected(message) | ProxyError::Internal(message) => {
            log::error!("{message}");
            error(StatusCode::INTERNAL_SERVER_ERROR, &message)
        }
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

fn convert_request(request: ChatRequest, model: &str, streaming: bool, effort: Option<String>) -> JsonObject {
    let messages: Vec<Value> =
        request.messages.iter().flatten().map(|message| Value::Object(convert_message(message))).collect();
    let mut result = JsonObject::new();
    let mut set = |name: &str, value: Value| {
        if !value.is_null() {
            result.insert(name.into(), value);
        }
    };
    set("model", model.into());
    set("messages", messages.into());
    set("stream", streaming.into());
    set("reasoning_effort", effort.into());
    if let Some(options) = request.options {
        set("temperature", options.temperature.into());
        set("top_p", options.top_p.into());
        set("max_tokens", options.num_predict.into());
        set("stop", options.stop.filter(|stop| !stop.is_empty()).into());
    }
    set("tools", request.tools.filter(|tools| !tools.is_empty()).into());
    result
}

pub fn convert_message(message: &Message) -> JsonObject {
    let mut result = JsonObject::new();
    result.insert("role".into(), message.role.clone().into());

    let text = message.content.clone().unwrap_or_default();
    let content = match message.images.as_deref().filter(|images| !images.is_empty()) {
        None => Value::from(text),
        Some(images) => {
            let text = (!text.is_empty()).then(|| json!({ "type": "text", "text": text }));
            let images = images.iter().filter(|image| !image.trim().is_empty());
            let images = images.map(|image| json!({ "type": "image_url", "image_url": { "url": data_url(image) } }));
            text.into_iter().chain(images).collect()
        }
    };
    result.insert("content".into(), content);

    if let Some(calls) = message.tool_calls.as_deref().filter(|calls| !calls.is_empty()) {
        result.insert("tool_calls".into(), calls.iter().map(convert_tool_call).collect());
    }
    // A tool result is only accepted when it names the call it answers.
    let non_empty = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
    if let Some(id) = non_empty(&message.tool_call_id) {
        result.insert("tool_call_id".into(), id.into());
    }
    if let Some(name) = non_empty(&message.name).or_else(|| non_empty(&message.tool_name)) {
        result.insert("name".into(), name.into());
    }
    result
}

/// OpenAI requires an id and a type, and the arguments as a string where Ollama has an object.
fn convert_tool_call(call: &Value) -> Value {
    let id = call["id"].as_str().filter(|id| !id.is_empty());
    let function = &call["function"];
    let arguments = match &function["arguments"] {
        Value::String(arguments) => arguments.clone(),
        Value::Null => "{}".into(),
        arguments => arguments.to_string(),
    };
    json!({
        "id": id.map_or_else(|| format!("call_{}", unique_id()), str::to_string),
        "type": "function",
        "function": { "name": function["name"].as_str().unwrap_or_default(), "arguments": arguments }
    })
}

/// Unique for as long as anyone could compare two of them.
pub(super) fn unique_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:016x}{count:08x}", Utc::now().timestamp_nanos_opt().unwrap_or_default())
}

/// Ollama clients send no media type, so the first bytes have to tell.
fn data_url(image: &str) -> String {
    let image = image.trim();
    if image.get(..5).is_some_and(|start| start.eq_ignore_ascii_case("data:")) {
        return image.into();
    }
    let start = image.get(..16).unwrap_or(image);
    let start = &start[..start.len() - start.len() % 4];
    let bytes = base64::engine::general_purpose::STANDARD.decode(start).unwrap_or_default();
    let media_type = match bytes.as_slice() {
        [0xFF, 0xD8, 0xFF, ..] => "image/jpeg",
        [b'G', b'I', b'F', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => "image/png",
    };
    format!("data:{media_type};base64,{image}")
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false)
}

/// What the final line of a response reports.
struct Totals {
    finish_reason: String,
    prompt_tokens: u64,
    completion_tokens: u64,
    tool_calls: ToolCallAccumulator,
}

impl Default for Totals {
    fn default() -> Self {
        Self { finish_reason: "stop".into(), prompt_tokens: 0, completion_tokens: 0, tool_calls: Default::default() }
    }
}

impl Totals {
    /// Notes everything about a chunk except its text, which is returned.
    fn add(&mut self, chunk: crate::pipeline::ChatChunk) -> String {
        self.prompt_tokens = chunk.prompt_tokens.unwrap_or(self.prompt_tokens);
        self.completion_tokens = chunk.completion_tokens.unwrap_or(self.completion_tokens);
        if let Some(reason) = chunk.finish_reason {
            self.finish_reason = reason;
        }
        chunk.tool_calls.iter().for_each(|fragment| self.tool_calls.add(fragment));
        chunk.content.unwrap_or_default()
    }

    fn done(&self, model: &str, message: Value) -> Value {
        json!({
            "model": model,
            "created_at": now(),
            "message": message,
            "done_reason": self.finish_reason,
            "done": true,
            "total_duration": 0,
            "load_duration": 0,
            "prompt_eval_count": self.prompt_tokens,
            "prompt_eval_duration": 0,
            "eval_count": self.completion_tokens,
            "eval_duration": 0
        })
    }
}

fn assistant(content: &str, tool_calls: Vec<Value>) -> Value {
    let mut message = json!({ "role": "assistant", "content": content });
    if !tool_calls.is_empty() {
        message["tool_calls"] = tool_calls.into();
    }
    message
}

fn stream(model: String, mut chunks: ChunkStream) -> Body {
    let line = |value: Value| Bytes::from(format!("{value}\n"));
    let partial =
        |model: &str, message: Value| json!({ "model": model, "created_at": now(), "message": message, "done": false });
    let body: BodyStream = Box::pin(try_stream! {
        let mut totals = Totals::default();
        while let Some(chunk) = chunks.next().await {
            let text = totals.add(chunk.inspect_err(|e| log::warn!("The response broke off: {e}"))?);
            if !text.is_empty() {
                yield line(partial(&model, assistant(&text, vec![])));
            }
        }
        // Ollama clients run every call they see, so calls are held back until they are complete.
        let calls = totals.tool_calls.build();
        if !calls.is_empty() {
            yield line(partial(&model, assistant("", calls)));
        }
        yield line(totals.done(&model, assistant("", vec![])));
    });
    Body::from_stream(body)
}

async fn collect(model: String, mut chunks: ChunkStream) -> Result<Response, ProxyError> {
    let mut totals = Totals::default();
    let mut content = String::new();
    while let Some(chunk) = chunks.next().await {
        content.push_str(&totals.add(chunk?));
    }
    let message = assistant(&content, totals.tool_calls.build());
    Ok(Json(totals.done(&model, message)).into_response())
}

/// Puts tool calls back together that OpenAI-style streams spread over many fragments.
#[derive(Default)]
pub struct ToolCallAccumulator {
    calls: BTreeMap<u64, PartialCall>,
    /// The index for fragments without one.
    next: u64,
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
}

impl ToolCallAccumulator {
    pub fn add(&mut self, fragment: &Value) {
        let index = fragment["index"].as_u64().unwrap_or_else(|| {
            self.next += 1;
            self.next - 1
        });
        let call = self.calls.entry(index).or_default();
        if let Some(id) = fragment["id"].as_str() {
            call.id = id.into();
        }
        let function = &fragment["function"];
        if let Some(name) = function["name"].as_str() {
            call.name = name.into();
        }
        call.arguments.push_str(function["arguments"].as_str().unwrap_or_default());
    }

    pub fn build(&self) -> Vec<Value> {
        let named = self.calls.iter().filter(|(_, call)| !call.name.is_empty());
        named
            .map(|(index, call)| {
                // VS Code hands the arguments to the tool as they are, so they must be an object
                // rather than the string OpenAI uses.
                let arguments = serde_json::from_str(&call.arguments).ok().filter(|a: &Value| !a.is_null());
                json!({
                    "id": if call.id.is_empty() { format!("call_{index}") } else { call.id.clone() },
                    "type": "function",
                    "function": { "name": call.name, "arguments": arguments.unwrap_or_else(|| json!({})) }
                })
            })
            .collect()
    }
}
