using System.Text.Json;
using System.Text.RegularExpressions;

namespace AiProxy.Pipeline;

/// <summary>
/// Recognizes the upstream errors that mean "this model does not exist (any more)". They arrive as
/// a 400 or 404, statuses that normally mean the request itself is wrong, so the body decides.
/// </summary>
public static partial class RetiredModelError
{
    private static readonly HashSet<string> Codes = new(StringComparer.OrdinalIgnoreCase)
    {
        "model_not_supported",   // GitHub Copilot
        "model_deprecated",      // GitHub Copilot
        "model_not_found",       // OpenAI and most compatible upstreams
        "model_decommissioned",  // Groq
        "invalid_model"
    };

    public static bool Matches(UpstreamException exception)
    {
        if (exception.StatusCode is not (400 or 404 or 410))
        {
            return false;
        }

        string? code = null;
        string? type = null;
        var message = exception.Body;

        try
        {
            using var doc = JsonDocument.Parse(exception.Body);
            if (doc.RootElement.ValueKind == JsonValueKind.Object
                && doc.RootElement.TryGetProperty("error", out var error))
            {
                if (error.ValueKind == JsonValueKind.Object)
                {
                    code = Text(error, "code");
                    type = Text(error, "type");
                    message = Text(error, "message") ?? "";
                }
                else if (error.ValueKind == JsonValueKind.String)
                {
                    message = error.GetString() ?? "";
                }
            }
        }
        catch (JsonException)
        {
            // Some gateways answer in plain text; the message check below still applies.
        }

        if (code is not null && Codes.Contains(code))
        {
            return true;
        }

        // Anthropic's body is a not_found_error whose message is just "model: <id>".
        if (type == "not_found_error" && message.StartsWith("model:", StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }

        return RetiredMessage().IsMatch(message);
    }

    private static string? Text(JsonElement element, string property) =>
        element.TryGetProperty(property, out var value) && value.ValueKind == JsonValueKind.String
            ? value.GetString()
            : null;

    // Deliberately narrow: "model X does not support images" must not look like a retirement.
    [GeneratedRegex(
        @"requested model is not supported" +
        @"|\bmodel\b.{0,200}\b(does not exist|(has been|was|is) (retired|deprecated|decommissioned)|(is )?no longer (available|supported))" +
        @"|is not a valid model" +
        @"|no endpoints found for ",
        RegexOptions.IgnoreCase | RegexOptions.CultureInvariant | RegexOptions.Singleline)]
    private static partial Regex RetiredMessage();
}
