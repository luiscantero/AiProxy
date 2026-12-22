using AiProxy.Pipeline;

namespace AiProxy.Tests;

public class ModelSuccessorTests
{
    [Theory]
    // Newest of the line, not merely the next one up.
    [InlineData("claude-opus-5", "claude-opus-5.6", "claude-opus-5.5,claude-opus-5.6,claude-sonnet-6")]
    // The same rule covers other vendors, including versions written with dashes or in the name.
    [InlineData("gpt-5.6-luna", "gpt-6-luna", "gpt-6-sol,gpt-6-luna,gpt-5.5-luna")]
    [InlineData("gemini-3.6-flash", "gemini-4-flash", "gemini-4-pro,gemini-4-flash")]
    [InlineData("claude-3-5-sonnet-20241022", "claude-sonnet-4-5", "claude-sonnet-4-5-20250929,claude-sonnet-4-5,claude-sonnet-4")]
    [InlineData("anthropic/claude-opus-5", "anthropic/claude-opus-5.6", "claude-opus-6,anthropic/claude-opus-5.6")]
    [InlineData("o3-mini", "o4-mini", "o4,o4-mini")]
    // Numeric, not alphabetical.
    [InlineData("claude-opus-5.9", "claude-opus-5.10", "claude-opus-5.10,claude-opus-5.9")]
    // A date is not a version: gpt-4-0613 is older than gpt-4.1.
    [InlineData("gpt-4", "gpt-4.1", "gpt-4-0613,gpt-4.1")]
    [InlineData("gpt-4o-2024-05-13", "gpt-4o-2024-11-20", "gpt-4o-2024-08-06,gpt-4o-2024-11-20")]
    // Stable beats preview, a newer preview beats a downgrade, and a downgrade beats nothing.
    [InlineData("gemini-2.5-pro-preview-05-06", "gemini-3-pro", "gemini-3.5-pro-preview,gemini-3-pro")]
    [InlineData("gemini-3-pro", "gemini-3.5-pro-preview", "gemini-2.5-pro,gemini-3.5-pro-preview")]
    [InlineData("claude-opus-5.6", "claude-opus-5.5", "claude-opus-5,claude-opus-5.5")]
    public void Picks_the_newest_model_of_the_same_line(string retired, string expected, string available) =>
        ModelSuccessor.Find(retired, available.Split(',')).Should().Be(expected);

    [Theory]
    // Another size, speed or price class is a different model, not a newer one.
    [InlineData("gpt-5.6-sol", "gpt-6-sol-fast,gpt-6-luna")]
    [InlineData("gpt-4o", "gpt-4o-mini,gpt-5")]
    [InlineData("llama-3.1-8b", "llama-3.3-70b")]
    [InlineData("meta/llama-3:free", "meta/llama-4")]
    [InlineData("claude-opus-5", "claude-opus-5")]
    public void Finds_nothing_when_the_line_has_ended(string retired, string available) =>
        ModelSuccessor.Find(retired, available.Split(',')).Should().BeNull();
}
