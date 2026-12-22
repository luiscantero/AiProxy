using Microsoft.Extensions.Options;

namespace AiProxy.Pipeline.Middlewares;

/// <summary>
/// When the upstream rejects a model because it was retired, re-sends the request to the newest
/// model of the same line and makes that swap permanent (see <see cref="ModelReplacementService"/>).
///
/// <para>
/// Runs innermost, inside <see cref="ModelFallbackMiddleware"/>: when a line has no successor the
/// original error continues outwards, and fallback picks one of the other selected models for the
/// request.
/// </para>
/// </summary>
public sealed class ModelRetirementMiddleware : IChatMiddleware, IMiddlewareInfo
{
    private readonly IOptions<AiProxyOptions> _options;
    private readonly ModelReplacementService _replacements;

    public ModelRetirementMiddleware(IOptions<AiProxyOptions> options, ModelReplacementService replacements)
    {
        _options = options;
        _replacements = replacements;
    }

    public string Name => "ModelReplacement";

    public bool IsEnabled => _options.Value.ModelReplacement.Enabled;

    public string Description =>
        "Replaces a model the provider has retired with the newest version of the same model line, " +
        "and keeps accepting the old name. If the line has ended, the request goes to another " +
        "selected model.";

    public async Task InvokeAsync(ChatPipelineContext context, ChatMiddlewareDelegate next)
    {
        try
        {
            await next(context).ConfigureAwait(false);
            return;
        }
        catch (UpstreamException ex) when (IsEnabled && RetiredModelError.Matches(ex))
        {
            var successor = await _replacements
                .ReplaceRetiredAsync(context.Provider, context.Model, context.CancellationToken)
                .ConfigureAwait(false);
            if (successor is null)
            {
                throw;
            }

            var infos = await context.Provider.GetModelInfosAsync(context.CancellationToken).ConfigureAwait(false);
            ReasoningEffort.DropUnsupported(
                context.UpstreamRequest,
                infos.GetValueOrDefault(context.Model),
                infos.GetValueOrDefault(successor));

            context.Model = successor;
            context.UpstreamRequest["model"] = successor;
        }

        await next(context).ConfigureAwait(false);
    }
}
