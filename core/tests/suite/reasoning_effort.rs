use aiproxy_core::auth::ModelInfo;
use aiproxy_core::models::reasoning_effort::{drop_unsupported, expand, match_level, split};
use aiproxy_core::options::ReasoningEffortOptions;
use serde_json::json;

use crate::support::{object, strings};

fn reasoning(levels: &[&str]) -> ModelInfo {
    ModelInfo { reasoning_efforts: strings(levels), ..Default::default() }
}

fn enabled(levels: &[&str]) -> ReasoningEffortOptions {
    ReasoningEffortOptions { enabled: true, levels: strings(levels) }
}

#[test]
fn expand_publishes_one_id_per_level() {
    for (model, info, filter, expected) in [
        ("sol", vec!["low", "medium", "high"], vec![], vec!["sol:low", "sol:medium", "sol:high"]),
        (
            "opus",
            vec!["low", "medium", "high", "xhigh", "max"],
            vec!["medium", "high", "max"],
            vec!["opus:medium", "opus:high", "opus:max"],
        ),
        // No "max" here, so it drops out instead of being published and rejected.
        (
            "flash",
            vec!["minimal", "low", "medium", "high"],
            vec!["medium", "high", "max"],
            vec!["flash:medium", "flash:high"],
        ),
        ("mini", vec!["low", "medium", "high"], vec!["max"], vec!["mini"]),
        ("sol", vec!["minimal", "xhigh"], vec![], vec!["sol:minimal", "sol:xhigh"]),
        ("opus", vec![], vec![], vec!["opus"]),
    ] {
        assert_eq!(expand(model, Some(&reasoning(&info)), &enabled(&filter)), expected);
    }
}

#[test]
fn expand_leaves_unknown_models_alone_and_does_nothing_when_disabled() {
    assert_eq!(expand("opus", None, &enabled(&[])), ["opus"]);
    let disabled = ReasoningEffortOptions { enabled: false, ..enabled(&[]) };
    assert_eq!(expand("sol", Some(&reasoning(&["low", "high"])), &disabled), ["sol"]);
}

#[test]
fn split_separates_the_id_at_its_last_colon() {
    assert_eq!(split("gpt-5.6-sol:high"), Some(("gpt-5.6-sol", "high")));
    assert_eq!(split("llama3.1:8b"), Some(("llama3.1", "8b")));
    for id in ["gpt-5.6-sol", "gpt-5.6-sol:", ":high"] {
        assert_eq!(split(id), None);
    }
}

#[test]
fn match_level_accepts_only_what_the_model_offers() {
    let info = reasoning(&["low", "high"]);
    assert_eq!(match_level(Some(&info), "HIGH", &enabled(&[])).as_deref(), Some("high"));
    assert_eq!(match_level(Some(&info), "medium", &enabled(&[])), None);
    assert_eq!(match_level(Some(&info), "8b", &enabled(&[])), None);
    // The filter hides a level from the list; naming it directly still works.
    assert_eq!(match_level(Some(&info), "low", &enabled(&["high"])).as_deref(), Some("low"));
    let disabled = ReasoningEffortOptions { enabled: false, ..enabled(&[]) };
    assert_eq!(match_level(Some(&info), "high", &disabled), None);
}

#[test]
fn an_effort_the_next_model_would_reject_is_dropped() {
    let known = reasoning(&["low", "high"]);
    let none = reasoning(&[]);
    for (from, to, kept) in [
        (Some(&known), Some(&known), true),
        (Some(&known), Some(&none), false),
        (Some(&none), Some(&known), true),
        // Nothing reported for either model: give it the benefit of the doubt.
        (Some(&none), None, true),
    ] {
        let mut request = object(json!({ "reasoning_effort": "high" }));
        drop_unsupported(&mut request, from, to);
        assert_eq!(request.contains_key("reasoning_effort"), kept);
    }
}
