//! The OpenAI-shaped surface under `/v1`.

use std::sync::Arc;

use async_stream::try_stream;
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use futures_util::StreamExt;
use serde_json::{Value, json};

use super::{App, BodyStream};
use crate::error::ProxyError;
use crate::models::reasoning_effort;
use crate::models::resolver::{list_all, list_published, resolve_requested};
use crate::pipeline::{ChatContext, ChunkStream, JsonObject, Surface};

pub async fn models(State(app): State<Arc<App>>) -> Response {
    let connected = list_all(&app.providers());
    if connected.is_empty() {
        let message = "No models available. Run 'AiProxy connect <provider>' first.";
        return error(StatusCode::SERVICE_UNAVAILABLE, message, "service_unavailable");
    }
    let created = Utc::now().timestamp();
    let efforts = app.options.read().reasoning_effort.clone();
    let mut data = Vec::new();
    for provider in connected.iter().map(|p| &p.provider) {
        let infos = provider.model_infos();
        for published in list_published(&**provider) {
            for id in reasoning_effort::expand(&published.id, infos.get(&published.model), &efforts) {
                data.push(json!({ "id": id, "object": "model", "created": created, "owned_by": provider.name() }));
            }
        }
    }
    Json(json!({ "object": "list", "data": data })).into_response()
}

pub async fn chat(State(app): State<Arc<App>>, body: Bytes) -> Response {
    // The body already has the pipeline's format.
    let mut request: JsonObject = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(e) => return error(StatusCode::BAD_REQUEST, &format!("Invalid JSON: {e}"), "bad_request"),
    };
    let Some(requested) = request.get("model").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_string)
    else {
        return error(StatusCode::BAD_REQUEST, "Missing 'model' in request.", "bad_request");
    };
    let streaming = request.get("stream") == Some(&Value::Bool(true));

    let efforts = app.options.read().reasoning_effort.clone();
    let Some(resolved) = resolve_requested(&app.providers(), &requested, &efforts) else {
        let message = format!("Model '{requested}' is not exposed by this proxy.");
        return error(StatusCode::NOT_FOUND, &message, "model_not_found");
    };
    request.insert("model".into(), resolved.model.clone().into());
    if let Some(effort) = resolved.reasoning_effort {
        request.insert("reasoning_effort".into(), effort.into());
    }

    let mut context = ChatContext::new(Surface::OpenAi, resolved.model, streaming, request, resolved.provider);
    if let Err(failure) = app.pipeline.run(&mut context).await {
        return describe_failure(failure);
    }
    if streaming {
        ([(header::CONTENT_TYPE, "text/event-stream")], stream(requested, context.chunks)).into_response()
    } else {
        collect(requested, context.chunks).await.unwrap_or_else(describe_failure)
    }
}

fn describe_failure(failure: ProxyError) -> Response {
    match failure {
        ProxyError::Upstream { status, body } => {
            log::warn!("Upstream returned {status}: {body}");
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            error(status, &body, "upstream_error")
        }
        ProxyError::Transport(message) => {
            log::warn!("Upstream request failed: {message}");
            error(StatusCode::BAD_GATEWAY, &format!("Upstream error: {message}"), "bad_gateway")
        }
        ProxyError::Rejected(message) | ProxyError::Internal(message) => {
            log::error!("{message}");
            error(StatusCode::INTERNAL_SERVER_ERROR, &message, "internal_error")
        }
    }
}

fn error(status: StatusCode, message: &str, kind: &str) -> Response {
    let body = json!({ "error": { "message": message, "type": kind, "code": status.as_u16() } });
    (status, Json(body)).into_response()
}

fn new_id() -> String {
    format!("chatcmpl-{}", super::ollama::unique_id())
}

fn usage(prompt: Option<u64>, completion: Option<u64>) -> Value {
    let (prompt, completion) = (prompt.unwrap_or(0), completion.unwrap_or(0));
    json!({ "prompt_tokens": prompt, "completion_tokens": completion, "total_tokens": prompt + completion })
}

fn stream(model: String, mut chunks: ChunkStream) -> Body {
    let (id, created) = (new_id(), Utc::now().timestamp());
    let frame = move |choices: Value| json!({ "id": id, "object": "chat.completion.chunk", "created": created, "model": model, "choices": choices });
    let body: BodyStream = Box::pin(try_stream! {
        let (mut prompt, mut completion) = (None, None);
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.inspect_err(|e| log::warn!("The response broke off: {e}"))?;
            prompt = chunk.prompt_tokens.or(prompt);
            completion = chunk.completion_tokens.or(completion);
            if chunk.content.is_none() && chunk.tool_calls.is_empty() && chunk.finish_reason.is_none() {
                continue;
            }
            let mut delta = JsonObject::new();
            if let Some(content) = chunk.content {
                delta.insert("content".into(), content.into());
            }
            if !chunk.tool_calls.is_empty() {
                delta.insert("tool_calls".into(), chunk.tool_calls.into());
            }
            yield event(&frame(json!([{ "index": 0, "delta": delta, "finish_reason": chunk.finish_reason }])));
        }
        if prompt.is_some() || completion.is_some() {
            let mut last = frame(json!([]));
            last["usage"] = usage(prompt, completion);
            yield event(&last);
        }
        yield Bytes::from_static(b"data: [DONE]\n\n");
    });
    Body::from_stream(body)
}

fn event(frame: &Value) -> Bytes {
    format!("data: {frame}\n\n").into()
}

async fn collect(model: String, mut chunks: ChunkStream) -> Result<Response, ProxyError> {
    let mut content = String::new();
    let mut tool_calls = Vec::new();
    let mut finish_reason = "stop".to_string();
    let (mut prompt, mut completion) = (None, None);
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk?;
        content.push_str(chunk.content.as_deref().unwrap_or_default());
        tool_calls.extend(chunk.tool_calls);
        finish_reason = chunk.finish_reason.unwrap_or(finish_reason);
        prompt = chunk.prompt_tokens.or(prompt);
        completion = chunk.completion_tokens.or(completion);
    }
    let mut message = json!({ "role": "assistant", "content": content });
    if !tool_calls.is_empty() {
        message["tool_calls"] = tool_calls.into();
    }
    Ok(Json(json!({
        "id": new_id(),
        "object": "chat.completion",
        "created": Utc::now().timestamp(),
        "model": model,
        "choices": [{ "index": 0, "message": message, "finish_reason": finish_reason }],
        "usage": usage(prompt, completion)
    }))
    .into_response())
}
