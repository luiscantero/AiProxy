use aiproxy_core::models::priority::{derive_label, matches, order, rank, unmatched};

use crate::support::strings;

#[test]
fn derive_label_shortens_model_ids() {
    for (model, expected) in [
        ("claude-opus-5", "Opus"),
        ("claude-sonnet-5", "Sonnet"),
        ("gemini-3.6-flash", "Flash"),
        ("gpt-5.6-luna", "Luna"),
        ("gpt-5.6-terra", "Terra"),
        ("gpt-4o", "4o"),
        ("o3-mini", "O3-Mini"),
        ("llama3.1:8b", "Llama3.1-8b"),
        ("claude-3-5-sonnet-20241022", "Sonnet"),
        ("gpt-5.6", "Gpt"),
        ("5.6", "5.6"),
    ] {
        assert_eq!(derive_label(model), expected);
    }
}

#[test]
fn matches_accepts_ids_labels_and_partial_ids() {
    for (entry, model) in [
        ("claude-opus-5", "claude-opus-5"),
        ("CLAUDE-OPUS-5", "claude-opus-5"),
        ("Opus", "claude-opus-5"),
        ("Opus", "claude-opus-6"),
        ("sonnet-4.5", "claude-3-5-sonnet-20241022"),
    ] {
        assert!(matches(entry, model), "{entry} should match {model}");
    }
}

#[test]
fn matches_rejects_unrelated_models() {
    for (entry, model) in [("Opus", "claude-sonnet-5"), ("claude-opus-5", "claude-sonnet-5"), ("", "claude-opus-5")] {
        assert!(!matches(entry, model), "{entry} should not match {model}");
    }
}

#[test]
fn rank_is_the_position_of_the_matching_entry() {
    let priority = strings(&["Opus", "Sonnet", "Haiku"]);
    assert_eq!(rank(&priority, "claude-opus-5"), Some(0));
    assert_eq!(rank(&priority, "claude-sonnet-5"), Some(1));
    assert_eq!(rank(&priority, "claude-haiku-5"), Some(2));
    assert_eq!(rank(&priority, "llama3.1:8b"), None);
    assert_eq!(rank(&[], "claude-opus-5"), None);
}

#[test]
fn rank_prefers_an_exact_id_over_a_looser_entry_above_it() {
    let priority = strings(&["gpt-4o", "gpt-4o-mini"]);
    assert_eq!(rank(&priority, "gpt-4o-mini"), Some(1));
    assert_eq!(rank(&priority, "gpt-4o"), Some(0));
}

#[test]
fn order_puts_the_strongest_first_and_keeps_the_rest_in_place() {
    let models = strings(&["local-a", "claude-sonnet-5", "local-b", "claude-opus-5"]);
    assert_eq!(
        order(&strings(&["Opus", "Sonnet"]), models),
        ["claude-opus-5", "claude-sonnet-5", "local-a", "local-b"]
    );
    assert_eq!(order(&[], strings(&["b", "a", "c"])), ["b", "a", "c"]);
}

#[test]
fn unmatched_lists_entries_that_name_no_connected_model() {
    let priority = strings(&["Opus", "Retired", "Sonnet"]);
    assert_eq!(unmatched(&priority, &strings(&["claude-opus-5", "claude-sonnet-5"])), ["Retired"]);
}
