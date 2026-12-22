using System.Collections.Concurrent;
using System.Text.Json;
using AiProxy.Auth;
using AiProxy.Proxy;
using AiProxy.Storage;
using Microsoft.Extensions.Logging;
using Microsoft.Extensions.Options;

namespace AiProxy.Pipeline;

/// <summary>
/// Keeps the selected models alive when upstreams retire them: it reads the live model catalogs,
/// swaps a retired model for its <see cref="ModelSuccessor"/>, and remembers the swap so clients
/// can keep using the old id.
/// </summary>
public sealed partial class ModelReplacementService
{
    /// <summary>
    /// How old a catalog may be when a request has just failed. Short enough to notice a model
    /// that vanished moments ago, long enough that a burst of failures reads the catalog once.
    /// </summary>
    private static readonly TimeSpan FailureCatalogAge = TimeSpan.FromSeconds(30);

    private readonly IOptions<AiProxyOptions> _options;
    private readonly IEnumerable<IAuthProvider> _providers;
    private readonly ILogger<ModelReplacementService> _logger;
    private readonly ConcurrentDictionary<string, CatalogSnapshot> _snapshots = new(StringComparer.OrdinalIgnoreCase);
    private readonly SemaphoreSlim _gate = new(1, 1);

    public ModelReplacementService(
        IOptions<AiProxyOptions> options,
        IEnumerable<IAuthProvider> providers,
        ILogger<ModelReplacementService> logger)
    {
        _options = options;
        _providers = providers;
        _logger = logger;
    }

    /// <summary>The last catalog read from a provider, plus the error if the latest read failed.</summary>
    public sealed record CatalogSnapshot(ModelCatalog? Catalog, string? Error, DateTimeOffset FetchedAt);

    /// <summary>
    /// Raised after the selected models changed, with the new selection of every provider.
    /// </summary>
    public event Action<IReadOnlyList<ProviderResolver.ProviderModels>>? SelectionChanged;

