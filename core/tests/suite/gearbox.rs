use std::sync::Arc;

use aiproxy_core::auth::ProviderRef;
use aiproxy_core::models::resolver::ProviderModels;
use aiproxy_core::options::{AiProxyOptions, GearOptions, GearboxOptions, SharedOptions};
use aiproxy_core::pipeline::ChatMiddleware;
use aiproxy_core::pipeline::middlewares::{Gearbox, GearboxState};

use crate::support::{context, invoke, request, strings, stub};

struct Fixture {
    options: SharedOptions,
    state: Arc<GearboxState>,
    middleware: Gearbox,
}

fn gear(position: &str, label: &str, model: &str) -> GearOptions {
    GearOptions { position: position.into(), label: label.into(), model: model.into() }
}

fn fixture(gearbox: GearboxOptions, priority: &[&str], providers: Vec<ProviderRef>) -> Fixture {
    let state = Arc::new(GearboxState::new(&gearbox.selected));
    let options = SharedOptions::new(AiProxyOptions {
        gearbox,
        model_priority_high_to_low: strings(priority),
        ..Default::default()
    });
    let middleware = Gearbox::new(options.clone(), state.clone(), providers);
    Fixture { options, state, middleware }
}

fn with_gears(gears: Vec<GearOptions>) -> GearboxOptions {
    GearboxOptions { enabled: true, gears, ..Default::default() }
}

fn connected(models: &[&str]) -> Vec<ProviderModels> {
    vec![ProviderModels { provider: stub(models), models: strings(models) }]
}

impl Fixture {
    fn models(&self) -> Vec<String> {
        self.options.read().gearbox.gears.iter().map(|g| g.model.clone()).collect()
    }

    fn enabled(&self) -> bool {
        self.options.read().gearbox.enabled
    }
}

/// Sends a request for "sonnet" and returns the model and provider it ended up with.
async fn drive(gearbox: GearboxOptions, engage: Option<&str>, connected: &[&str]) -> (String, String, String) {
    let providers: Vec<_> = connected.iter().map(|m| stub(&[m])).collect();
    let fixture = fixture(gearbox, &[], providers);
    if let Some(position) = engage {
        fixture.state.select(position);
    }
    let mut context = context("sonnet", stub(&["sonnet"]), request("user", "hi"));
    invoke(&fixture.middleware, &mut context, |_| Ok(())).await.unwrap();
    let sent = context.request["model"].as_str().unwrap().to_string();
    (context.model.clone(), context.provider.name().into(), sent)
}

fn all(model: &str) -> (String, String, String) {
    (model.into(), model.into(), model.into())
}

#[tokio::test]
async fn moves_a_request_onto_the_engaged_model_and_its_provider() {
    let gears = with_gears(vec![gear("4", "Opus", "opus")]);
    assert_eq!(drive(gears, Some("4"), &["opus", "sonnet"]).await, all("opus"));
}

#[tokio::test]
async fn leaves_the_request_alone_unless_a_usable_gear_is_engaged() {
    let opus = || vec![gear("1", "", "opus")];
    let off = GearboxOptions { enabled: false, ..with_gears(opus()) };
    assert_eq!(drive(off, Some("1"), &["opus", "sonnet"]).await, all("sonnet"));
    assert_eq!(drive(with_gears(opus()), None, &["opus", "sonnet"]).await, all("sonnet"));
    let without_model = with_gears(vec![gear("R", "Default", "")]);
    assert_eq!(drive(without_model, Some("R"), &["sonnet"]).await, all("sonnet"));
    let unavailable = with_gears(vec![gear("1", "", "haiku")]);
    assert_eq!(drive(unavailable, Some("1"), &["sonnet"]).await, all("sonnet"));
    let same = with_gears(vec![gear("1", "", "sonnet")]);
    assert_eq!(drive(same, Some("1"), &["sonnet"]).await, all("sonnet"));
}

