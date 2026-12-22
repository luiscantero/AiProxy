//! The overview printed at startup. Every line is `label : value` or an aligned continuation.

use std::path::Path;

use aiproxy_core::models::resolver::list_published;
use aiproxy_core::server::{App, StartupReport};

const LABEL_WIDTH: usize = 16;

/// Prints values under one label.
fn section<S: AsRef<str>>(label: &str, lines: impl IntoIterator<Item = S>) {
    for (i, line) in lines.into_iter().enumerate() {
        let (label, separator) = if i == 0 { (label, ':') } else { ("", ' ') };
        println!("  {label:LABEL_WIDTH$} {separator} {}", line.as_ref());
    }
}

pub fn print(app: &App, report: &StartupReport, configuration: Option<&Path>) {
    let options = app.options.read().clone();
    let url = options.listen_url.trim_end_matches('/');

    println!("\n== AiProxy ==\n");
    section("Listening on", [&options.listen_url]);
    let path = configuration.map(|path| path.display().to_string());
    section("Configuration", [path.unwrap_or_else(|| "built-in defaults (no appsettings.json found)".into())]);
    println!();

    if options.apis.ollama {
        let base = format!("Base URL = {url}");
        section("VS Code BYOK", ["Use the 'Ollama' provider", &base, "No API key required for the Ollama routes"]);
        println!();
    }
    if options.apis.open_ai {
        section("OpenAI-shape", ["Alternative for curl/scripts", &format!("Base URL = {url}/v1")]);
        println!();
    }
    if !options.apis.ollama && !options.apis.open_ai {
        section("WARNING", ["Both Apis.Ollama and Apis.OpenAi are disabled.", "No model can be used."]);
        println!();
    }
    if options.gearbox.enabled {
        section("Gearbox UI", [format!("{url}/gearbox")]);
        println!();
    }

    if report.connected.is_empty() {
        section("WARNING", ["No models are selected.", "Run 'AiProxy connect <provider>' first."]);
        println!();
    }
    for connected in &report.connected {
        section("Provider", [connected.provider.name()]);
        section("Selected models", wrap(connected.models.iter().map(String::as_str), ", ", 58));
        let published = list_published(&*connected.provider).into_iter();
        let replaced = published.filter(|p| p.id != p.model).map(|p| format!("{} -> {}", p.id, p.model));
        section("Replaced models", replaced);
        println!();
    }

    if !report.warnings.is_empty() {
        let mut lines = vec![
            "These models are not in the selected list above,".to_string(),
            "so the features below are degraded for this run:".into(),
        ];
        lines.extend(report.warnings.iter().map(|warning| format!("  - {warning}")));
        lines.push("Fix the ids in appsettings.json, or run".into());
        lines.push("'AiProxy models <provider>' to select them.".into());
        section("WARNING", lines);
        println!();
    }

    // Read after the check above, so a feature that switched itself off is left out.
    let mut label = "Middlewares";
    for middleware in app.pipeline.middlewares.iter().filter(|m| m.is_enabled()) {
        let description = middleware.description();
        let mut lines = vec![middleware.name().to_string()];
        lines.extend(wrap(description.split(' '), " ", 56).into_iter().map(|line| format!("  {line}")));
        if label.is_empty() {
            lines.iter().for_each(|line| println!("  {:LABEL_WIDTH$}   {line}", ""));
        } else {
            section(label, lines);
        }
        label = "";
        println!();
    }

    section("Ready", ["Press Ctrl+C to stop."]);
    println!();
}

/// Joins the parts into lines of limited width. A broken line keeps its separator.
fn wrap<'a>(parts: impl Iterator<Item = &'a str>, separator: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for part in parts {
        match lines.last_mut() {
            Some(line) if line.chars().count() + separator.len() + part.chars().count() <= width => {
                line.push_str(separator);
                line.push_str(part);
            }
            last => {
                if let Some(line) = last {
                    line.push_str(separator.trim_end());
                }
                lines.push(part.into());
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::wrap;

    #[test]
    fn wraps_lists_and_keeps_the_separator_at_the_end_of_a_line() {
        assert_eq!(wrap(["aaa", "bbb", "ccc"].into_iter(), ", ", 9), ["aaa, bbb,", "ccc"]);
        assert_eq!(wrap(["much-too-long", "b"].into_iter(), " ", 4), ["much-too-long", "b"]);
        assert!(wrap([].into_iter(), " ", 4).is_empty());
    }
}
