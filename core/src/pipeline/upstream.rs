//! Sends the request upstream and reads the response into chunks.

use async_stream::try_stream;
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::Value;

use super::{ChatChunk, ChatContext, ChunkStream, Terminal, chunks, responses_api};
use crate::error::ProxyError;
use crate::options::SharedOptions;

pub struct UpstreamInvoker {
    options: SharedOptions,
    http: reqwest::Client,
}

impl UpstreamInvoker {
    pub fn new(options: SharedOptions, http: reqwest::Client) -> Self {
        Self { options, http }
    }
}

#[async_trait]
impl Terminal for UpstreamInvoker {
    async fn send(&self, context: &mut ChatContext) -> Result<(), ProxyError> {
        let base = context.provider.upstream_base_url();
        let base = base.unwrap_or_else(|| self.options.read().copilot.upstream_base_url.clone());
        let base = base.trim_end_matches('/');
        let responses_api = context.provider.model_infos().get(&context.model).is_some_and(|i| i.uses_responses_api);

        let request = if responses_api {
            self.http.post(format!("{base}/responses")).json(&responses_api::to_responses_request(&context.request))
        } else {
            self.http.post(format!("{base}/chat/completions")).json(&context.request)
        };
        let accept = if context.streaming { "text/event-stream" } else { "application/json" };
        let request = context.provider.prepare_request(request.header("Accept", accept)).await?;

        // The status is checked before anything reaches the client, so a retry stays invisible.
        let response = request.send().await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(ProxyError::Upstream { status: status.as_u16(), body });
        }

        context.chunks = if context.streaming {
            read_events(response, if responses_api { responses_api::parse_stream_event } else { parse_event })
        } else {
            let body: Value = response.json().await?;
            chunks(vec![if responses_api { responses_api::parse_response(&body) } else { parse_response(&body) }])
        };
        Ok(())
    }
}

/// Reads server-sent events. Frames that are not JSON are skipped.
fn read_events(response: reqwest::Response, parse: fn(&Value) -> Option<ChatChunk>) -> ChunkStream {
    Box::pin(try_stream! {
        let mut bytes = response.bytes_stream();
        let mut buffer = Vec::new();
        let mut ended = false;
        while !ended {
            match bytes.next().await {
                Some(received) => buffer.extend_from_slice(&received.map_err(ProxyError::from)?),
                // The last line may lack its line break.
                None => {
                    buffer.push(b'\n');
                    ended = true;
                }
            }
            let Some(end) = buffer.iter().rposition(|b| *b == b'\n') else { continue };
            let rest = buffer.split_off(end + 1);
            let lines = std::mem::replace(&mut buffer, rest);
            for line in String::from_utf8_lossy(&lines).lines() {
                let Some(payload) = line.strip_prefix("data:").map(str::trim) else { continue };
                if payload == "[DONE]" {
                    return;
                }
                if let Some(chunk) = serde_json::from_str(payload).ok().as_ref().and_then(parse) {
                    yield chunk;
                }
            }
        }
    })
}

fn parse_event(event: &Value) -> Option<ChatChunk> {
    let choice = &event["choices"][0];
    let chunk = read_choice(event, choice, &choice["delta"]);
    // Frames such as a role-only delta carry nothing anyone needs.
    (chunk != ChatChunk::default()).then_some(chunk)
}

fn parse_response(body: &Value) -> ChatChunk {
    let choice = &body["choices"][0];
    read_choice(body, choice, &choice["message"])
}

fn read_choice(root: &Value, choice: &Value, message: &Value) -> ChatChunk {
    let usage = &root["usage"];
    ChatChunk {
        content: message["content"].as_str().map(str::to_string),
        tool_calls: message["tool_calls"].as_array().cloned().unwrap_or_default(),
        finish_reason: choice["finish_reason"].as_str().map(str::to_string),
        prompt_tokens: usage["prompt_tokens"].as_u64(),
        completion_tokens: usage["completion_tokens"].as_u64(),
    }
}
