use aiproxy_core::models::successor;

fn find(retired: &str, available: &str) -> Option<String> {
    successor::find(retired, available.split(',')).map(str::to_string)
}

#[test]
fn picks_the_newest_model_of_the_same_line() {
    for (retired, expected, available) in [
        // Newest of the line, not merely the next one up.
        ("claude-opus-5", "claude-opus-5.6", "claude-opus-5.5,claude-opus-5.6,claude-sonnet-6"),
        // The same rule covers other vendors, including versions written with dashes or in the name.
        ("gpt-5.6-luna", "gpt-6-luna", "gpt-6-sol,gpt-6-luna,gpt-5.5-luna"),
        ("gemini-3.6-flash", "gemini-4-flash", "gemini-4-pro,gemini-4-flash"),
        (
            "claude-3-5-sonnet-20241022",
            "claude-sonnet-4-5",
            "claude-sonnet-4-5-20250929,claude-sonnet-4-5,claude-sonnet-4",
        ),
        ("anthropic/claude-opus-5", "anthropic/claude-opus-5.6", "claude-opus-6,anthropic/claude-opus-5.6"),
        ("o3-mini", "o4-mini", "o4,o4-mini"),
        // Numeric, not alphabetical.
        ("claude-opus-5.9", "claude-opus-5.10", "claude-opus-5.10,claude-opus-5.9"),
        // A date is not a version: gpt-4-0613 is older than gpt-4.1.
        ("gpt-4", "gpt-4.1", "gpt-4-0613,gpt-4.1"),
        ("gpt-4o-2024-05-13", "gpt-4o-2024-11-20", "gpt-4o-2024-08-06,gpt-4o-2024-11-20"),
        // Stable beats preview, a newer preview beats a downgrade, and a downgrade beats nothing.
        ("gemini-2.5-pro-preview-05-06", "gemini-3-pro", "gemini-3.5-pro-preview,gemini-3-pro"),
        ("gemini-3-pro", "gemini-3.5-pro-preview", "gemini-2.5-pro,gemini-3.5-pro-preview"),
        ("claude-opus-5.6", "claude-opus-5.5", "claude-opus-5,claude-opus-5.5"),
    ] {
        assert_eq!(find(retired, available).as_deref(), Some(expected), "{retired}");
    }
}

#[test]
fn finds_nothing_when_the_line_has_ended() {
    // Another size, speed or price class is a different model, not a newer one.
    for (retired, available) in [
        ("gpt-5.6-sol", "gpt-6-sol-fast,gpt-6-luna"),
        ("gpt-4o", "gpt-4o-mini,gpt-5"),
        ("llama-3.1-8b", "llama-3.3-70b"),
        ("meta/llama-3:free", "meta/llama-4"),
        ("claude-opus-5", "claude-opus-5"),
    ] {
        assert_eq!(find(retired, available), None, "{retired}");
    }
}
