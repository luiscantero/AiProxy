namespace AiProxy.Pipeline;

/// <summary>What the desktop UI shows: the models of every connected provider.</summary>
public sealed record ModelSelectionState(bool AutoReplace, IReadOnlyList<ProviderSelection> Providers);

/// <param name="Name">Provider id.</param>
/// <param name="Error">Why the model list could not be read, or null.</param>
/// <param name="Models">Everything on offer, plus selected models that are not.</param>
/// <param name="Replacements">Retired ids and the model answering for each.</param>
public sealed record ProviderSelection(
    string Name,
    string? Error,
    IReadOnlyList<SelectableModel> Models,
    IReadOnlyList<ModelReplacement> Replacements);

/// <param name="Id">Model id.</param>
/// <param name="Name">Display name, when the provider reports one.</param>
/// <param name="ContextWindow">Context window in tokens, when known.</param>
/// <param name="Selected">Whether the proxy publishes it.</param>
/// <param name="Retired">Selected, but gone from the provider's list: the user has to choose.</param>
public sealed record SelectableModel(string Id, string? Name, int? ContextWindow, bool Selected, bool Retired);

public sealed record ModelReplacement(string From, string To);

/// <summary>A selection change that cannot be made; the message is meant for the user.</summary>
public sealed class ModelSelectionException(string message) : Exception(message);
