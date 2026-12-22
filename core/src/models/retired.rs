//! Recognizes upstream errors that mean "this model does not exist (any more)".

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

const CODES: [&str; 5] = [
    "model_not_supported",  // GitHub Copilot
    "model_deprecated",     // GitHub Copilot
    "model_not_found",      // OpenAI and most compatible upstreams
    "model_decommissioned", // Groq
    "invalid_model",
];

/// Deliberately narrow: "model X does not support images" must not look like a retirement.
static MESSAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?is)requested model is not supported",
        r"|\bmodel\b.{0,200}\b(does not exist|(has been|was|is) (retired|deprecated|decommissioned)|(is )?no longer (available|supported))",
        r"|is not a valid model",
        r"|no endpoints found for ",
    ))
    .expect("the pattern is valid")
});

/// These errors arrive as a 400 or 404, which normally mean the request is wrong, so the body
/// decides.
pub fn is_retired(status: u16, body: &str) -> bool {
    if !matches!(status, 400 | 404 | 410) {
        return false;
    }
    let parsed: Value = serde_json::from_str(body).unwrap_or_default();
    let error = &parsed["error"];
    let message = match error {
        Value::String(message) => message,
        Value::Object(_) => error["message"].as_str().unwrap_or_default(),
        // Some gateways answer in plain text.
        _ => body,
    };

    let known_code = error["code"].as_str().is_some_and(|code| CODES.iter().any(|c| c.eq_ignore_ascii_case(code)));
    // Anthropic's message is just "model: <id>".
    let anthropic = error["type"] == "not_found_error" && message.starts_with("model:");
    known_code || anthropic || MESSAGE.is_match(message)
}
