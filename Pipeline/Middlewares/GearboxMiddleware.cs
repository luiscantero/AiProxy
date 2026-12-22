using AiProxy.Auth;
using AiProxy.Proxy;
using Microsoft.Extensions.Logging;
using Microsoft.Extensions.Options;

namespace AiProxy.Pipeline.Middlewares;

/// <summary>
/// Gearbox ("model shift") middleware: a manual transmission for model routing. Each gear position
/// configured under <see cref="GearboxOptions.Gears"/> is bound to a model; the user shifts between
/// them from the <c>/gearbox</c> web UI, and this middleware re-routes every incoming chat request
/// to whichever model is currently in gear — regardless of the model the client asked for.
///
/// <para>
/// When the shifter is in <b>Neutral</b> (the default), or the engaged gear has no model, the
/// request is passed through untouched so the client's own model choice is honored. When a gear
/// with a model is engaged, the request's model is swapped and the owning provider is re-resolved
/// exactly like a directly-requested model — so a gear can point at a model on any connected
/// provider.
/// </para>
///
/// It runs near the top of the pipeline (just after logging) so the chosen model flows through the
/// remaining transforms. It is <b>fail-open</b>: if the engaged gear maps to a model no connected
/// provider exposes, the request is left on its original model rather than failing.
/// </summary>
public sealed partial class GearboxMiddleware : IChatMiddleware, IStartupModelValidator, IMiddlewareInfo
{
    private readonly IOptions<AiProxyOptions> _options;
    private readonly GearboxState _state;
    private readonly IEnumerable<IAuthProvider> _providers;
    private readonly ILogger<GearboxMiddleware> _logger;
    private bool _gearsAreAutomatic;

    public GearboxMiddleware(
        IOptions<AiProxyOptions> options,
        GearboxState state,
        IEnumerable<IAuthProvider> providers,
        ILogger<GearboxMiddleware> logger)
    {
        _options = options;
        _state = state;
        _providers = providers;
        _logger = logger;
    }

    public string Name => "Gearbox";

    public bool IsEnabled => _options.Value.Gearbox.Enabled;

    public string Description =>
        "Forces every request onto the model of the gear currently engaged, whatever model the " +
        $"client asked for. Shift gears at {_options.Value.ListenUrl.TrimEnd('/')}/gearbox; " +
        "Neutral (N) passes requests through untouched. " +
        (_options.Value.Gearbox.Gears.Count == 0
            ? $"Up to {_options.Value.Gearbox.MaxAutoGears} gears are built automatically from the " +
              "connected models, ordered by ModelPriorityHighToLow when one is configured."
            : $"{_options.Value.Gearbox.Gears.Count} gear(s) available.");

