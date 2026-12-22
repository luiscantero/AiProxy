use aiproxy_core::pipeline::responses_api::{parse_response, parse_stream_event, to_responses_request};
use serde_json::{Value, json};

use crate::support::object;

fn convert(request: Value) -> Value {
    Value::Object(to_responses_request(&object(request)))
}

#[test]
fn converts_messages_and_renames_the_output_limit() {
    let result = convert(json!({
        "model": "gpt-5.6-sol", "stream": true, "max_tokens": 256,
        "messages": [{ "role": "system", "content": "be brief" }, { "role": "user", "content": "hi" }]
    }));
    assert_eq!(
        result,
        json!({
            "model": "gpt-5.6-sol", "stream": true, "max_output_tokens": 256,
            "input": [
                { "type": "message", "role": "system", "content": [{ "type": "input_text", "text": "be brief" }] },
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }
            ]
        })
    );
}

#[test]
fn drops_fields_the_responses_api_rejects() {
    let result = convert(json!({
        "model": "m", "temperature": 0.7, "top_p": 0.9, "stop": ["END"],
        "stream_options": { "include_usage": true }, "messages": []
    }));
    assert_eq!(result, json!({ "model": "m", "input": [] }));
}

#[test]
fn nests_the_reasoning_effort() {
    let result = convert(json!({ "reasoning_effort": "high", "messages": [] }));
    assert_eq!(result["reasoning"], json!({ "effort": "high" }));
}

#[test]
fn converts_image_parts() {
    let result = convert(json!({ "messages": [{ "role": "user", "content": [
        { "type": "text", "text": "what is this?" },
        { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } },
        { "type": "image_url", "image_url": "https://example.com/a.png" }
    ] }] }));
    assert_eq!(
        result["input"][0]["content"],
        json!([
            { "type": "input_text", "text": "what is this?" },
            { "type": "input_image", "image_url": "data:image/png;base64,AAAA" },
            { "type": "input_image", "image_url": "https://example.com/a.png" }
        ])
    );
}

#[test]
fn flattens_tools_and_tool_choice() {
    let result = convert(json!({
        "messages": [],
        "tools": [{ "type": "function", "function": {
            "name": "get_weather", "description": "Look up weather", "parameters": { "type": "object" }
        } }],
        "tool_choice": { "type": "function", "function": { "name": "get_weather" } }
    }));
    assert_eq!(
        result["tools"][0],
        json!({
            "type": "function", "name": "get_weather",
            "parameters": { "type": "object" }, "description": "Look up weather"
        })
    );
    assert_eq!(result["tool_choice"], json!({ "type": "function", "name": "get_weather" }));
}

#[test]
fn turns_tool_calls_and_results_into_their_own_items() {
    let arguments = "{\"city\":\"Berlin\"}";
    let calls = json!([{
        "id": "call_1", "type": "function", "function": { "name": "get_weather", "arguments": arguments }
    }]);
    let result = convert(json!({ "messages": [
        { "role": "assistant", "content": "calling a tool", "tool_calls": calls },
        { "role": "tool", "tool_call_id": "call_1", "content": "sunny" },
        { "role": "assistant", "content": "", "tool_calls": calls }
    ] }));
    let function_call =
        json!({ "type": "function_call", "call_id": "call_1", "name": "get_weather", "arguments": arguments });
    assert_eq!(
        result["input"],
        json!([
            { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "calling a tool" }] },
            function_call,
            { "type": "function_call_output", "call_id": "call_1", "output": "sunny" },
            // An empty assistant message is left out.
            function_call
        ])
    );
}

#[test]
fn parses_text_and_ignores_other_events() {
    let text = parse_stream_event(&json!({ "type": "response.output_text.delta", "delta": "Hello" })).unwrap();
    assert_eq!(text.content.as_deref(), Some("Hello"));
    for ignored in [
        json!({ "type": "response.reasoning_summary_text.delta", "delta": "thinking" }),
        json!({ "type": "response.created", "response": { "id": "resp_1" } }),
        json!({ "type": "response.output_item.done", "item": { "type": "message", "role": "assistant" } }),
        json!([1]),
    ] {
        assert_eq!(parse_stream_event(&ignored), None);
    }
}

#[test]
fn emits_a_complete_tool_call_when_its_item_is_done() {
    let arguments = "{\"city\":\"Berlin\"}";
    let chunk = parse_stream_event(&json!({
        "type": "response.output_item.done", "output_index": 2,
        "item": { "type": "function_call", "call_id": "call_9", "name": "get_weather", "arguments": arguments }
    }))
    .unwrap();
    assert_eq!(
        chunk.tool_calls,
        [json!({
            "index": 2, "id": "call_9", "type": "function",
            "function": { "name": "get_weather", "arguments": arguments }
        })]
    );
}

#[test]
fn reports_usage_and_the_finish_reason() {
    for (status, output, reason) in [
        ("completed", json!([{ "type": "message" }]), "stop"),
        ("completed", json!([{ "type": "function_call" }]), "tool_calls"),
        ("incomplete", json!([]), "length"),
    ] {
        let chunk = parse_stream_event(&json!({
            "type": "response.completed",
            "response": { "status": status, "output": output, "usage": { "input_tokens": 11, "output_tokens": 7 } }
        }))
        .unwrap();
        assert_eq!(chunk.finish_reason.as_deref(), Some(reason));
        assert_eq!((chunk.prompt_tokens, chunk.completion_tokens), (Some(11), Some(7)));
    }
}

#[test]
fn parses_a_complete_response() {
    let chunk = parse_response(&json!({
        "id": "resp_1", "status": "completed",
        "output": [
            { "type": "reasoning", "summary": [] },
            { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "Hi there" }] },
            { "type": "function_call", "call_id": "call_3", "name": "f", "arguments": "{}" }
        ],
        "usage": { "input_tokens": 5, "output_tokens": 2 }
    }));
    assert_eq!(chunk.content.as_deref(), Some("Hi there"));
    assert_eq!(chunk.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!((chunk.prompt_tokens, chunk.completion_tokens), (Some(5), Some(2)));
    assert_eq!(chunk.tool_calls[0]["id"], "call_3");
}
