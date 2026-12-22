using System.Diagnostics;
using AiProxy.Pipeline;
using AiProxy.Storage;
using Microsoft.Extensions.Logging;

namespace AiProxy.Auth.Copilot;

public sealed partial class CopilotAuthProvider : IAuthProvider
{
    public const string ProviderName = "copilot";

    private static readonly TimeSpan RefreshLeeway = TimeSpan.FromMinutes(2);
    private static readonly SemaphoreSlim RefreshLock = new(1, 1);

    private readonly DeviceFlowClient _deviceFlow;
    private readonly CopilotTokenClient _tokenClient;
    private readonly CopilotModelsClient _modelsClient;
    private readonly ITokenStore _store;
    private readonly ILogger<CopilotAuthProvider> _logger;

    public string Name => ProviderName;

    public CopilotAuthProvider(
        DeviceFlowClient deviceFlow,
        CopilotTokenClient tokenClient,
        CopilotModelsClient modelsClient,
        ITokenStore store,
        ILogger<CopilotAuthProvider> logger)
    {
        _deviceFlow = deviceFlow;
        _tokenClient = tokenClient;
        _modelsClient = modelsClient;
        _store = store;
        _logger = logger;
    }

    public async Task RunConnectAsync(CancellationToken cancellationToken = default)
    {
        var existing = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false);

        Console.WriteLine();
        Console.WriteLine("== AiProxy: Connect to GitHub Copilot ==");
        Console.WriteLine();

        // 1. Device flow
        var device = await _deviceFlow.RequestDeviceCodeAsync(cancellationToken).ConfigureAwait(false);
        Console.WriteLine($"  1. Open this URL in your browser:  {device.VerificationUri}");
        Console.WriteLine($"  2. Enter the code:                  {device.UserCode}");
        Console.WriteLine();
        Console.WriteLine("     (Browser will be opened automatically. Waiting for you to authorize...)");
        Console.WriteLine();

        TryOpenBrowser(device.VerificationUri);

        var ghToken = await _deviceFlow.PollForAccessTokenAsync(device, cancellationToken).ConfigureAwait(false);
        Console.WriteLine("  GitHub authorization granted.");

        // 2. Exchange for Copilot bearer
        var copilot = await _tokenClient.ExchangeAsync(ghToken, cancellationToken).ConfigureAwait(false);
        Console.WriteLine($"  Copilot token acquired (expires {copilot.ExpiresAt:u}).");
        if (!string.IsNullOrEmpty(copilot.ApiBaseUrl))
        {
            Console.WriteLine($"  Upstream API   : {copilot.ApiBaseUrl}");
        }
        Console.WriteLine();

        // 3. Fetch models
        var modelsResult = await _modelsClient.ListAsync(copilot.Token, copilot.ApiBaseUrl, cancellationToken).ConfigureAwait(false);

        var state = new AuthState
        {
            Provider = ProviderName,
            GhOAuthToken = ghToken,
            CopilotToken = copilot.Token,
            CopilotTokenExpiresAt = copilot.ExpiresAt,
            UpstreamApiBaseUrl = copilot.ApiBaseUrl
        };

