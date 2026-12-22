using System.Net.Http.Headers;
using AiProxy.Storage;

namespace AiProxy.Auth;

public interface IAuthProvider
{
    string Name { get; }

    Task RunConnectAsync(CancellationToken cancellationToken = default);

    /// <summary>
    /// Re-runs only the model-selection step against the upstream using the existing
    /// stored auth state, without repeating the connect/login flow.
    /// Throws InvalidOperationException if the provider is not connected yet.
    /// </summary>
    Task RunSelectModelsAsync(CancellationToken cancellationToken = default);

    /// <summary>
    /// Removes any persisted auth state for this provider.
    /// Returns true if state existed and was removed; false if there was nothing to log out from.
    /// </summary>
    Task<bool> LogoutAsync(CancellationToken cancellationToken = default);

    /// <summary>
    /// Returns a fresh upstream access token, refreshing if needed.
    /// Throws InvalidOperationException if no auth state exists.
    /// </summary>
    Task<string> GetAccessTokenAsync(CancellationToken cancellationToken = default);

    /// <summary>
    /// Returns the persisted models the user selected during connect, or empty if no state.
    /// </summary>
    Task<IReadOnlyList<string>> GetSelectedModelsAsync(CancellationToken cancellationToken = default);

    /// <summary>
    /// Returns metadata about the persisted models (context window, family, ...) keyed by id.
    /// May be empty if no auth state has been established yet.
    /// </summary>
    Task<IReadOnlyDictionary<string, ModelInfo>> GetModelInfosAsync(CancellationToken cancellationToken = default);

    /// <summary>
    /// Reads the models the upstream offers right now. Null when the provider is not connected.
    /// </summary>
    Task<ModelCatalog?> FetchCatalogAsync(CancellationToken cancellationToken = default) =>
        Task.FromResult<ModelCatalog?>(null);

    /// <summary>
    /// Returns retired model ids mapped to the selected model that replaced each of them.
    /// </summary>
    Task<IReadOnlyDictionary<string, string>> GetReplacementsAsync(CancellationToken cancellationToken = default) =>
        Task.FromResult<IReadOnlyDictionary<string, string>>(new Dictionary<string, string>());

    /// <summary>
    /// Changes the stored model selection, serialized with the provider's own writes (such as a
    /// token refresh) so neither overwrites the other. Nothing is written when
    /// <paramref name="update"/> returns the state it was given.
    /// </summary>
    Task UpdateModelsAsync(Func<AuthState, AuthState> update, CancellationToken cancellationToken = default) =>
        throw new NotSupportedException($"Provider '{Name}' does not store a model selection.");

    /// <summary>
    /// Returns the upstream API base URL for this provider (e.g. the Copilot endpoints.api).
    /// May return null if no auth state has been established yet.
    /// </summary>
    Task<string?> GetUpstreamApiBaseUrlAsync(CancellationToken cancellationToken = default);

    /// <summary>
    /// Applies provider-specific authentication and headers to an outgoing upstream
    /// <c>/chat/completions</c> request. The default implementation sets a
    /// <c>Bearer</c> Authorization header from <see cref="GetAccessTokenAsync"/>; providers
    /// that need a different scheme or extra headers (e.g. GitHub Copilot's editor headers)
    /// override this. This is the single seam the terminal invoker uses, so adding a new
    /// provider never requires touching the invoker.
    /// </summary>
    async Task PrepareUpstreamRequestAsync(HttpRequestMessage request, CancellationToken cancellationToken = default)
    {
        var token = await GetAccessTokenAsync(cancellationToken).ConfigureAwait(false);
        request.Headers.Authorization = new AuthenticationHeaderValue("Bearer", token);
    }
}
