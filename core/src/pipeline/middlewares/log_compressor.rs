use std::sync::LazyLock;

use async_trait::async_trait;
use regex::Regex;

use super::length;
use crate::error::ProxyError;
use crate::pipeline::{ChatContext, ChatMiddleware, Next};

/// Shortens log output in messages: identical lines are collapsed and long runs of unimportant
/// ones are thinned. Warnings, errors and stack traces are always kept.
pub struct LogCompressor;

fn pattern(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern is valid")
}

static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"^\s*(\d{4}-\d{2}-\d{2}[\sT]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})?",
        r"|\[\d{2}:\d{2}:\d{2}(?:\.\d+)?\]|\d{2}/\d{2}/\d{4}\s+\d{2}:\d{2}:\d{2})",
    ))
});
static LEVEL: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)(?:^|\s)(TRACE|DEBUG|INFO|WARN|WARNING|ERROR|FATAL|CRITICAL)(?:\s|:|$)"));
static STACK_TRACE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)(Exception|at\s+\w+\.|\s+at\s+line\s+\d+|Traceback|Caused\s+by:|^\s+at\s+)"));

#[async_trait]
impl ChatMiddleware for LogCompressor {
    fn name(&self) -> &'static str {
        "LogCompressor"
    }

    fn description(&self) -> String {
        "Squashes log output pasted into prompts by collapsing duplicate lines and thinning TRACE/DEBUG/INFO runs; \
         warnings, errors and stack traces are kept. Always on."
            .into()
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError> {
        let (mut saved, mut count) = (0, 0);
        for (_, text) in context.texts_mut() {
            let Some(compressed) = compress(text) else { continue };
            let (before, after) = (length(text), length(&compressed));
            if after < before {
                saved += before - after;
                count += 1;
                *text = compressed;
            }
        }
        if count > 0 {
            log::info!("LogCompressor: squashed log content, saved {saved} chars across {count} message(s).");
        }
        next.run(context).await
    }
}

/// `None` when the text does not look like a log.
fn compress(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.len() < 5 {
        return None;
    }
    let log_lines = lines.iter().filter(|line| TIMESTAMP.is_match(line) || LEVEL.is_match(line)).count();
    if (log_lines as f64) < lines.len() as f64 * 0.4 {
        return None;
    }

    let mut result: Vec<String> = Vec::new();
    // Consecutive unimportant lines, thinned when the run ends.
    let mut run: Vec<&str> = Vec::new();
    let mut rest = &lines[..];
    while let Some(line) = rest.first() {
        let key = without_timestamp(line);
        let repeats = rest.iter().take_while(|other| without_timestamp(other) == key).count();
        rest = &rest[repeats..];

        if is_important(line) {
            thin(&mut run, &mut result);
            result.push(line.to_string());
        } else {
            run.push(line);
        }
        if repeats > 1 {
            thin(&mut run, &mut result);
            result.push(format!("  … (×{repeats} identical lines)"));
        }
    }
    thin(&mut run, &mut result);
    Some(result.join("\n"))
}

/// Keeps the first three and last two lines of a long run.
fn thin(run: &mut Vec<&str>, result: &mut Vec<String>) {
    if run.len() > 10 {
        let omitted = run.len() - 5;
        result.extend(run[..3].iter().map(|line| line.to_string()));
        result.push(format!("  … (omitted {omitted} low-severity log lines)"));
        result.extend(run[run.len() - 2..].iter().map(|line| line.to_string()));
    } else {
        result.extend(run.iter().map(|line| line.to_string()));
    }
    run.clear();
}

fn without_timestamp(line: &str) -> &str {
    TIMESTAMP.find(line).map_or(line, |found| &line[found.end()..])
}

fn is_important(line: &str) -> bool {
    let level = LEVEL.captures(line).map(|found| found[1].to_ascii_uppercase());
    let severe = level.is_some_and(|level| !matches!(level.as_str(), "TRACE" | "DEBUG" | "INFO"));
    severe || STACK_TRACE.is_match(line)
}
