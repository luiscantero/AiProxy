use aiproxy_core::pipeline::middlewares::JsonCrusher;
use serde_json::{Value, json};

use crate::support::{object, transform, transform_text};

#[tokio::test]
async fn minifies_json_embedded_in_text() {
    let pretty = "Here is the payload:\n{\n  \"name\": \"ada\",\n  \"age\": 36\n}\nThanks";
    assert_eq!(
        transform_text(&JsonCrusher, "user", pretty).await,
        "Here is the payload:\n{\"name\":\"ada\",\"age\":36}\nThanks"
    );
}

#[tokio::test]
async fn embedded_json_still_parses_to_the_same_value() {
    let content = transform_text(&JsonCrusher, "user", "result = [\n  { \"id\": 1 },\n  { \"id\": 2 }\n]").await;
    let parsed: Value = serde_json::from_str(&content[content.find('[').unwrap()..]).unwrap();
    assert_eq!(parsed, json!([{ "id": 1 }, { "id": 2 }]));
}

#[tokio::test]
async fn keeps_every_character_of_numbers_and_strings() {
    let pretty = "{\n  \"big\": 123456789012345678901234567890,\n  \"exact\": 1.10,\n  \"text\": \"ü  \\u00e9 <b>\"\n}";
    assert_eq!(
        transform_text(&JsonCrusher, "user", pretty).await,
        "{\"big\":123456789012345678901234567890,\"exact\":1.10,\"text\":\"ü  \\u00e9 <b>\"}"
    );
}

#[tokio::test]
async fn leaves_text_without_json_unchanged() {
    let text = "Just a normal sentence with { an unbalanced brace and no json.";
    assert_eq!(transform_text(&JsonCrusher, "user", text).await, text);
}

#[tokio::test]
async fn ignores_braces_inside_string_literals() {
    let original = "{\n  \"template\": \"hello {name}\"\n}";
    let content = transform_text(&JsonCrusher, "user", original).await;
    let parsed: Value = serde_json::from_str(&content).unwrap();
    assert_eq!(parsed["template"], "hello {name}");
}

#[tokio::test]
async fn compacts_text_in_content_parts() {
    let request = object(json!({
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "data: {\n  \"a\": 1,\n  \"b\": 2\n}" }] }]
    }));
    let sent = transform(&JsonCrusher, request).await;
    assert_eq!(sent["messages"][0]["content"][0]["text"], "data: {\"a\":1,\"b\":2}");
}

#[tokio::test]
async fn accepts_a_request_without_messages() {
    assert!(transform(&JsonCrusher, object(json!({}))).await.get("messages").is_none());
}
