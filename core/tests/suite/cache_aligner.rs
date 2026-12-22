use aiproxy_core::pipeline::middlewares::CacheAligner;

use crate::support::transform_text;

#[tokio::test]
async fn replaces_volatile_tokens_in_system_prompts() {
    for (original, expected) in [
        ("Session id: 550e8400-e29b-41d4-a716-446655440000.", "Session id: <UUID>."),
        ("Now: 2026-05-31T07:00:00Z done.", "Now: <TIMESTAMP> done."),
        ("Now: 2026-05-31T07:00:00.123+02:00 done.", "Now: <TIMESTAMP> done."),
        ("Today is 2026-05-31 ok.", "Today is <DATE> ok."),
        ("epoch=1717142400 end", "epoch=<EPOCH> end"),
        ("epoch=1717142400123 end", "epoch=<EPOCH> end"),
    ] {
        assert_eq!(transform_text(&CacheAligner, "system", original).await, expected);
    }
}

#[tokio::test]
async fn leaves_user_messages_untouched() {
    let original = "My order 550e8400-e29b-41d4-a716-446655440000 placed 2026-05-31.";
    assert_eq!(transform_text(&CacheAligner, "user", original).await, original);
}

#[tokio::test]
async fn leaves_other_text_unchanged() {
    let original = "You are a helpful assistant. Be concise. Order 12345678901.";
    assert_eq!(transform_text(&CacheAligner, "system", original).await, original);
}
