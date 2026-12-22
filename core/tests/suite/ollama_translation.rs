//! The native /api/chat translation used by VS Code's Ollama provider.

use aiproxy_core::server::ollama::{ChatRequest, ToolCallAccumulator, convert_message};
use serde_json::{Value, json};

fn first_message(message: Value) -> Value {
    let request: ChatRequest = serde_json::from_value(json!({ "messages": [message] })).unwrap();
    Value::Object(convert_message(&request.messages.unwrap()[0]))
}

#[test]
fn reads_snake_case_fields() {
    let request: ChatRequest = serde_json::from_value(json!({
        "model": "gpt-5",
        "messages": [{ "role": "tool", "content": "42", "tool_call_id": "call_abc", "tool_name": "calc" }],
        "options": { "top_p": 0.5, "num_predict": 128 }
    }))
    .unwrap();
    let message = &request.messages.unwrap()[0];
    assert_eq!(message.tool_call_id.as_deref(), Some("call_abc"));
    assert_eq!(message.tool_name.as_deref(), Some("calc"));
    let options = request.options.unwrap();
    assert_eq!((options.top_p, options.num_predict), (Some(0.5), Some(128)));
}

#[test]
fn a_tool_result_keeps_its_call_id() {
    assert_eq!(
        first_message(json!({ "role": "tool", "content": "42", "tool_call_id": "call_abc", "tool_name": "calc" })),
        json!({ "role": "tool", "content": "42", "tool_call_id": "call_abc", "name": "calc" })
    );
}

#[test]
fn a_tool_call_gains_a_type_and_string_arguments() {
    let message = first_message(json!({ "role": "assistant", "content": "", "tool_calls": [
        { "id": "call_1", "function": { "name": "read_file", "arguments": { "path": "a.txt" } } }
    ] }));
    assert_eq!(
        message["tool_calls"][0],
        json!({
            "id": "call_1", "type": "function",
            "function": { "name": "read_file", "arguments": "{\"path\":\"a.txt\"}" }
        })
    );
}

#[test]
fn a_missing_call_id_is_made_up() {
    let message = first_message(json!({
        "role": "assistant", "tool_calls": [{ "function": { "name": "ls", "arguments": {} } }]
    }));
    assert!(message["tool_calls"][0]["id"].as_str().unwrap().len() > "call_".len());
}

#[test]
fn images_become_content_parts_with_their_media_type() {
    for (image, expected) in [
        ("iVBORw0KGgo=", "data:image/png;base64,iVBORw0KGgo="),
        ("/9j/4AAQSkZJRgAB", "data:image/jpeg;base64,/9j/4AAQSkZJRgAB"),
        ("R0lGODlhAQABAIAA", "data:image/gif;base64,R0lGODlhAQABAIAA"),
        ("UklGRiQAAABXRUJQ", "data:image/webp;base64,UklGRiQAAABXRUJQ"),
        ("data:image/bmp;base64,Qk0=", "data:image/bmp;base64,Qk0="),
    ] {
        let message = first_message(json!({ "role": "user", "content": "what is this?", "images": [image] }));
        assert_eq!(
            message["content"],
            json!([
                { "type": "text", "text": "what is this?" },
                { "type": "image_url", "image_url": { "url": expected } }
            ])
        );
    }
}

fn accumulate(fragments: &[Value]) -> Vec<Value> {
    let mut accumulator = ToolCallAccumulator::default();
    for fragment in fragments {
        accumulator.add(fragment);
    }
    accumulator.build()
}

#[test]
fn reassembles_streamed_tool_calls_with_parsed_arguments() {
    assert_eq!(
        accumulate(&[
            json!({ "index": 0, "id": "call_1", "function": { "name": "read_file", "arguments": "" } }),
            json!({ "index": 1, "id": "b", "function": { "name": "second", "arguments": "{}" } }),
            json!({ "index": 0, "function": { "arguments": "{\"path\":" } }),
            json!({ "index": 0, "function": { "arguments": "\"a.txt\"}" } }),
        ]),
        [
            json!({
                "id": "call_1", "type": "function",
                "function": { "name": "read_file", "arguments": { "path": "a.txt" } }
            }),
            json!({ "id": "b", "type": "function", "function": { "name": "second", "arguments": {} } }),
        ]
    );
}

#[test]
fn tolerates_broken_fragments() {
    let built = accumulate(&[json!({ "index": 0, "id": "a", "function": { "name": "x", "arguments": "{not json" } })]);
    assert_eq!(built[0]["function"]["arguments"], json!({}));
    assert!(accumulate(&[json!({ "index": 0, "function": { "arguments": "{}" } })]).is_empty());
}
