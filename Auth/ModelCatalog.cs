using AiProxy.Storage;

namespace AiProxy.Auth;

/// <summary>
/// What an upstream offers right now, as opposed to what was selected at connect time.
/// </summary>
/// <param name="Models">Models this proxy can drive, with their metadata, keyed by id.</param>
/// <param name="ListedIds">
/// Every id the upstream lists, including ones this proxy filters out (hidden from the picker,
/// not chat-capable, ...). A hidden model may well keep working, so only an id missing from this
/// wider set is treated as retired before a request has actually failed.
/// </param>
public sealed record ModelCatalog(
    IReadOnlyDictionary<string, ModelInfo> Models,
    IReadOnlySet<string> ListedIds);
