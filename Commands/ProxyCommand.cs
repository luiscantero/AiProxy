using System.Text;
using AiProxy.Auth;
using AiProxy.Auth.Copilot;
using AiProxy.Auth.OpenAiCompatible;
using AiProxy.Pipeline;
using AiProxy.Pipeline.Middlewares;
using AiProxy.Proxy;
using AiProxy.Storage;
using Microsoft.AspNetCore.Builder;
using Microsoft.Extensions.Configuration;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Hosting;
using Microsoft.Extensions.Logging;
using Microsoft.Extensions.Options;

namespace AiProxy.Commands;

public static class ProxyCommand
{
    public static async Task<int> RunAsync(string[] args, CancellationToken cancellationToken)
    {
        var builder = WebApplication.CreateBuilder(new WebApplicationOptions
        {
            Args = args,
            ContentRootPath = AppContext.BaseDirectory
        });

        ServiceRegistration.Configure(builder.Services, builder.Configuration);
        builder.Services.AddHostedService<ModelRefreshService>();

        var listenUrl = builder.Configuration["ListenUrl"] ?? "http://127.0.0.1:11434";
        builder.WebHost.UseUrls(listenUrl);

        var app = builder.Build();

        // Auth gate must run before any of our routed endpoints.
        app.UseMiddleware<ApiKeyAuthMiddleware>();

        var optionsAtBuild = app.Services.GetRequiredService<IOptions<AiProxyOptions>>().Value;

        if (optionsAtBuild.Apis.OpenAi)
        {
            app.MapGet("/v1/models", ModelsEndpoint.HandleAsync);
            app.MapPost("/v1/chat/completions", ChatCompletionsEndpoint.HandleAsync);
        }

        if (optionsAtBuild.Apis.Ollama)
        {
            // Ollama-shaped surface for VS Code's built-in Ollama provider.
            app.MapGet("/api/version", OllamaEndpoints.Version);
            app.MapGet("/api/tags", OllamaEndpoints.Tags);
            app.MapPost("/api/show", OllamaEndpoints.Show);
            app.MapPost("/api/chat", OllamaEndpoints.Chat);
        }

        await app.Services.GetRequiredService<ModelReplacementService>()
            .ApplySavedReplacementsAsync(cancellationToken).ConfigureAwait(false);

        // Catalog every model exposed by connected providers, then let each middleware that
        // depends on configured model ids (Caveman, Fallback, Gearbox, ...) validate itself
        // against it. A middleware with a bad model reference disables itself (fail-safe) and
        // reports a problem here instead of misbehaving at request time.
        var byProvider = await ProviderResolver.ListAllAsync(
            app.Services.GetServices<IAuthProvider>(), cancellationToken).ConfigureAwait(false);

        var startupWarnings = new List<string>();

        // Checked on a copy: an entry that names nothing now may name a model selected later.
        var unrankable = ModelPriority.Prune(
            [.. optionsAtBuild.ModelPriorityHighToLow],
            byProvider.SelectMany(pm => pm.Models).ToList());

        if (unrankable.Count > 0)
        {
            startupWarnings.Add(
                $"ModelPriorityHighToLow: {string.Join(", ", unrankable)} " +
                "(matches no connected model; ignored)");
        }

        foreach (var middleware in app.Services.GetServices<IChatMiddleware>().OfType<IStartupModelValidator>())
        {
            startupWarnings.AddRange(middleware.ValidateModels(byProvider));
        }

        // Model selection, used by the desktop UI. Independent of the gearbox.
        app.MapGet("/models/state", ModelSelectionEndpoint.GetState);
        app.MapPost("/models/refresh", ModelSelectionEndpoint.Refresh);
        app.MapPost("/models/select", ModelSelectionEndpoint.Select);
        app.MapPost("/models/replace", ModelSelectionEndpoint.Replace);
        app.MapPost("/models/forget", ModelSelectionEndpoint.Forget);

        if (optionsAtBuild.Gearbox.Enabled)
        {
            app.Services.GetRequiredService<ModelReplacementService>().SelectionChanged +=
                app.Services.GetServices<IChatMiddleware>().OfType<GearboxMiddleware>().Single().RebuildAutoGears;

            // Gearbox control surface: a browser UI plus its tiny state/shift API.
            app.MapGet("/gearbox", GearboxEndpoint.Page);
            app.MapGet("/gearbox/state", GearboxEndpoint.GetState);
            app.MapPost("/gearbox/shift", GearboxEndpoint.Shift);
        }

        var options = optionsAtBuild;

        // --- Startup banner -------------------------------------------------------------
        // Every line is either "  <label> : <value>" or an aligned continuation, so the whole
        // banner reads as a single column of labels.
        const int labelWidth = 16;
        static void Row(string label, string value)
            => Console.WriteLine($"  {label.PadRight(labelWidth)} : {value}");
        static void Cont(string value)
            => Console.WriteLine($"  {new string(' ', labelWidth)}   {value}");

        Console.WriteLine();
        Console.WriteLine("== AiProxy ==");
        Console.WriteLine();
        Row("Listening on", options.ListenUrl);
        Console.WriteLine();

        if (options.Apis.Ollama)
        {
            Row("VS Code BYOK", "Use the 'Ollama' provider");
            Cont($"Base URL = {options.ListenUrl.TrimEnd('/')}");
            Cont("No API key required for the Ollama routes");
            Console.WriteLine();
        }

        if (options.Apis.OpenAi)
        {
            Row("OpenAI-shape", "Alternative for curl/scripts");
            Cont($"Base URL = {options.ListenUrl.TrimEnd('/')}/v1");
            Console.WriteLine();
        }

        if (!options.Apis.Ollama && !options.Apis.OpenAi)
        {
            Row("WARNING", "Both Apis.Ollama and Apis.OpenAi are disabled.");
            Cont("No routes are exposed.");
            Console.WriteLine();
        }

        if (options.Gearbox.Enabled)
        {
            // The Gearbox middleware describes itself (and its URL) in the middleware list below.
            Row("Gearbox UI", $"{options.ListenUrl.TrimEnd('/')}/gearbox");
            Console.WriteLine();
        }

        // Warn if no auth state, listing the selected models per connected provider.
        if (byProvider.Count == 0)
        {
            Row("WARNING", "No connected providers.");
            Cont("Run 'AiProxy connect <provider>' first.");
            Console.WriteLine();
        }
        else
        {
            foreach (var (provider, models) in byProvider)
            {
                Row("Provider", provider.Name);
                var firstLine = true;
                foreach (var line in Wrap(models, ", ", 58))
                {
                    if (firstLine)
                    {
                        Row("Selected models", line);
                        firstLine = false;
                    }
                    else
                    {
                        Cont(line);
                    }
                }

                var replaced = (await ProviderResolver.ListPublishedAsync(provider, models, cancellationToken).ConfigureAwait(false))
                    .Where(p => p.Id != p.Model)
                    .ToList();
                for (var i = 0; i < replaced.Count; i++)
                {
                    var line = $"{replaced[i].Id} -> {replaced[i].Model}";
                    if (i == 0) Row("Replaced models", line); else Cont(line);
                }
                Console.WriteLine();
            }
        }

        if (startupWarnings.Count > 0)
        {
            // One block instead of one line per bad model: the individual middlewares already
            // grouped their problems, so this just prints the shared reason once. The check runs
            // against the models listed above (the ones selected at connect time), not against
            // everything the upstream offers - hence the hint to re-run 'AiProxy models'.
            // Each middleware decides how to cope: some disable themselves, some just drop the
            // offending id, so the lines below say which happened.
            Row("WARNING", "These models are not in the selected list above,");
            Cont("so the features below are degraded for this run:");
            foreach (var warning in startupWarnings)
            {
                Cont($"  - {warning}");
            }
            Cont("Fix the ids in appsettings.json, or run");
            Cont("'AiProxy models <provider>' to select them.");
            Console.WriteLine();
        }

        // Active pipeline stages. Read after validation, so a middleware that disabled itself
        // over a bad model reference is correctly left out.
        var activeMiddlewares = app.Services.GetServices<IChatMiddleware>()
            .OfType<IMiddlewareInfo>()
            .Where(m => m.IsEnabled)
            .ToList();

        if (activeMiddlewares.Count > 0)
        {
            var firstMiddleware = true;
            foreach (var middleware in activeMiddlewares)
            {
                if (firstMiddleware)
                {
                    Row("Middlewares", middleware.Name);
                    firstMiddleware = false;
                }
                else
                {
                    Cont(middleware.Name);
                }

                foreach (var line in Wrap(middleware.Description.Split(' '), " ", 56))
                {
                    Cont($"  {line}");
                }
                Console.WriteLine();
            }
        }

        Row("Ready", "Press Ctrl+C to stop.");
        Console.WriteLine();

        try
        {
            await app.RunAsync(cancellationToken).ConfigureAwait(false);
            return 0;
        }
        catch (OperationCanceledException)
        {
            return 0;
        }
    }

