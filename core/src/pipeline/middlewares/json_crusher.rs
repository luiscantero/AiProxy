use async_trait::async_trait;
use serde::de::IgnoredAny;

use crate::error::ProxyError;
use crate::pipeline::{ChatContext, ChatMiddleware, Next};

/// Removes the whitespace from JSON inside messages, such as tool output. Nothing else changes:
/// the JSON is checked, not rewritten, so numbers and escapes keep their exact form.
pub struct JsonCrusher;

#[async_trait]
impl ChatMiddleware for JsonCrusher {
    fn name(&self) -> &'static str {
        "JsonCrusher"
    }

    fn description(&self) -> String {
        "Minifies JSON embedded in prompt messages (tool output, API responses) without dropping any data. Always on."
            .into()
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError> {
        let (mut saved, mut count) = (0, 0);
        for (_, text) in context.texts_mut() {
            let compact = compact_embedded(text);
            if compact.len() < text.len() {
                saved += text.len() - compact.len();
                count += 1;
                *text = compact;
            }
        }
        if count > 0 {
            log::info!("JsonCrusher: compacted embedded JSON, saved {saved} chars across {count} messages.");
        }
        next.run(context).await
    }
}

fn compact_embedded(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(['{', '[']) {
        result.push_str(&rest[..start]);
        rest = &rest[start..];
        let compact = balanced_length(rest).and_then(|end| Some((minify(&rest[..end])?, end)));
        match compact.filter(|(compact, end)| compact.len() < *end) {
            Some((compact, end)) => {
                result.push_str(&compact);
                rest = &rest[end..];
            }
            // Not JSON, or already compact: keep the bracket and look inside.
            None => {
                result.push_str(&rest[..1]);
                rest = &rest[1..];
            }
        }
    }
    result + rest
}

/// The length of the text up to the bracket that closes the first one.
fn balanced_length(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let open = bytes[0];
    let close = if open == b'{' { b'}' } else { b']' };
    let (mut depth, mut in_string, mut escaped) = (0, false, false);
    for (i, byte) in bytes.iter().enumerate() {
        match byte {
            _ if escaped => escaped = false,
            b'\\' if in_string => escaped = true,
            b'"' => in_string = !in_string,
            _ if in_string => {}
            b if *b == open => depth += 1,
            b if *b == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn minify(json: &str) -> Option<String> {
    serde_json::from_str::<IgnoredAny>(json).ok()?;
    let (mut in_string, mut escaped) = (false, false);
    let keep = |c: &char| {
        match c {
            _ if escaped => escaped = false,
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            _ => {}
        }
        in_string || !matches!(c, ' ' | '\t' | '\r' | '\n')
    };
    Some(json.chars().filter(keep).collect())
}
