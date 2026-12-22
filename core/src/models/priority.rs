//! "Which model is stronger", shared by the gearbox and by fallback.
//!
//! The order comes from `ModelPriorityHighToLow`. An entry may be a full id, the label derived
//! from one ("Opus") or some of its words ("sonnet-4.5"). Several models may match one entry,
//! which makes them equals. When several entries match a model, the most specific one counts.

use super::SEPARATORS;

/// Words that say nothing once the rest of the id is on screen.
const FAMILIES: [&str; 16] = [
    "gpt",
    "chatgpt",
    "claude",
    "gemini",
    "gemma",
    "llama",
    "mistral",
    "mixtral",
    "qwen",
    "deepseek",
    "grok",
    "phi",
    "codestral",
    "command",
    "nova",
    "openai",
];

/// Shortens a model id for display: `claude-opus-5` becomes "Opus", `gpt-5.6-luna` "Luna".
pub fn derive_label(model: &str) -> String {
    let mut words = words(model);
    if words.len() > 1 && FAMILIES.iter().any(|f| f.eq_ignore_ascii_case(words[0])) {
        words.remove(0);
    }
    if words.is_empty() {
        return model.trim().into();
    }
    words.into_iter().map(capitalize).collect::<Vec<_>>().join("-")
}

pub fn matches(entry: &str, model: &str) -> bool {
    match_kind(entry, model).is_some()
}

/// The position of a model in the list, 0 being the strongest. `None` means "no opinion", not
/// "weakest".
pub fn rank(priority: &[String], model: &str) -> Option<usize> {
    let ranked = priority.iter().enumerate().filter_map(|(i, entry)| Some((match_kind(entry, model)?, i)));
    ranked.min().map(|(_, position)| position)
}

/// Strongest first. Models without a rank follow in their original order.
pub fn order(priority: &[String], mut models: Vec<String>) -> Vec<String> {
    models.sort_by_key(|model| rank(priority, model).unwrap_or(usize::MAX));
    models
}

/// The entries that match none of the models.
pub fn unmatched(priority: &[String], models: &[String]) -> Vec<String> {
    priority.iter().filter(|entry| !models.iter().any(|model| matches(entry, model))).cloned().collect()
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Match {
    Exact,
    Label,
    Words,
}

fn match_kind(entry: &str, model: &str) -> Option<Match> {
    if entry.trim().is_empty() || model.trim().is_empty() {
        return None;
    }
    if entry.eq_ignore_ascii_case(model) {
        return Some(Match::Exact);
    }
    if derive_label(entry).eq_ignore_ascii_case(&derive_label(model)) {
        return Some(Match::Label);
    }
    let (wanted, present) = (words(entry), words(model));
    let all_present = wanted.iter().all(|w| present.iter().any(|p| p.eq_ignore_ascii_case(w)));
    (!wanted.is_empty() && all_present).then_some(Match::Words)
}

/// The parts of an id that are not a version or a date.
fn words(model: &str) -> Vec<&str> {
    model.split(SEPARATORS).filter(|word| !word.is_empty() && !is_version(word)).collect()
}

fn is_version(word: &str) -> bool {
    let digits = if word.len() > 1 { word.strip_prefix(['v', 'V']).unwrap_or(word) } else { word };
    digits.chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}