    /// <summary>
    /// Re-reads every connected provider's catalog, refreshes the stored model metadata, and
    /// replaces selected models the upstream no longer lists.
    /// </summary>
    public async Task RefreshAllAsync(CancellationToken cancellationToken)
    {
        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            foreach (var provider in _providers)
            {
                await RefreshAsync(provider, cancellationToken).ConfigureAwait(false);
            }
        }
        finally
        {
            _gate.Release();
        }
    }

    /// <summary>
    /// Called when the upstream rejected <paramref name="model"/> as unknown. Returns the model to
    /// use instead, or null when the catalog still lists the model (so it is not retired, just
    /// refused) or its line has no successor.
    /// </summary>
    public async Task<string?> ReplaceRetiredAsync(
        IAuthProvider provider, string model, CancellationToken cancellationToken)
    {
        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            // A parallel request may have replaced it while this one was waiting.
            var known = await FindReplacementAsync(provider, model, cancellationToken).ConfigureAwait(false);
            if (known is not null)
            {
                return known;
            }

            var catalog = (await GetSnapshotAsync(provider, FailureCatalogAge, cancellationToken).ConfigureAwait(false)).Catalog;
            if (catalog is null)
            {
                return null;
            }

            if (catalog.Models.ContainsKey(model))
            {
                LogStillListed(_logger, model, provider.Name);
                return null;
            }

            var successor = ModelSuccessor.Find(model, catalog.Models.Keys);
            if (successor is null)
            {
                LogNoSuccessor(_logger, model, provider.Name);
                return null;
            }

            await SaveAsync(provider, catalog, [(model, successor)], cancellationToken).ConfigureAwait(false);
            return successor;
        }
        finally
        {
            _gate.Release();
        }
    }

    /// <summary>
    /// The model now standing in for <paramref name="model"/> on this provider, or null when it
    /// was never replaced or its replacement is no longer selected.
    /// </summary>
    public static async Task<string?> FindReplacementAsync(
        IAuthProvider provider, string model, CancellationToken cancellationToken)
    {
        var replacements = await provider.GetReplacementsAsync(cancellationToken).ConfigureAwait(false);
        if (!replacements.TryGetValue(model, out var target))
        {
            return null;
        }

        var selected = await provider.GetSelectedModelsAsync(cancellationToken).ConfigureAwait(false);
        return selected.Contains(target) ? target : null;
    }

    /// <summary>
    /// Points model ids in the configuration (gears, fallback chains, exclusions, Caveman) at the
    /// replacements made in earlier runs, so they are not reported as unknown at startup.
    /// </summary>
    public async Task ApplySavedReplacementsAsync(CancellationToken cancellationToken)
    {
        foreach (var provider in _providers)
        {
            var replacements = await provider.GetReplacementsAsync(cancellationToken).ConfigureAwait(false);
            foreach (var (from, to) in replacements)
            {
                await ApplyToConfigurationAsync(provider, from, to, cancellationToken).ConfigureAwait(false);
            }
        }
    }

    /// <summary>Describes the models of every connected provider, reading a catalog only if it never was.</summary>
    public async Task<ModelSelectionState> GetStateAsync(CancellationToken cancellationToken)
    {
        var result = new List<ProviderSelection>();
        foreach (var provider in _providers)
        {
            if (!_snapshots.TryGetValue(provider.Name, out var snapshot))
            {
                await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
                try
                {
                    snapshot = await GetSnapshotAsync(provider, TimeSpan.MaxValue, cancellationToken).ConfigureAwait(false);
                }
                finally
                {
                    _gate.Release();
                }
            }

            var selected = await provider.GetSelectedModelsAsync(cancellationToken).ConfigureAwait(false);
            if (selected.Count == 0 && snapshot.Catalog is null)
            {
                // Configured but never connected.
                continue;
            }

            var known = await provider.GetModelInfosAsync(cancellationToken).ConfigureAwait(false);
            var replacements = await provider.GetReplacementsAsync(cancellationToken).ConfigureAwait(false);
            var available = snapshot.Catalog?.Models ?? new Dictionary<string, ModelInfo>();

            var models = selected.Concat(available.Keys.Except(selected).Order(StringComparer.OrdinalIgnoreCase))
                .Select(id =>
                {
                    var info = available.GetValueOrDefault(id) ?? known.GetValueOrDefault(id);
                    return new SelectableModel(
                        id,
                        info?.Name,
                        info?.MaxContextWindowTokens,
                        selected.Contains(id),
                        IsRetired(id, known, snapshot.Catalog));
                })
                .ToList();

            result.Add(new ProviderSelection(
                provider.Name,
                snapshot.Error,
                models,
                ModelReplacements.Prune(replacements, selected)
                    .Select(r => new ModelReplacement(r.Key, r.Value))
                    .OrderBy(r => r.From, StringComparer.OrdinalIgnoreCase)
                    .ToList()));
        }

        return new ModelSelectionState(_options.Value.ModelReplacement.Enabled, result);
    }

    /// <summary>Adds a model to the selection or removes it.</summary>
    public Task SelectAsync(string providerName, string model, bool selected, CancellationToken cancellationToken) =>
        ChangeSelectionAsync(providerName, (state, catalog) =>
        {
            if (!selected)
            {
                var remaining = state.SelectedModels.Where(m => m != model).ToList();
                if (remaining.Count == 0)
                {
                    throw new ModelSelectionException("At least one model has to stay selected.");
                }

                return state with
                {
                    SelectedModels = remaining,
                    Replacements = ModelReplacements.Prune(state.Replacements, remaining)
                };
            }

            RequireAvailable(catalog, model);
            var added = state.SelectedModels.Append(model).Distinct().ToList();
            return state with
            {
                SelectedModels = added,
                Replacements = ModelReplacements.Prune(state.Replacements, added)
            };
        }, cancellationToken);

    /// <summary>
    /// Lets <paramref name="to"/> answer for <paramref name="from"/>, which is either a selected
    /// model or an id that was replaced before.
    /// </summary>
    public async Task ReplaceAsync(string providerName, string from, string to, CancellationToken cancellationToken)
    {
        var provider = await ChangeSelectionAsync(providerName, (state, catalog) =>
        {
            RequireAvailable(catalog, to);
            if (from == to || (!state.SelectedModels.Contains(from) && !state.Replacements.ContainsKey(from)))
            {
                throw new ModelSelectionException($"'{from}' cannot be replaced with '{to}'.");
            }

            return ModelReplacements.Replace(state, from, to);
        }, cancellationToken, (from, to)).ConfigureAwait(false);

        LogReplacedByUser(_logger, from, provider.Name, to);
    }

    /// <summary>Stops accepting an id that was replaced.</summary>
    public Task ForgetAsync(string providerName, string from, CancellationToken cancellationToken) =>
        ChangeSelectionAsync(providerName, (state, _) => state with
        {
            Replacements = state.Replacements.Where(r => r.Key != from).ToDictionary(r => r.Key, r => r.Value)
        }, cancellationToken);

    private async Task<IAuthProvider> ChangeSelectionAsync(
        string providerName,
        Func<AuthState, ModelCatalog?, AuthState> change,
        CancellationToken cancellationToken,
        (string From, string To)? replacement = null)
    {
        var provider = _providers.FirstOrDefault(
            p => string.Equals(p.Name, providerName, StringComparison.OrdinalIgnoreCase))
            ?? throw new ModelSelectionException($"Unknown provider '{providerName}'.");

        await _gate.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            var catalog = (await GetSnapshotAsync(provider, TimeSpan.MaxValue, cancellationToken).ConfigureAwait(false)).Catalog;
            await provider.UpdateModelsAsync(state =>
            {
                var changed = change(state, catalog);
                return catalog is null ? changed : ModelReplacements.WithCatalog(changed, catalog);
            }, cancellationToken).ConfigureAwait(false);

            if (replacement is var (from, to))
            {
                await ApplyToConfigurationAsync(provider, from, to, cancellationToken).ConfigureAwait(false);
            }

            await NotifySelectionChangedAsync(cancellationToken).ConfigureAwait(false);
        }
        finally
        {
            _gate.Release();
        }

        return provider;
    }

    private static void RequireAvailable(ModelCatalog? catalog, string model)
    {
        if (catalog?.Models.ContainsKey(model) != true)
        {
            throw new ModelSelectionException($"The provider does not offer '{model}'.");
        }
    }

    /// <summary>
    /// Only a model the upstream used to list can have been retired. Some upstreams serve ids they
    /// never list (custom deployments), and those must be left alone.
    /// </summary>
    private static bool IsRetired(string model, IReadOnlyDictionary<string, ModelInfo> known, ModelCatalog? catalog) =>
        catalog is not null && known.ContainsKey(model) && !catalog.ListedIds.Contains(model);

    private async Task NotifySelectionChangedAsync(CancellationToken cancellationToken)
    {
        if (SelectionChanged is { } handler)
        {
            handler(await ProviderResolver.ListAllAsync(_providers, cancellationToken).ConfigureAwait(false));
        }
    }

    private async Task RefreshAsync(IAuthProvider provider, CancellationToken cancellationToken)
    {
        var selected = await provider.GetSelectedModelsAsync(cancellationToken).ConfigureAwait(false);
        if (selected.Count == 0)
        {
            return;
        }

        var snapshot = await GetSnapshotAsync(provider, TimeSpan.Zero, cancellationToken).ConfigureAwait(false);
        if (snapshot.Error is not null || snapshot.Catalog is not { } catalog)
        {
            return;
        }

        var replacements = new List<(string From, string To)>();
        if (_options.Value.ModelReplacement.Enabled)
        {
            var known = await provider.GetModelInfosAsync(cancellationToken).ConfigureAwait(false);
            foreach (var model in selected.Where(m => IsRetired(m, known, catalog)))
            {
                if (ModelSuccessor.Find(model, catalog.Models.Keys) is { } successor)
                {
                    replacements.Add((model, successor));
                }
                else
                {
                    LogNoSuccessor(_logger, model, provider.Name);
                }
            }
        }

        await SaveAsync(provider, catalog, replacements, cancellationToken).ConfigureAwait(false);
    }

    /// <summary>Returns the provider's catalog, reading it again when it is older than <paramref name="maxAge"/>.</summary>
    private async Task<CatalogSnapshot> GetSnapshotAsync(
        IAuthProvider provider, TimeSpan maxAge, CancellationToken cancellationToken)
    {
        _snapshots.TryGetValue(provider.Name, out var previous);
        if (previous is not null && DateTimeOffset.UtcNow - previous.FetchedAt < maxAge)
        {
            return previous;
        }

        CatalogSnapshot snapshot;
        try
        {
            var catalog = await provider.FetchCatalogAsync(cancellationToken).ConfigureAwait(false);

            // An empty list is a hiccup, not every model being retired at once.
            snapshot = catalog is { Models.Count: > 0 }
                ? new CatalogSnapshot(catalog, null, DateTimeOffset.UtcNow)
                : new CatalogSnapshot(previous?.Catalog, "The provider returned no models.", DateTimeOffset.UtcNow);
        }
        catch (Exception ex) when (ex is not OperationCanceledException || !cancellationToken.IsCancellationRequested)
        {
            LogCatalogFailed(_logger, provider.Name, ex.Message);
            snapshot = new CatalogSnapshot(previous?.Catalog, ex.Message, DateTimeOffset.UtcNow);
        }

        _snapshots[provider.Name] = snapshot;
        return snapshot;
    }

    private async Task SaveAsync(
        IAuthProvider provider,
        ModelCatalog catalog,
        IReadOnlyList<(string From, string To)> replacements,
        CancellationToken cancellationToken)
    {
        await provider.UpdateModelsAsync(state =>
        {
            foreach (var (from, to) in replacements)
            {
                state = ModelReplacements.Replace(state, from, to);
            }

            // State without metadata comes from configuration alone; do not persist it just to
            // cache metadata, or later edits to the configured models would be ignored.
            return replacements.Count == 0 && state.ModelInfos.Count == 0
                ? state
                : ModelReplacements.WithCatalog(state, catalog);
        }, cancellationToken).ConfigureAwait(false);

        foreach (var (from, to) in replacements)
        {
            await ApplyToConfigurationAsync(provider, from, to, cancellationToken).ConfigureAwait(false);
            LogReplaced(_logger, from, provider.Name, to);
        }

        if (replacements.Count > 0)
        {
            await NotifySelectionChangedAsync(cancellationToken).ConfigureAwait(false);
        }
    }

    private async Task ApplyToConfigurationAsync(
        IAuthProvider provider, string from, string to, CancellationToken cancellationToken)
    {
        foreach (var other in _providers)
        {
            // Another provider may still serve the same id, which keeps the reference valid.
            if ((await other.GetSelectedModelsAsync(cancellationToken).ConfigureAwait(false)).Contains(from))
            {
                return;
            }
        }

        ModelReplacements.ApplyToConfiguration(_options.Value, provider.Name, from, to);
    }

    // ----------------------------------------------------------------------
    // Structured logging (source-generated)
    // ----------------------------------------------------------------------

    [LoggerMessage(
        Level = LogLevel.Warning,
        Message = "Model {Model} is no longer offered by {Provider}; replaced it with {Successor}. " +
                  "Requests for the old name keep working.")]
    private static partial void LogReplaced(ILogger logger, string model, string provider, string successor);

    [LoggerMessage(
        Level = LogLevel.Information,
        Message = "Model {Model} of {Provider} is now answered by {Successor}.")]
    private static partial void LogReplacedByUser(ILogger logger, string model, string provider, string successor);

    [LoggerMessage(
        Level = LogLevel.Warning,
        Message = "Model {Model} is no longer offered by {Provider} and has no newer version; " +
                  "choose another one or remove it in the desktop UI or with 'AiProxy models {Provider}'.")]
    private static partial void LogNoSuccessor(ILogger logger, string model, string provider);

    [LoggerMessage(
        Level = LogLevel.Warning,
        Message = "{Provider} rejected model {Model} but still lists it, so it was not replaced. " +
                  "Your plan or organization may not allow it.")]
    private static partial void LogStillListed(ILogger logger, string model, string provider);

    [LoggerMessage(
        Level = LogLevel.Warning,
        Message = "Could not read the model list of {Provider}: {Reason}")]
    private static partial void LogCatalogFailed(ILogger logger, string provider, string reason);
}