        await SelectModelsAndSaveAsync(state, modelsResult, existing, cancellationToken).ConfigureAwait(false);
    }

    public async Task RunSelectModelsAsync(CancellationToken cancellationToken = default)
    {
        var existing = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false)
            ?? throw new InvalidOperationException(
                "No Copilot auth state found. Run 'AiProxy connect copilot' first.");

        Console.WriteLine();
        Console.WriteLine("== AiProxy: Select Copilot models ==");
        Console.WriteLine();

        // Ensure a valid bearer (refreshes if needed) and pick up any updated API base URL.
        var token = await GetAccessTokenAsync(cancellationToken).ConfigureAwait(false);
        var apiBaseUrl = await GetUpstreamApiBaseUrlAsync(cancellationToken).ConfigureAwait(false);

        var modelsResult = await _modelsClient.ListAsync(token, apiBaseUrl, cancellationToken).ConfigureAwait(false);

        await SelectModelsAndSaveAsync(existing, modelsResult, existing, cancellationToken).ConfigureAwait(false);
    }

    private async Task SelectModelsAndSaveAsync(
        AuthState baseState,
        CopilotModelsClient.ModelsResult modelsResult,
        AuthState? existing,
        CancellationToken cancellationToken)
    {
        var models = modelsResult.Models;
        if (models.Count == 0)
        {
            throw new InvalidOperationException("Upstream returned no usable models (after filtering for chat-capable / picker-enabled).");
        }

        Console.WriteLine("Available models:");
        for (var i = 0; i < models.Count; i++)
        {
            var m = models[i];
            var ctx = m.Capabilities?.Limits?.MaxContextWindowTokens;
            var ctxLabel = ctx is { } c ? $"  ctx={c}" : "";
            // Effort levels drive the ":<level>" model variants, so show what was detected.
            var efforts = CopilotModelsClient.ReasoningEffortsOf(m);
            var effortLabel = efforts.Count > 0 ? $"  effort={string.Join('|', efforts)}" : "";
            var label = string.IsNullOrEmpty(m.Name) ? m.Id : $"{m.Id}  ({m.Name})";
            Console.WriteLine($"  [{i + 1,2}] {label}{ctxLabel}{effortLabel}");
        }
        Console.WriteLine();

        // Explain omissions: the upstream lists models this proxy cannot drive over
        // /chat/completions, and silently dropping them looks like models are "missing".
        if (modelsResult.Excluded is { Count: > 0 } excluded)
        {
            Console.WriteLine($"Not listed ({excluded.Count}):");
            foreach (var e in excluded)
            {
                Console.WriteLine($"       {e.Id}  -  {e.Reason}");
            }
            Console.WriteLine();
        }

        var defaultSelection = existing?.SelectedModels is { Count: > 0 } prev
            ? string.Join(",", prev.SelectMany(id => models.Select((m, i) => (m, i)).Where(x => x.m.Id == id).Select(x => x.i + 1)))
            : "";

        var prompt = string.IsNullOrEmpty(defaultSelection)
            ? "Select model(s) (e.g. 1,3 or * for all): "
            : $"Select model(s) (e.g. 1,3 or *) [default: {defaultSelection}]: ";

        IReadOnlyList<string> selected;
        while (true)
        {
            Console.Write(prompt);
            var input = Console.ReadLine() ?? "";
            input = input.Trim();
            if (input.Length == 0 && !string.IsNullOrEmpty(defaultSelection))
            {
                input = defaultSelection;
            }

            try
            {
                selected = ParseSelection(input, models);
                if (selected.Count > 0) break;
                Console.WriteLine("  No models selected. Try again.");
            }
            catch (FormatException ex)
            {
                Console.WriteLine($"  {ex.Message} Try again.");
            }
        }

        var state = baseState with
        {
            SelectedModels = selected,
            ModelInfos = ToModelInfos(models),
            Replacements = ModelReplacements.Prune(existing?.Replacements, selected)
        };
        await _store.SaveAsync(state, cancellationToken).ConfigureAwait(false);

        Console.WriteLine();
        Console.WriteLine($"Saved auth state to: {_store.GetStoragePath(ProviderName)}");
        Console.WriteLine($"Selected models    : {string.Join(", ", selected)}");
        Console.WriteLine();
    }

    private static Dictionary<string, ModelInfo> ToModelInfos(IReadOnlyList<CopilotModelsClient.ModelEntry> models) =>
        models.ToDictionary(
            m => m.Id,
            m => new ModelInfo
            {
                Name = m.Name,
                Family = m.Capabilities?.Family,
                MaxContextWindowTokens = m.Capabilities?.Limits?.MaxContextWindowTokens,
                MaxOutputTokens = m.Capabilities?.Limits?.MaxOutputTokens,
                SupportsVision = m.Capabilities?.Supports?.Vision,
                SupportsToolCalls = m.Capabilities?.Supports?.ToolCalls,
                UsesResponsesApi = CopilotModelsClient.UsesResponsesApi(m),
                ReasoningEfforts = CopilotModelsClient.ReasoningEffortsOf(m)
            },
            StringComparer.Ordinal);

    public async Task<ModelCatalog?> FetchCatalogAsync(CancellationToken cancellationToken = default)
    {
        if (await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false) is null)
        {
            return null;
        }

        var token = await GetAccessTokenAsync(cancellationToken).ConfigureAwait(false);
        var apiBaseUrl = await GetUpstreamApiBaseUrlAsync(cancellationToken).ConfigureAwait(false);
        var result = await _modelsClient.ListAsync(token, apiBaseUrl, cancellationToken).ConfigureAwait(false);

        return new ModelCatalog(
            ToModelInfos(result.Models),
            result.Models.Select(m => m.Id).Concat(result.Excluded.Select(e => e.Id))
                .ToHashSet(StringComparer.OrdinalIgnoreCase));
    }

    public async Task<IReadOnlyDictionary<string, string>> GetReplacementsAsync(CancellationToken cancellationToken = default)
    {
        var state = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false);
        return state?.Replacements ?? new Dictionary<string, string>();
    }

    public async Task UpdateModelsAsync(Func<AuthState, AuthState> update, CancellationToken cancellationToken = default)
    {
        // Shared with the token refresh, which rewrites the same file.
        await RefreshLock.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            var state = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false)
                ?? throw new InvalidOperationException(
                    "No Copilot auth state found. Run 'AiProxy connect copilot' first.");

            var updated = update(state);
            if (!ReferenceEquals(updated, state))
            {
                await _store.SaveAsync(updated, cancellationToken).ConfigureAwait(false);
            }
        }
        finally
        {
            RefreshLock.Release();
        }
    }

    public async Task<bool> LogoutAsync(CancellationToken cancellationToken = default)
    {
        var existing = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false);
        if (existing is null)
        {
            return false;
        }

        await _store.DeleteAsync(ProviderName, cancellationToken).ConfigureAwait(false);
        return true;
    }

    public async Task<string> GetAccessTokenAsync(CancellationToken cancellationToken = default)
    {
        var state = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false)
                    ?? throw new InvalidOperationException(
                        "No Copilot auth state found. Run 'AiProxy connect copilot' first.");

        if (!string.IsNullOrEmpty(state.CopilotToken)
            && state.CopilotTokenExpiresAt is { } expires
            && expires - DateTimeOffset.UtcNow > RefreshLeeway)
        {
            return state.CopilotToken;
        }

        await RefreshLock.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            // Re-check after acquiring the lock.
            state = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false)
                    ?? throw new InvalidOperationException("Auth state vanished during refresh.");

            if (!string.IsNullOrEmpty(state.CopilotToken)
                && state.CopilotTokenExpiresAt is { } exp
                && exp - DateTimeOffset.UtcNow > RefreshLeeway)
            {
                return state.CopilotToken;
            }

            if (string.IsNullOrEmpty(state.GhOAuthToken))
            {
                throw new InvalidOperationException(
                    "Stored Copilot auth state is missing the GitHub OAuth token. Re-run 'AiProxy connect copilot'.");
            }

            LogRefreshingBearerToken(_logger);
            var refreshed = await _tokenClient.ExchangeAsync(state.GhOAuthToken, cancellationToken).ConfigureAwait(false);
            var updated = state with
            {
                CopilotToken = refreshed.Token,
                CopilotTokenExpiresAt = refreshed.ExpiresAt,
                UpstreamApiBaseUrl = refreshed.ApiBaseUrl ?? state.UpstreamApiBaseUrl
            };
            await _store.SaveAsync(updated, cancellationToken).ConfigureAwait(false);
            return refreshed.Token;
        }
        finally
        {
            RefreshLock.Release();
        }
    }

    public async Task<IReadOnlyList<string>> GetSelectedModelsAsync(CancellationToken cancellationToken = default)
    {
        var state = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false);
        return state?.SelectedModels ?? Array.Empty<string>();
    }

    public async Task<IReadOnlyDictionary<string, ModelInfo>> GetModelInfosAsync(CancellationToken cancellationToken = default)
    {
        var state = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false);
        return state?.ModelInfos ?? new Dictionary<string, ModelInfo>();
    }

    public async Task<string?> GetUpstreamApiBaseUrlAsync(CancellationToken cancellationToken = default)
    {
        var state = await _store.LoadAsync(ProviderName, cancellationToken).ConfigureAwait(false);
        return state?.UpstreamApiBaseUrl;
    }

    public async Task PrepareUpstreamRequestAsync(HttpRequestMessage request, CancellationToken cancellationToken = default)
    {
        var token = await GetAccessTokenAsync(cancellationToken).ConfigureAwait(false);
        request.Headers.Authorization = new System.Net.Http.Headers.AuthenticationHeaderValue("Bearer", token);
        CopilotHeaders.Apply(request);
        request.Headers.TryAddWithoutValidation("OpenAI-Intent", "conversation-panel");
        // Copilot rejects image content parts unless the client opts in to vision requests.
        request.Headers.TryAddWithoutValidation("Copilot-Vision-Request", "true");
    }

    private static IReadOnlyList<string> ParseSelection(string input, IReadOnlyList<CopilotModelsClient.ModelEntry> models)
    {
        if (string.IsNullOrWhiteSpace(input))
        {
            throw new FormatException("Empty selection.");
        }

        if (input.Trim() == "*")
        {
            return models.Select(m => m.Id).ToList();
        }

        var parts = input.Split(new[] { ',', ' ' }, StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
        var ids = new List<string>(parts.Length);
        foreach (var part in parts)
        {
            if (!int.TryParse(part, out var idx))
            {
                throw new FormatException($"'{part}' is not a number.");
            }
            if (idx < 1 || idx > models.Count)
            {
                throw new FormatException($"Index {idx} is out of range (1..{models.Count}).");
            }
            var id = models[idx - 1].Id;
            if (!ids.Contains(id))
            {
                ids.Add(id);
            }
        }
        return ids;
    }

    private static void TryOpenBrowser(string url)
    {
        try
        {
            Process.Start(new ProcessStartInfo
            {
                FileName = url,
                UseShellExecute = true
            });
        }
        catch
        {
            // Best-effort only.
        }
    }

    // ----------------------------------------------------------------------
    // Structured logging (source-generated)
    // ----------------------------------------------------------------------

    [LoggerMessage(
        Level = LogLevel.Information,
        Message = "Refreshing Copilot bearer token.")]
    private static partial void LogRefreshingBearerToken(ILogger logger);
}