    /// <summary>
    /// Builds the shifter when no gears were configured, then checks every gear with a model
    /// against the models exposed by connected providers. A gear pointing at a model nothing
    /// exposes is <b>removed from the shifter</b> rather than switching the whole gearbox off, so
    /// one retired model id costs you one gear instead of the feature; the removed gears are still
    /// reported for a startup warning. Gearbox only disables itself when no gear with a model is
    /// left. Finally the gear engaged at startup (and the model it routes to) is logged so the
    /// active selection is visible from the very first line.
    /// </summary>
    public IReadOnlyList<string> ValidateModels(IReadOnlyList<ProviderResolver.ProviderModels> providerModels)
    {
        var gearbox = _options.Value.Gearbox;
        if (!gearbox.Enabled)
        {
            return Array.Empty<string>();
        }

        if (gearbox.Gears.Count == 0)
        {
            // Nothing configured: derive the shifter from what is actually connected. Auto gears
            // are built from the live catalog, so they can never reference a stale model id and
            // the loop below has nothing to prune.
            _gearsAreAutomatic = true;
            gearbox.Gears = BuildAutoGears(gearbox, _options.Value.ModelPriorityHighToLow, providerModels);
            LogAutoGears(_logger, gearbox.Gears.Count);
        }

        var available = new HashSet<string>(
            providerModels.SelectMany(pm => pm.Models), StringComparer.OrdinalIgnoreCase);

        var unknown = new List<string>();

        // Walk backwards so removing a gear does not shift the indices still to be checked.
        for (var i = gearbox.Gears.Count - 1; i >= 0; i--)
        {
            var gear = gearbox.Gears[i];
            if (string.IsNullOrWhiteSpace(gear.Model) || available.Contains(gear.Model))
            {
                // Pass-through gear, or one that resolves: nothing to do.
                continue;
            }

            var label = string.IsNullOrWhiteSpace(gear.Label) ? gear.Position : gear.Label;
            unknown.Add($"'{gear.Position}' ({label}) -> {gear.Model}");
            gearbox.Gears.RemoveAt(i);

            if (string.Equals(gear.Position, _state.Selected, StringComparison.OrdinalIgnoreCase))
            {
                // The gear we were about to start in just disappeared; coast in Neutral instead of
                // reporting a position the shifter no longer has.
                _state.Selected = GearboxState.Neutral;
            }
        }

        // Report in configuration order rather than the reverse order they were removed in.
        unknown.Reverse();
        var problems = unknown.Count == 0
            ? Array.Empty<string>()
            : new[] { $"Gearbox gears: {string.Join(", ", unknown)} (removed from the shifter)" };

        if (!gearbox.Gears.Any(g => !string.IsNullOrWhiteSpace(g.Model)))
        {
            // Nothing left to shift into: either every gear was pruned, or there was no connected
            // model to build one from. An empty shifter is worse than an honest "disabled".
            gearbox.Enabled = false;
            return problems;
        }

        LogStartupSelection(_logger, DescribeSelection(gearbox, _state));
        return problems;
    }

    /// <summary>
    /// Lays automatic gears out again after the selected models changed. The engaged model stays
    /// engaged even if its gear moved; if it is gone, the shifter returns to Neutral. Configured
    /// gears are left alone.
    /// </summary>
    public void RebuildAutoGears(IReadOnlyList<ProviderResolver.ProviderModels> providerModels)
    {
        var gearbox = _options.Value.Gearbox;
        if (!gearbox.Enabled || !_gearsAreAutomatic)
        {
            return;
        }

        var engaged = gearbox.Gears.FirstOrDefault(
            g => string.Equals(g.Position, _state.Selected, StringComparison.OrdinalIgnoreCase))?.Model;
        var gears = BuildAutoGears(gearbox, _options.Value.ModelPriorityHighToLow, providerModels);

        // Neutral in between, so no request sees the old position on the new layout.
        _state.Selected = GearboxState.Neutral;
        gearbox.Gears = gears;
        _state.Selected = gears.FirstOrDefault(g => g.Model == engaged)?.Position ?? GearboxState.Neutral;
    }

    /// <summary>
    /// Builds one gear per connected model at positions "1".."N" (capped by
    /// <see cref="GearboxOptions.MaxAutoGears"/>). Each gear gets a short label derived from its
    /// model id (see <see cref="ModelPriority.DeriveLabel"/>) so the shifter stays readable; the
    /// full model id is still shown in the readout and the button tooltip.
    ///
    /// <para>
    /// With an <see cref="AiProxyOptions.ModelPriorityHighToLow"/> configured the shifter is laid
    /// out like a real gearbox: the cap keeps the strongest models, and they are then flipped so
    /// gear 1 is the cheapest and the top gear the most powerful. Without one there is no notion
    /// of "cheapest", so the connected order is used as-is.
    /// </para>
    /// </summary>
    private static List<GearOptions> BuildAutoGears(
        GearboxOptions gearbox,
        IReadOnlyList<string> priority,
        IReadOnlyList<ProviderResolver.ProviderModels> providerModels)
    {
        var connected = providerModels
            .SelectMany(pm => pm.Models)
            .Distinct(StringComparer.OrdinalIgnoreCase)
            .ToList();

        var cap = Math.Max(0, gearbox.MaxAutoGears);
        var models = priority.Count == 0
            ? connected.Take(cap)
            : ModelPriority.Order(priority, connected).Take(cap).Reverse();

        return models
            .Select((model, index) => new GearOptions
            {
                Position = (index + 1).ToString(),
                Label = ModelPriority.DeriveLabel(model),
                Model = model
            })
            .ToList();
    }