/// <summary>The state changes behind a model replacement, kept free of I/O.</summary>
public static class ModelReplacements
{
    /// <summary>
    /// Puts <paramref name="to"/> in the place of <paramref name="from"/> and records the swap.
    /// Earlier replacements that led to <paramref name="from"/> are redirected as well, so every
    /// old id stays exactly one step away from a live model.
    /// </summary>
    public static AuthState Replace(AuthState state, string from, string to)
    {
        var selected = state.SelectedModels
            .Select(m => m == from ? to : m)
            .Append(to)
            .Distinct()
            .ToList();

        var replacements = state.Replacements.ToDictionary(
            r => r.Key, r => r.Value == from ? to : r.Value);
        replacements[from] = to;
        replacements.Remove(to);

        return state with { SelectedModels = selected, Replacements = replacements };
    }

    /// <summary>
    /// Refreshes the stored metadata. Selected models missing from the catalog keep what was known
    /// about them. Returns the same instance when nothing changed, so callers can skip the write.
    /// </summary>
    public static AuthState WithCatalog(AuthState state, ModelCatalog catalog)
    {
        var infos = new Dictionary<string, ModelInfo>(catalog.Models);
        foreach (var model in state.SelectedModels)
        {
            if (!infos.ContainsKey(model) && state.ModelInfos.TryGetValue(model, out var info))
            {
                infos[model] = info;
            }
        }

        // Compared as JSON because the records hold lists, which only compare by reference.
        return Fingerprint(infos) == Fingerprint(state.ModelInfos)
            ? state
            : state with { ModelInfos = infos };
    }

