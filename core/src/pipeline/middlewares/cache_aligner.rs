use std::sync::LazyLock;

use async_trait::async_trait;
use regex::Regex;

use crate::error::ProxyError;
use crate::pipeline::{ChatContext, ChatMiddleware, Next};

/// Replaces values that change on every request in system prompts, so the provider's prompt
/// cache, which depends on an identical prefix, keeps hitting. Other messages are left alone.
pub struct CacheAligner;

/// Date-times come first, so the plain-date pattern does not cut them.
static PATTERNS: LazyLock<[(Regex, &str); 4]> = LazyLock::new(|| {
    [
        (r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})?", "<TIMESTAMP>"),
        (r"\b\d{4}-\d{2}-\d{2}\b", "<DATE>"),
        (r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}", "<UUID>"),
        // Seconds or milliseconds; other numbers are left alone.
        (r"\b\d{10}(?:\d{3})?\b", "<EPOCH>"),
    ]
    .map(|(pattern, placeholder)| (Regex::new(pattern).expect("the pattern is valid"), placeholder))
});

#[async_trait]
impl ChatMiddleware for CacheAligner {
    fn name(&self) -> &'static str {
        "CacheAligner"
    }

    fn description(&self) -> String {
        "Replaces volatile tokens (dates, timestamps, UUIDs, session ids) in system prompts with fixed placeholders so \
         the provider prompt cache keeps hitting. Always on."
            .into()
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError> {
        let mut count = 0;
        for (role, text) in context.texts_mut() {
            if !role.is_some_and(|role| role.eq_ignore_ascii_case("system")) {
                continue;
            }
            for (pattern, placeholder) in PATTERNS.iter() {
                let found = pattern.find_iter(text).count();
                if found > 0 {
                    count += found;
                    *text = pattern.replace_all(text, *placeholder).into_owned();
                }
            }
        }
        if count > 0 {
            log::info!("CacheAligner: stabilized {count} volatile token(s) in system prompt for cache reuse.");
        }
        next.run(context).await
    }
}