    /// <summary>
    /// Renders the engaged gear as "[position] label -> model", or a Neutral pass-through note.
    /// Shared by the startup log and the gear-change log served by the /gearbox endpoint.
    /// </summary>
    public static string DescribeSelection(GearboxOptions gearbox, GearboxState state)
    {
        if (state.IsNeutral)
        {
            return "Neutral (N) - requests keep the model the client asked for";
        }

        var selected = state.Selected;
        var gear = gearbox.Gears.FirstOrDefault(
            g => string.Equals(g.Position, selected, StringComparison.OrdinalIgnoreCase));

        if (gear is null)
        {
            return $"[{selected}] (unknown gear) - requests keep the model the client asked for";
        }

        var label = string.IsNullOrWhiteSpace(gear.Label) ? gear.Position : gear.Label;
        return string.IsNullOrWhiteSpace(gear.Model)
            ? $"[{gear.Position}] {label} - pass-through, requests keep the model the client asked for"
            : $"[{gear.Position}] {label} -> {gear.Model}";
    }

    public async Task InvokeAsync(ChatPipelineContext context, ChatMiddlewareDelegate next)
    {
        var gearbox = _options.Value.Gearbox;
        if (!gearbox.Enabled || _state.IsNeutral)
        {
            // Disabled or in Neutral: honor the client's model choice.
            await next(context).ConfigureAwait(false);
            return;
        }

        var selected = _state.Selected;
        var gear = gearbox.Gears.FirstOrDefault(
            g => string.Equals(g.Position, selected, StringComparison.OrdinalIgnoreCase));

        if (gear is null || string.IsNullOrWhiteSpace(gear.Model))
        {
            // Unknown gear or a pass-through gear (no model): leave the request as-is.
            await next(context).ConfigureAwait(false);
            return;
        }

        if (string.Equals(gear.Model, context.Model, StringComparison.OrdinalIgnoreCase))
        {
            // Already on the engaged model; nothing to swap.
            await next(context).ConfigureAwait(false);
            return;
        }

        var provider = await ProviderResolver
            .ResolveForModelAsync(_providers, gear.Model, context.CancellationToken)
            .ConfigureAwait(false);

        if (provider is null)
        {
            LogGearModelUnavailable(context.Logger, selected, gear.Model, context.Model);
            await next(context).ConfigureAwait(false);
            return;
        }

        LogShifting(context.Logger, selected, context.Model, gear.Model);

        context.Provider = provider;
        context.Model = gear.Model;
        context.UpstreamRequest["model"] = gear.Model;

        await next(context).ConfigureAwait(false);
    }

    // ----------------------------------------------------------------------
    // Structured logging (source-generated)
    // ----------------------------------------------------------------------

    [LoggerMessage(
        Level = LogLevel.Warning,
        Message = "Gearbox gear [{Gear}] maps to model {Model}, which no connected provider exposes; " +
                  "leaving the request on {Original}.")]
    private static partial void LogGearModelUnavailable(ILogger logger, string gear, string model, string original);

    [LoggerMessage(
        Level = LogLevel.Information,
        Message = "Gearbox [{Gear}] shifting request from {Original} to {Model}.")]
    private static partial void LogShifting(ILogger logger, string gear, string original, string model);

    [LoggerMessage(
        Level = LogLevel.Information,
        Message = "Gearbox enabled; engaged gear: {Selection}.")]
    private static partial void LogStartupSelection(ILogger logger, string selection);

    [LoggerMessage(
        Level = LogLevel.Information,
        Message = "Gearbox has no configured gears; built {Count} gear(s) from the connected models.")]
    private static partial void LogAutoGears(ILogger logger, int count);
}