    /// <summary>
    /// The replacements that still make sense for a new selection: the stand-in is selected and
    /// the old id is not.
    /// </summary>
    public static IReadOnlyDictionary<string, string> Prune(
        IReadOnlyDictionary<string, string>? replacements, IReadOnlyList<string> selected) =>
        (replacements ?? new Dictionary<string, string>())
            .Where(r => selected.Contains(r.Value) && !selected.Contains(r.Key))
            .ToDictionary(r => r.Key, r => r.Value);

    /// <summary>
    /// Redirects configured references. Lists are replaced rather than edited because requests may
    /// be enumerating them.
    /// </summary>
    public static void ApplyToConfiguration(AiProxyOptions options, string providerName, string from, string to)
    {
        bool IsOld(string model) => string.Equals(model, from, StringComparison.OrdinalIgnoreCase);
        List<string> Swap(IEnumerable<string> models) =>
            models.Select(m => IsOld(m) ? to : m).Distinct(StringComparer.OrdinalIgnoreCase).ToList();

        foreach (var gear in options.Gearbox.Gears.Where(g => IsOld(g.Model)))
        {
            if (gear.Label == ModelPriority.DeriveLabel(from))
            {
                gear.Label = ModelPriority.DeriveLabel(to);
            }
            gear.Model = to;
        }

        options.Fallback.Exclude = Swap(options.Fallback.Exclude);
        foreach (var chain in options.Fallback.Chains)
        {
            chain.Models = Swap(chain.Models);
        }

        if (IsOld(options.Caveman.Model)
            && string.Equals(options.Caveman.Provider, providerName, StringComparison.OrdinalIgnoreCase))
        {
            options.Caveman.Model = to;
        }
    }

    private static string Fingerprint(IReadOnlyDictionary<string, ModelInfo> infos) =>
        JsonSerializer.Serialize(infos.OrderBy(i => i.Key, StringComparer.Ordinal));
}