    /// <summary>
    /// Packs <paramref name="parts"/> into <paramref name="separator"/>-joined lines of at most
    /// <paramref name="maxWidth"/> characters so long lists and descriptions stay inside the
    /// banner column. A line broken mid-list keeps its trailing separator (e.g. the comma).
    /// </summary>
    private static IReadOnlyList<string> Wrap(IEnumerable<string> parts, string separator, int maxWidth)
    {
        var lines = new List<string>();
        var current = new StringBuilder();
        var breakSuffix = separator.TrimEnd();

        foreach (var part in parts)
        {
            var candidate = current.Length == 0 ? part : $"{current}{separator}{part}";
            if (current.Length > 0 && candidate.Length > maxWidth)
            {
                lines.Add(current.Append(breakSuffix).ToString());
                current.Clear().Append(part);
                continue;
            }

            current.Clear().Append(candidate);
        }

        if (current.Length > 0)
        {
            lines.Add(current.ToString());
        }

        return lines;
    }
}

internal static class ServiceRegistration
{
    public static void Configure(IServiceCollection services, IConfiguration configuration)
    {
        services.AddOptions<AiProxyOptions>().Bind(configuration);

        services.AddSingleton<ITokenStore, DpapiTokenStore>();

        services.AddHttpClient<DeviceFlowClient>();
        services.AddHttpClient<CopilotTokenClient>();
        services.AddHttpClient<CopilotModelsClient>();
        services.AddHttpClient<OpenAiCompatibleModelsClient>();
        services.AddHttpClient("upstream");

        services.AddSingleton<CopilotAuthProvider>();
        services.AddSingleton<IAuthProvider>(sp => sp.GetRequiredService<CopilotAuthProvider>());

        // Register one OpenAI-compatible provider per configured upstream (OpenAI, OpenRouter,
        // Groq, DeepSeek, ...). This is the extension point: adding a provider is configuration
        // only — drop an entry under "OpenAiProviders" in appsettings and it lights up.
        var openAiProviders = configuration.GetSection(nameof(AiProxyOptions.OpenAiProviders))
            .Get<List<OpenAiCompatibleProviderOptions>>() ?? new List<OpenAiCompatibleProviderOptions>();
        foreach (var providerConfig in openAiProviders)
        {
            if (string.IsNullOrWhiteSpace(providerConfig.Name) || string.IsNullOrWhiteSpace(providerConfig.BaseUrl))
            {
                continue;
            }

            services.AddSingleton<IAuthProvider>(sp => new OpenAiCompatibleAuthProvider(
                providerConfig,
                sp.GetRequiredService<ITokenStore>(),
                sp.GetRequiredService<OpenAiCompatibleModelsClient>(),
                sp.GetRequiredService<ILoggerFactory>().CreateLogger($"AiProxy.Provider.{providerConfig.Name}")));
        }

        // Chat pipeline: the terminal upstream invoker plus an ordered list of middlewares.
        // Add your own IChatMiddleware registrations here; they run in registration order
        // (outermost first), so a middleware can transform the request on the way to Copilot
        // and the response on the way back to the client (e.g. compress / decompress).
        services.AddSingleton<UpstreamChatInvoker>();

        // --- Chat middleware pipeline (registration order = execution order, outermost first) ---
        // Logging sits outermost so it observes the request as the client sent it and the final
        // response. The token-saving transforms then run inbound before the upstream call:
        //   CacheAligner  — stabilizes the system-prompt prefix so provider KV caches hit.
        //   JsonCrusher   — losslessly minifies embedded JSON (tool outputs, API/DB payloads).
        //   LogCompressor — squashes redundant log blocks (dupes + low-severity runs).
        //   Caveman       — LLM-driven natural-language compression (opt-in via Caveman.Enabled).
        //   PixelPress    — renders bulky text to a PNG for vision models (opt-in via PixelPress.Enabled).
        //   ModelFallback — retries an unavailable model against prioritized alternatives (opt-in).
        //   ModelRetirement — replaces a retired model with the newest version of its line.
        services.AddSingleton<IChatMiddleware, LoggingChatMiddleware>();
        services.AddSingleton<IChatMiddleware, CacheAlignerMiddleware>();
        services.AddSingleton<IChatMiddleware, JsonCrusherMiddleware>();
        services.AddSingleton<IChatMiddleware, LogCompressorMiddleware>();

        // Gearbox ("model shift"): a small web UI lets the user shift the whole proxy onto a chosen
        // model. Registered right after logging so the engaged model flows through every transform.
        // The engaged gear lives in the singleton GearboxState (shared with the /gearbox endpoints).
        services.AddSingleton<GearboxState>();
        services.AddSingleton<IChatMiddleware, GearboxMiddleware>();

        services.AddSingleton<ICavemanTransformer, CavemanTransformer>();
        services.AddSingleton<IChatMiddleware, CavemanMiddleware>();

        // PixelPress ("pxpipe"-style): render bulky prompt text into a PNG so a vision-capable model
        // reads it at a fixed image-token cost. Placed after the text transforms so it rasterizes
        // whatever text remains after they have run. Lossy + vision-only, so opt-in via PixelPress.Enabled.
        services.AddSingleton<IChatMiddleware, PixelPressMiddleware>();

        // Close to the upstream call: if the requested model is unavailable, retry
        // against a prioritized list of alternatives. Placed late so a fallback only re-sends the
        // already-transformed request — the outer prompt transforms run once. Opt-in via Fallback.Enabled.
        services.AddSingleton<IChatMiddleware, ModelFallbackMiddleware>();

        // Inside fallback, so a retired model is first replaced by a newer version of itself and
        // only falls back to a different model when there is none.
        services.AddSingleton<ModelReplacementService>();
        services.AddSingleton<IChatMiddleware, ModelRetirementMiddleware>();

        services.AddSingleton<ChatPipeline>();
    }
}
