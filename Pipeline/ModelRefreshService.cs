using Microsoft.Extensions.Hosting;
using Microsoft.Extensions.Logging;
using Microsoft.Extensions.Options;

namespace AiProxy.Pipeline;

/// <summary>
/// Refreshes the model catalogs in the background, right after startup and then every
/// <see cref="ModelReplacementOptions.RefreshHours"/>, so most retired models are replaced before
/// a request runs into them. Startup never waits for it.
/// </summary>
public sealed partial class ModelRefreshService : BackgroundService
{
    private readonly ModelReplacementService _replacements;
    private readonly IOptions<AiProxyOptions> _options;
    private readonly ILogger<ModelRefreshService> _logger;

    public ModelRefreshService(
        ModelReplacementService replacements,
        IOptions<AiProxyOptions> options,
        ILogger<ModelRefreshService> logger)
    {
        _replacements = replacements;
        _options = options;
        _logger = logger;
    }

    protected override async Task ExecuteAsync(CancellationToken stoppingToken)
    {
        var options = _options.Value.ModelReplacement;
        if (!options.Enabled)
        {
            return;
        }

        while (true)
        {
            try
            {
                await _replacements.RefreshAllAsync(stoppingToken).ConfigureAwait(false);
            }
            catch (Exception ex) when (!stoppingToken.IsCancellationRequested)
            {
                // An unhandled exception here would stop the whole proxy.
                LogRefreshFailed(_logger, ex);
            }

            if (options.RefreshHours <= 0)
            {
                return;
            }

            await Task.Delay(TimeSpan.FromHours(options.RefreshHours), stoppingToken).ConfigureAwait(false);
        }
    }

    [LoggerMessage(Level = LogLevel.Warning, Message = "Refreshing the model lists failed.")]
    private static partial void LogRefreshFailed(ILogger logger, Exception exception);
}
