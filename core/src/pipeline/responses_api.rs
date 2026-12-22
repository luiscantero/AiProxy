//! Translates between chat completions and OpenAI's Responses API.
//!
//! Some models accept only `/responses`. Rather than teach every surface and middleware a second
//! format, the translation happens at the last moment, around the upstream call.

use serde_json::{Value, json};

use super::{ChatChunk, JsonObject};

/// Converts a request. Only known fields are copied: the Responses API rejects unknown ones, and
/// the models behind it reject `temperature` and `top_p`, which clients send by default.
pub fn to_responses_request(chat: &JsonObject) -> JsonObject {
    let mut request = JsonObject::new();
    let mut set = |name: &str, value: Option<&Value>| {
        if let Some(value) = value.filter(|v| !v.is_null()) {
            request.insert(name.into(), value.clone());
        }
    };
    set("model", chat.get("model"));
    set("stream", chat.get("stream"));
    let limit = chat.get("max_completion_tokens").filter(|v| !v.is_null());
    set("max_output_tokens", limit.or_else(|| chat.get("max_tokens")));
    if let Some(effort) = chat.get("reasoning_effort").filter(|v| !v.is_null()) {
        request.insert("reasoning".into(), json!({ "effort": effort }));
    }

    let messages = chat.get("messages").and_then(Value::as_array);
    let input: Vec<Value> = messages.into_iter().flatten().filter(|m| m.is_object()).flat_map(input_items).collect();
    request.insert("input".into(), input.into());

    if let Some(tools) = chat.get("tools").and_then(Value::as_array).filter(|t| !t.is_empty()) {
        let tools: Vec<Value> = tools.iter().filter(|t| t.is_object()).map(convert_tool).collect();
        request.insert("tools".into(), tools.into());
    }
    if let Some(choice) = chat.get("tool_choice").filter(|v| !v.is_null()) {
        let choice = match &choice["function"] {
            Value::Object(function) => json!({ "type": "function", "name": function.get("name") }),
            _ => choice.clone(),
        };
        request.insert("tool_choice".into(), choice);
    }
    request
}

/// The input items a message becomes. Tool calls are items of their own, not part of a message.
fn input_items(message: &Value) -> Vec<Value> {
    let role = message["role"].as_str().unwrap_or("user");
    let content = &message["content"];
    if role == "tool" {
        return vec![json!({
            "type": "function_call_output",
            "call_id": message["tool_call_id"].as_str().unwrap_or_default(),
            "output": plain_text(content)
        })];
    }

    let mut items = Vec::new();
    let is_empty = match content {
        Value::String(text) => text.is_empty(),
        Value::Array(parts) => parts.is_empty(),
        _ => true,
    };
    if !is_empty {
        items.push(json!({ "type": "message", "role": role, "content": convert_content(content, role) }));
    }
    if role == "assistant" {
        for call in message["tool_calls"].as_array().into_iter().flatten().filter(|c| c.is_object()) {
            let function = &call["function"];
            items.push(json!({
                "type": "function_call",
                "call_id": call["id"].as_str().unwrap_or_default(),
                "name": function["name"].as_str().unwrap_or_default(),
                "arguments": function["arguments"].as_str().unwrap_or("{}")
            }));
        }
    }
    items
}

fn convert_content(content: &Value, role: &str) -> Vec<Value> {
    let text_type = if role == "assistant" { "output_text" } else { "input_text" };
    if let Some(text) = content.as_str() {
        return vec![json!({ "type": text_type, "text": text })];
    }
    let convert = |part: &Value| match part["type"].as_str()? {
        "text" => Some(json!({ "type": text_type, "text": part["text"].as_str().unwrap_or_default() })),
        "image_url" => {
            let image = &part["image_url"];
            let url = image["url"].as_str().or_else(|| image.as_str()).filter(|url| !url.is_empty())?;
            Some(json!({ "type": "input_image", "image_url": url }))
        }
        // Already converted, for example by a middleware.
        "input_text" | "output_text" | "input_image" => Some(part.clone()),
        _ => None,
    };
    content.as_array().into_iter().flatten().filter_map(convert).collect()
}

fn plain_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect(),
        _ => String::new(),
    }
}

fn convert_tool(tool: &Value) -> Value {
    let Some(function) = tool["function"].as_object() else { return tool.clone() };
    let parameters = function.get("parameters").filter(|p| !p.is_null()).cloned();
    let mut converted = json!({
        "type": "function",
        "name": function.get("name"),
        "parameters": parameters.unwrap_or_else(|| json!({ "type": "object", "properties": {} }))
    });
    for name in ["description", "strict"] {
        if let Some(value) = function.get(name).filter(|v| !v.is_null()) {
            converted[name] = value.clone();
        }
    }
    converted
}

/// Reads one event of a stream. `None` for events without anything a client needs.
pub fn parse_stream_event(event: &Value) -> Option<ChatChunk> {
    match event["type"].as_str()? {
        "response.output_text.delta" => {
            Some(ChatChunk { content: Some(event["delta"].as_str()?.into()), ..Default::default() })
        }
        // A tool call is passed on when it is complete. Its argument deltas are ignored, because
        // clients would otherwise receive the arguments twice.
        "response.output_item.done" if is_function_call(&event["item"]) => {
            let index = event["output_index"].as_u64().unwrap_or(0);
            Some(ChatChunk { tool_calls: vec![to_chat_tool_call(&event["item"], index)], ..Default::default() })
        }
        "response.completed" | "response.incomplete" | "response.failed" => {
            let mut chunk = ChatChunk::default();
            finish(&event["response"], &mut chunk);
            Some(chunk)
        }
        _ => None,
    }
}

/// Reads a response that was not streamed.
pub fn parse_response(response: &Value) -> ChatChunk {
    let mut chunk = ChatChunk::default();
    let mut text = String::new();
    for item in response["output"].as_array().into_iter().flatten() {
        if is_function_call(item) {
            chunk.tool_calls.push(to_chat_tool_call(item, chunk.tool_calls.len() as u64));
            continue;
        }
        for part in item["content"].as_array().into_iter().flatten().filter(|p| p["type"] == "output_text") {
            text.push_str(part["text"].as_str().unwrap_or_default());
        }
    }
    chunk.content = Some(text).filter(|t| !t.is_empty());
    finish(response, &mut chunk);
    chunk
}

fn is_function_call(item: &Value) -> bool {
    item["type"] == "function_call"
}

fn to_chat_tool_call(item: &Value, index: u64) -> Value {
    json!({
        "index": index,
        "id": item["call_id"].as_str().or_else(|| item["id"].as_str()).unwrap_or_default(),
        "type": "function",
        "function": {
            "name": item["name"].as_str().unwrap_or_default(),
            "arguments": item["arguments"].as_str().unwrap_or("{}")
        }
    })
}

fn finish(response: &Value, chunk: &mut ChatChunk) {
    let has_tool_call = response["output"].as_array().into_iter().flatten().any(is_function_call);
    let reason = match response["status"].as_str() {
        _ if has_tool_call => "tool_calls",
        Some("incomplete") => "length",
        _ => "stop",
    };
    chunk.finish_reason = Some(reason.into());
    chunk.prompt_tokens = response["usage"]["input_tokens"].as_u64();
    chunk.completion_tokens = response["usage"]["output_tokens"].as_u64();
}
