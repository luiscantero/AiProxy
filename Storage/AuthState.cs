namespace AiProxy.Storage;

public sealed record AuthState
{
    public string Provider { get; init; } = "";
    public string? GhOAuthToken { get; init; }
    public string? CopilotToken { get; init; }
    public DateTimeOffset? CopilotTokenExpiresAt { get; init; }

    /// <summary>
    /// API key for simple bearer-token providers (OpenAI-compatible: OpenAI, OpenRouter,
    /// Groq, DeepSeek, ...). Stored encrypted alongside the other state.
    /// </summary>
    public string? ApiKey { get; init; }
    /// <summary>
    /// Upstream API base URL returned by the Copilot token exchange (endpoints.api).
    /// Differs by plan: individual / business / enterprise.
    /// </summary>
    public string? UpstreamApiBaseUrl { get; init; }
    public IReadOnlyList<string> SelectedModels { get; init; } = Array.Empty<string>();

    /// <summary>
    /// Per-model metadata captured from the upstream models response. Used by the
    /// Ollama /api/show endpoint to advertise context window etc. so VS Code can render
    /// the correct token usage gauge. Indexed by model id.
    /// </summary>
    public IReadOnlyDictionary<string, ModelInfo> ModelInfos { get; init; }
        = new Dictionary<string, ModelInfo>();

    /// <summary>
    /// Retired model ids and the selected model that now answers for each of them, so clients
    /// configured with an old id keep working.
    /// </summary>
    public IReadOnlyDictionary<string, string> Replacements { get; init; }
        = new Dictionary<string, string>();
}

public sealed record ModelInfo
{
    public string? Name { get; init; }
    public string? Family { get; init; }
    public int? MaxContextWindowTokens { get; init; }
    public int? MaxOutputTokens { get; init; }

    /// <summary>
    /// Whether the upstream model accepts image content parts. Surfaced by the Ollama
    /// /api/show endpoint as the "vision" capability so VS Code allows image attachments.
    /// Null means the provider did not report it.
    /// </summary>
    public bool? SupportsVision { get; init; }

    /// <summary>
    /// Whether the upstream model accepts tool definitions. Surfaced by the Ollama
    /// /api/show endpoint as the "tools" capability. Null means the provider did not
    /// report it, in which case we assume tools are supported.
    /// </summary>
    public bool? SupportsToolCalls { get; init; }

    /// <summary>
    /// Whether this model must be driven through the upstream's <c>/responses</c> endpoint
    /// instead of <c>/chat/completions</c>. Newer OpenAI models on Copilot serve only the
    /// Responses API and reject chat completions.
    /// </summary>
    public bool UsesResponsesApi { get; init; }

    /// <summary>
    /// The thinking-effort levels this model accepts, exactly as the upstream advertises them
    /// (typically "low", "medium", "high"). Empty means the model has no selectable effort, so
    /// no <c>reasoning_effort</c> may be sent to it.
    /// </summary>
    public IReadOnlyList<string> ReasoningEfforts { get; init; } = Array.Empty<string>();
}
