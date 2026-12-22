use aiproxy_core::models::resolver::{list_all, resolve_for_model};

use crate::support::named;

#[test]
fn finds_the_first_provider_that_offers_a_model() {
    let providers = [named("a", &["gpt-4o", "shared"]), named("b", &["claude-3.5", "shared"])];
    let owner = |model| resolve_for_model(&providers, model).map(|p| p.name().to_string());
    assert_eq!(owner("claude-3.5").as_deref(), Some("b"));
    assert_eq!(owner("shared").as_deref(), Some("a"));
    assert_eq!(owner("missing"), None);
}

#[test]
fn list_all_skips_providers_without_models() {
    let all = list_all(&[named("a", &["m1", "m2"]), named("empty", &[]), named("b", &["m3"])]);
    let listed: Vec<_> = all.iter().map(|p| (p.provider.name(), p.models.join(","))).collect();
    assert_eq!(listed, [("a", "m1,m2".to_string()), ("b", "m3".to_string())]);
}
