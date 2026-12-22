use aiproxy_core::pipeline::middlewares::LogCompressor;

use crate::support::transform_text;

#[tokio::test]
async fn collapses_consecutive_duplicate_lines() {
    let log = (0..5).map(|i| format!("2026-05-31 10:00:0{i} INFO heartbeat ok")).collect::<Vec<_>>().join("\n");
    assert_eq!(
        transform_text(&LogCompressor, "user", &log).await,
        "2026-05-31 10:00:00 INFO heartbeat ok\n  … (×5 identical lines)"
    );
}

#[tokio::test]
async fn keeps_error_and_stack_trace_lines() {
    let log = [
        "2026-05-31 10:00:00 INFO startup",
        "2026-05-31 10:00:01 INFO startup",
        "2026-05-31 10:00:02 INFO startup",
        "2026-05-31 10:00:03 INFO startup",
        "2026-05-31 10:00:04 ERROR NullReferenceException thrown",
        "    at MyApp.Service.DoWork()",
    ]
    .join("\n");
    let content = transform_text(&LogCompressor, "user", &log).await;
    assert!(content.contains("ERROR NullReferenceException thrown"));
    assert!(content.contains("at MyApp.Service.DoWork()"));
}

#[tokio::test]
async fn thins_long_runs_of_low_severity_lines() {
    let log =
        (0..20).map(|i| format!("2026-05-31 10:00:{i:02} INFO processing item {i}")).collect::<Vec<_>>().join("\n");
    let content = transform_text(&LogCompressor, "user", &log).await;
    assert!(content.contains("(omitted 15 low-severity log lines)"));
    assert_eq!(content.lines().count(), 6);
}

#[tokio::test]
async fn leaves_short_logs_and_prose_unchanged() {
    for text in [
        "2026-05-31 10:00:00 INFO a\n2026-05-31 10:00:01 INFO b",
        "Dear team,\nI wanted to share an update on the project.\nWe are making good progress this week.\n\
         Please review the attached document.\nBest regards.",
    ] {
        assert_eq!(transform_text(&LogCompressor, "user", text).await, text);
    }
}
