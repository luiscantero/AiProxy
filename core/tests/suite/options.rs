use aiproxy_core::options::{FallbackMode, parse};

fn env(values: &[(&str, &str)]) -> Vec<(String, String)> {
    values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

#[test]
fn the_shipped_configuration_is_valid() {
    let options = parse(include_str!("../../../appsettings.json"), []).unwrap();
    assert_eq!(options.listen_url, "http://localhost:11434");
    assert!(options.gearbox.enabled && options.model_replacement.enabled);
    assert_eq!(options.open_ai_providers.len(), 2);
}

#[test]
fn accepts_comments_trailing_commas_and_any_key_casing() {
    let options = parse(
        r#"{
            // The address
            "listenurl": "http://localhost:1/*not a comment*/", /* here is one */
            "FALLBACK": { "Mode": "chains", "RetryStatusCodes": [ 500, ], },
            "ModelReplacement": { "RefreshHours": 1.5 },
        }"#,
        [],
    )
    .unwrap();
    assert_eq!(options.listen_url, "http://localhost:1/*not a comment*/");
    assert_eq!(options.fallback.mode, FallbackMode::Chains);
    // A configured list replaces the default one.
    assert_eq!(options.fallback.retry_status_codes, [500]);
    assert_eq!(options.model_replacement.refresh_hours, 1.5);
    // Everything left out keeps its default.
    assert_eq!(options.fallback.max_candidates, 2);
    assert!(options.apis.ollama);
}

#[test]
fn environment_variables_override_the_file() {
    let options = parse(
        r#"{ "Gearbox": { "Enabled": false }, "OpenAiProviders": [ { "Name": "a", "BaseUrl": "http://a" } ] }"#,
        env(&[
            ("Gearbox__Enabled", "True"),
            ("GEARBOX__MAXAUTOGEARS", "3"),
            ("OpenAiProviders__0__ApiKey", "123"),
            ("OpenAiProviders__1__Name", "b"),
            ("Fallback__Exclude__0", "opus"),
            ("Logging__LogLevel__Default", "Debug"),
            ("PATH", "ignored"),
            ("Gearbox", "ignored"),
        ]),
    )
    .unwrap();
    assert!(options.gearbox.enabled);
    assert_eq!(options.gearbox.max_auto_gears, 3);
    assert_eq!(options.open_ai_providers[0].api_key, "123");
    assert_eq!(options.open_ai_providers[1].name, "b");
    assert_eq!(options.fallback.exclude, ["opus"]);
    assert_eq!(options.logging.log_level["Default"], "Debug");
}

#[test]
fn explains_invalid_configuration() {
    assert!(parse("{ nope", []).is_err());
    assert!(parse(r#"{ "Gearbox": { "MaxAutoGears": "many" } }"#, []).unwrap_err().contains("invalid type"));
}