#[test]
fn validation_ignores_a_disabled_gearbox() {
    let gears = with_gears(vec![gear("1", "", "gone")]);
    let fixture = fixture(GearboxOptions { enabled: false, ..gears }, &[], vec![]);
    assert!(fixture.middleware.validate_models(&[]).is_empty());
    assert!(!fixture.enabled());
}

#[test]
fn validation_accepts_known_models_and_gears_without_one() {
    let gears = with_gears(vec![gear("1", "", "opus"), gear("R", "Default", "")]);
    let fixture = fixture(gears, &[], vec![]);
    // Configured gears are kept as they are, even when more models are connected.
    assert!(fixture.middleware.validate_models(&connected(&["opus", "sonnet"])).is_empty());
    assert!(fixture.enabled());
    assert_eq!(fixture.models(), ["opus", ""]);
}

#[test]
fn validation_removes_only_the_gear_with_an_unknown_model() {
    let gears = with_gears(vec![gear("1", "Haiku", "gpt-5.6-luna"), gear("2", "Sonnet", "sonnet")]);
    let fixture = fixture(GearboxOptions { selected: "1".into(), ..gears }, &[], vec![]);

    let problems = fixture.middleware.validate_models(&connected(&["sonnet"]));

    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("gpt-5.6-luna") && problems[0].contains("Haiku"));
    assert_eq!(fixture.models(), ["sonnet"]);
    assert!(fixture.enabled());
    assert!(fixture.state.is_neutral(), "the engaged gear is gone");
}

#[test]
fn validation_disables_the_gearbox_when_no_configured_gear_survives() {
    let gears = with_gears(vec![gear("1", "Haiku", "gpt-5.6-luna"), gear("R", "Default", "")]);
    let fixture = fixture(gears, &[], vec![]);
    assert!(fixture.middleware.validate_models(&connected(&["sonnet"]))[0].contains("gpt-5.6-luna"));
    assert!(!fixture.enabled());
}

#[test]
fn builds_gears_from_the_connected_models() {
    let models = ["claude-opus-5", "gemini-3.6-flash", "local"];
    let fixture = fixture(with_gears(vec![]), &[], vec![]);
    assert!(fixture.middleware.validate_models(&connected(&models)).is_empty());

    assert_eq!(fixture.models(), models);
    let gears = fixture.options.read().gearbox.gears.clone();
    assert_eq!(gears.iter().map(|g| g.position.as_str()).collect::<Vec<_>>(), ["1", "2", "3"]);
    assert_eq!(gears.iter().map(|g| g.label.as_str()).collect::<Vec<_>>(), ["Opus", "Flash", "Local"]);
}

#[test]
fn stays_ready_when_no_model_is_connected_yet() {
    let fixture = fixture(with_gears(vec![]), &[], vec![]);
    assert!(fixture.middleware.validate_models(&[]).is_empty());
    assert!(fixture.enabled() && fixture.models().is_empty());

    fixture.middleware.rebuild_auto_gears(&connected(&["opus"]));
    assert_eq!(fixture.models(), ["opus"]);
}

#[test]
fn orders_automatic_gears_cheapest_first_and_keeps_the_strongest() {
    let priority = ["Opus", "Sonnet", "Haiku"];
    let models = ["claude-sonnet-5", "claude-opus-5", "claude-haiku-5"];
    for (cap, priority, models, expected) in [
        (6, &priority[..], &models[..], vec!["claude-haiku-5", "claude-sonnet-5", "claude-opus-5"]),
        (2, &priority[..], &models[..], vec!["claude-sonnet-5", "claude-opus-5"]),
        (2, &[][..], &["opus", "sonnet", "haiku"][..], vec!["opus", "sonnet"]),
        // Models without a rank become the low gears.
        (6, &["Opus"][..], &["claude-opus-5", "local-a", "local-b"][..], vec!["local-b", "local-a", "claude-opus-5"]),
    ] {
        let fixture = fixture(GearboxOptions { max_auto_gears: cap, ..with_gears(vec![]) }, priority, vec![]);
        fixture.middleware.validate_models(&connected(models));
        assert_eq!(fixture.models(), expected);
    }
}
