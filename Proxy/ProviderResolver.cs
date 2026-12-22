using AiProxy.Auth;
using AiProxy.Pipeline;

namespace AiProxy.Proxy;

/// <summary>
/// Routes requests across all registered <see cref="IAuthProvider"/>s by the model id they
/// expose. This is the single place that knows how to pick a provider, so the HTTP endpoints
/// stay provider-agnostic and new providers light up automatically once registered.
/// </summary>
public static class ProviderResolver
{
    /// <summary>A provider paired with the models it currently exposes.</summary>
    public readonly record struct ProviderModels(IAuthProvider Provider, IReadOnlyList<string> Models);

    /// <summary>
    /// Returns the first provider that exposes <paramref name="model"/>, or null if none do.
    /// First-match wins on id collisions across providers.
    /// </summary>
    public static async Task<IAuthProvider?> ResolveForModelAsync(
        IEnumerable<IAuthProvider> providers,
        string model,
        CancellationToken cancellationToken)
    {
        foreach (var provider in providers)
        {
            var models = await provider.GetSelectedModelsAsync(cancellationToken).ConfigureAwait(false);
            if (models.Contains(model))
            {
                return provider;
            }
        }
        return null;
    }

    /// <summary>
    /// Returns every provider that currently exposes at least one model, with its model list.
    /// Used to aggregate the model catalog across all providers.
    /// </summary>
    public static async Task<IReadOnlyList<ProviderModels>> ListAllAsync(
        IEnumerable<IAuthProvider> providers,
        CancellationToken cancellationToken)
    {
        var result = new List<ProviderModels>();
        foreach (var provider in providers)
        {
            var models = await provider.GetSelectedModelsAsync(cancellationToken).ConfigureAwait(false);
            if (models.Count > 0)
            {
                result.Add(new ProviderModels(provider, models));
            }
        }
        return result;
    }

    /// <summary>
    /// The ids to publish for a provider, each with the model that serves it: the selected models
    /// plus the retired ids they replaced. The old ids stay listed because a client may drop a
    /// model its user had picked as soon as it disappears from the list.
    /// </summary>
    public static async Task<IReadOnlyList<(string Id, string Model)>> ListPublishedAsync(
        IAuthProvider provider,
        IReadOnlyList<string> selected,
        CancellationToken cancellationToken)
    {
        var replacements = await provider.GetReplacementsAsync(cancellationToken).ConfigureAwait(false);
        return selected.Select(m => (m, m))
            .Concat(ModelReplacements.Prune(replacements, selected).Select(r => (r.Key, r.Value)))
            .ToList();
    }

    /// <summary>
    /// Finds the provider for <paramref name="model"/>, following a replacement when the id has
    /// been retired. A model that is actually selected anywhere wins over a replaced one.
    /// </summary>
    private static async Task<(IAuthProvider Provider, string Model)?> ResolveCurrentAsync(
        IEnumerable<IAuthProvider> providers,
        string model,
        CancellationToken cancellationToken)
    {
        var owner = await ResolveForModelAsync(providers, model, cancellationToken).ConfigureAwait(false);
        if (owner is not null)
        {
            return (owner, model);
        }

        foreach (var provider in providers)
        {
            var replacement = await ModelReplacementService
                .FindReplacementAsync(provider, model, cancellationToken).ConfigureAwait(false);
            if (replacement is not null)
            {
                return (provider, replacement);
            }
        }

        return null;
    }

    /// <summary>A resolved request: the owning provider, the real model id, and the effort asked for.</summary>
    public readonly record struct ResolvedModel(IAuthProvider Provider, string Model, string? ReasoningEffort);

    /// <summary>
    /// Resolves a client-requested model id, which may carry a <c>:&lt;effort&gt;</c> suffix this
    /// proxy publishes on the model's behalf (see <see cref="Pipeline.ReasoningEffort"/>).
    /// Real ids win outright, so a model whose own id contains a colon is never truncated.
    /// Retired ids resolve to their replacement. Returns null when nothing exposes the model.
    /// </summary>
    public static async Task<ResolvedModel?> ResolveRequestedAsync(
        IEnumerable<IAuthProvider> providers,
        string requestedId,
        ReasoningEffortOptions efforts,
        CancellationToken cancellationToken)
    {
        if (await ResolveCurrentAsync(providers, requestedId, cancellationToken).ConfigureAwait(false) is { } exact)
        {
            return new ResolvedModel(exact.Provider, exact.Model, null);
        }

        if (!efforts.Enabled || !Pipeline.ReasoningEffort.TrySplit(requestedId, out var name, out var suffix))
        {
            return null;
        }

        if (await ResolveCurrentAsync(providers, name, cancellationToken).ConfigureAwait(false) is not { } match)
        {
            return null;
        }

        var (provider, model) = match;
        var infos = await provider.GetModelInfosAsync(cancellationToken).ConfigureAwait(false);
        infos.TryGetValue(model, out var info);

        var level = Pipeline.ReasoningEffort.MatchLevel(info, suffix, efforts);

        // A replacement may not offer the level the old model had; its default beats an error.
        return level is null && model == name ? null : new ResolvedModel(provider, model, level);
    }
}
