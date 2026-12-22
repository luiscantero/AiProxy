using System.Net;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using AiProxy.Auth;
using AiProxy.Auth.OpenAiCompatible;
using AiProxy.Pipeline;
using AiProxy.Pipeline.Middlewares;
using AiProxy.Proxy;
using AiProxy.Storage;
using Microsoft.AspNetCore.Http;
using Microsoft.Extensions.Logging.Abstractions;
using Microsoft.Extensions.Options;

namespace AiProxy.Tests;

/// <summary>
/// Runs the real pipeline, provider and upstream invoker against a fake upstream whose model list
/// changes, which is what a retirement looks like from here.
/// </summary>
public class ModelReplacementTests
{
    private static CancellationToken Token => TestContext.Current.CancellationToken;

    [Theory]
    [InlineData(400, """{"error":{"message":"The requested model is not supported.","code":"model_not_supported"}}""", true)]
    [InlineData(400, """{"error":{"message":"The requested model \"x\" has been deprecated and is no longer available.","code":"model_deprecated"}}""", true)]
    [InlineData(404, """{"error":{"message":"The model `x` does not exist or you do not have access to it.","code":"model_not_found"}}""", true)]
    [InlineData(404, """{"type":"error","error":{"type":"not_found_error","message":"model: claude-opus-5"}}""", true)]
    [InlineData(400, """{"error":{"message":"foo/bar is not a valid model ID","code":400}}""", true)]
    [InlineData(400, "The requested model is not supported.", true)]
    [InlineData(400, """{"error":{"message":"This model does not support image input.","code":"invalid_request"}}""", false)]
    [InlineData(400, """{"error":{"message":"max_tokens is too large for this model"}}""", false)]
    [InlineData(404, """{"error":{"message":"No endpoints found that support tool use.","code":404}}""", false)]
    [InlineData(503, """{"error":{"code":"model_not_found"}}""", false)]
    public void Recognizes_retired_model_errors(int status, string body, bool expected) =>
        RetiredModelError.Matches(new UpstreamException(status, body)).Should().Be(expected);

    [Fact]
    public async Task A_retired_model_is_replaced_and_the_request_still_succeeds()
    {
        var proxy = await Proxy.CreateAsync(["claude-opus-5", "gpt-5.6-sol"]);
        proxy.Upstream.Models = ["claude-opus-5.5", "claude-opus-5.6", "gpt-5.6-sol"];

        (await proxy.ChatAsync("claude-opus-5")).Should().Be("answer from claude-opus-5.6");
        proxy.Upstream.Requested.Should().Equal("claude-opus-5", "claude-opus-5.6");
        (await proxy.SelectedAsync()).Should().Equal("claude-opus-5.6", "gpt-5.6-sol");

        // From then on the old id goes straight to the new model and stays listed.
        proxy.Upstream.Requested.Clear();
        (await proxy.ChatAsync("claude-opus-5")).Should().Be("answer from claude-opus-5.6");
        proxy.Upstream.Requested.Should().Equal("claude-opus-5.6");

        var published = await ProviderResolver.ListPublishedAsync(proxy.Provider, await proxy.SelectedAsync(), Token);
        published.Select(p => p.Id).Should().Equal("claude-opus-5.6", "gpt-5.6-sol", "claude-opus-5");
    }

    [Fact]
    public async Task Without_a_successor_another_selected_model_answers_and_the_selection_is_kept()
    {
        var proxy = await Proxy.CreateAsync(["claude-opus-5", "gpt-5.6-sol"]);
        proxy.Upstream.Models = ["gpt-5.6-sol", "claude-sonnet-6"];

        proxy.Options.Fallback.Enabled.Should().BeFalse();
        (await proxy.ChatAsync("claude-opus-5")).Should().Be("answer from gpt-5.6-sol");
        (await proxy.SelectedAsync()).Should().Equal("claude-opus-5", "gpt-5.6-sol");
    }

    [Fact]
    public async Task A_model_that_is_refused_but_still_listed_is_not_replaced()
    {
        var proxy = await Proxy.CreateAsync(["claude-opus-5"]);
        proxy.Upstream.Models = ["claude-opus-5", "claude-opus-5.6"];
        proxy.Upstream.Refused = "claude-opus-5";

        Func<Task> act = () => proxy.ChatAsync("claude-opus-5");

        (await act.Should().ThrowAsync<UpstreamException>()).Which.StatusCode.Should().Be(404);
        (await proxy.SelectedAsync()).Should().Equal("claude-opus-5");
    }

    [Fact]
    public async Task Nothing_is_replaced_when_switched_off()
    {
        var proxy = await Proxy.CreateAsync(["claude-opus-5", "gpt-5.6-sol"]);
        proxy.Options.ModelReplacement.Enabled = false;
        proxy.Upstream.Models = ["claude-opus-5.6", "gpt-5.6-sol"];

        await proxy.Replacements.RefreshAllAsync(Token);
        Func<Task> act = () => proxy.ChatAsync("claude-opus-5");

        await act.Should().ThrowAsync<UpstreamException>();
        (await proxy.SelectedAsync()).Should().Equal("claude-opus-5", "gpt-5.6-sol");
    }

    [Fact]
    public async Task Refresh_replaces_a_retired_model_everywhere_it_is_referenced()
    {
        var proxy = await Proxy.CreateAsync(["claude-opus-5"]);
        proxy.Options.Gearbox.Gears.Add(new GearOptions { Position = "1", Label = "Opus", Model = "claude-opus-5" });
        proxy.Options.Fallback.Exclude.Add("claude-opus-5");
        proxy.Options.Fallback.Chains.Add(new FallbackChain { Models = { "gpt-5.6-sol", "claude-opus-5" } });
        proxy.Upstream.Models = ["claude-opus-5.6"];

        await proxy.Replacements.RefreshAllAsync(Token);

        (await proxy.SelectedAsync()).Should().Equal("claude-opus-5.6");
        proxy.Options.Gearbox.Gears[0].Model.Should().Be("claude-opus-5.6");
        proxy.Options.Fallback.Exclude.Should().Equal("claude-opus-5.6");
        proxy.Options.Fallback.Chains[0].Models.Should().Equal("gpt-5.6-sol", "claude-opus-5.6");
    }

    [Fact]
    public async Task Refresh_keeps_the_selection_when_the_list_is_empty_or_unavailable()
    {
        var proxy = await Proxy.CreateAsync(["claude-opus-5"]);

        proxy.Upstream.Models = [];
        await proxy.Replacements.RefreshAllAsync(Token);
        proxy.Upstream.Models = null;
        await proxy.Replacements.RefreshAllAsync(Token);

        (await proxy.SelectedAsync()).Should().Equal("claude-opus-5");
    }

    [Fact]
    public async Task Refresh_leaves_a_model_the_upstream_never_listed_alone()
    {
        // A custom deployment name that works although /models does not mention it.
        var proxy = await Proxy.CreateAsync(["gpt-4"], listedAtConnect: ["gpt-4.1"]);
        proxy.Upstream.Models = ["gpt-4.1"];

        await proxy.Replacements.RefreshAllAsync(Token);

        (await proxy.SelectedAsync()).Should().Equal("gpt-4");
    }

    [Fact]
    public void Replacing_a_replacement_redirects_every_older_id()
    {
        var state = new AuthState { SelectedModels = ["opus-5", "sol"] };

        state = ModelReplacements.Replace(state, "opus-5", "opus-5.6");
        state = ModelReplacements.Replace(state, "opus-5.6", "opus-6");

        state.SelectedModels.Should().Equal("opus-6", "sol");
        state.Replacements.Should().BeEquivalentTo(
            new Dictionary<string, string> { ["opus-5"] = "opus-6", ["opus-5.6"] = "opus-6" });
    }

    [Fact]
    public async Task An_effort_the_replacement_lacks_falls_back_to_its_default()
    {
        var proxy = await Proxy.CreateAsync(["claude-opus-5.6"]);
        await proxy.Provider.UpdateModelsAsync(state => state with
        {
            Replacements = new Dictionary<string, string> { ["claude-opus-5"] = "claude-opus-5.6" },
            ModelInfos = new Dictionary<string, ModelInfo>
            {
                ["claude-opus-5.6"] = new() { ReasoningEfforts = ["low", "high"] }
            }
        }, Token);
        var efforts = new ReasoningEffortOptions { Enabled = true };

        var high = await ProviderResolver.ResolveRequestedAsync([proxy.Provider], "claude-opus-5:high", efforts, Token);
        var max = await ProviderResolver.ResolveRequestedAsync([proxy.Provider], "claude-opus-5:max", efforts, Token);

        (high!.Value.Model, high.Value.ReasoningEffort).Should().Be(("claude-opus-5.6", "high"));
        (max!.Value.Model, max.Value.ReasoningEffort).Should().Be(("claude-opus-5.6", null));
    }

    [Fact]
    public async Task State_flags_a_retired_model_without_a_successor_until_the_user_replaces_it()
    {
        var proxy = await Proxy.CreateAsync(["gemini-3.6-flash", "gpt-5.6-sol"]);
        proxy.Upstream.Models = ["gpt-5.6-sol", "claude-sonnet-6"];
        await proxy.Replacements.RefreshAllAsync(Token);

        var before = (await proxy.Replacements.GetStateAsync(Token)).Providers.Single();
        before.Models.Select(m => (m.Id, m.Selected, m.Retired)).Should().Equal(
            ("gemini-3.6-flash", true, true),
            ("gpt-5.6-sol", true, false),
            ("claude-sonnet-6", false, false));

        await proxy.Replacements.ReplaceAsync("fake", "gemini-3.6-flash", "claude-sonnet-6", Token);

        var after = (await proxy.Replacements.GetStateAsync(Token)).Providers.Single();
        after.Models.Select(m => (m.Id, m.Selected, m.Retired)).Should().Equal(
            ("claude-sonnet-6", true, false),
            ("gpt-5.6-sol", true, false));
        after.Replacements.Should().Equal(new ModelReplacement("gemini-3.6-flash", "claude-sonnet-6"));
        (await proxy.ChatAsync("gemini-3.6-flash")).Should().Be("answer from claude-sonnet-6");

        // Changing your mind redirects the same old id.
        await proxy.Replacements.ReplaceAsync("fake", "gemini-3.6-flash", "gpt-5.6-sol", Token);
        (await proxy.ChatAsync("gemini-3.6-flash")).Should().Be("answer from gpt-5.6-sol");
    }

    [Fact]
    public async Task A_retired_model_can_be_removed_without_a_stand_in()
    {
        var proxy = await Proxy.CreateAsync(["gemini-3.6-flash", "gpt-5.6-sol"]);
        proxy.Upstream.Models = ["gpt-5.6-sol"];
        await proxy.Replacements.RefreshAllAsync(Token);

        await proxy.Replacements.SelectAsync("fake", "gemini-3.6-flash", selected: false, Token);

        var state = (await proxy.Replacements.GetStateAsync(Token)).Providers.Single();
        state.Models.Select(m => m.Id).Should().Equal("gpt-5.6-sol");
        (await ProviderResolver.ResolveRequestedAsync(
            [proxy.Provider], "gemini-3.6-flash", new ReasoningEffortOptions(), Token)).Should().BeNull();
    }

    [Fact]
    public async Task Deselecting_a_replacement_also_drops_the_old_id()
    {
        var proxy = await Proxy.CreateAsync(["claude-opus-5", "gpt-5.6-sol"]);
        proxy.Upstream.Models = ["claude-opus-5.6", "gpt-5.6-sol"];
        await proxy.Replacements.RefreshAllAsync(Token);

        await proxy.Replacements.SelectAsync("fake", "claude-opus-5.6", selected: false, Token);

        var state = (await proxy.Replacements.GetStateAsync(Token)).Providers.Single();
        state.Replacements.Should().BeEmpty();
        state.Models.Where(m => m.Selected).Select(m => m.Id).Should().Equal("gpt-5.6-sol");
    }

    [Fact]
    public async Task Rejects_selections_that_would_break_the_proxy()
    {
        var proxy = await Proxy.CreateAsync(["gpt-5.6-sol"]);
        var service = proxy.Replacements;

        var changes = new Func<Task>[]
        {
            () => service.SelectAsync("fake", "gpt-5.6-sol", selected: false, Token),
            () => service.SelectAsync("fake", "made-up", selected: true, Token),
            () => service.ReplaceAsync("fake", "gpt-5.6-sol", "made-up", Token),
            () => service.ReplaceAsync("fake", "never-selected", "gpt-5.6-sol", Token),
            () => service.SelectAsync("nobody", "gpt-5.6-sol", selected: true, Token)
        };

        foreach (var change in changes)
        {
            await change.Should().ThrowAsync<ModelSelectionException>();
        }
        (await proxy.SelectedAsync()).Should().Equal("gpt-5.6-sol");
    }

    [Fact]
    public async Task Automatic_gears_follow_the_selection_and_keep_the_engaged_model()
    {
        var proxy = await Proxy.CreateAsync(["claude-opus-5", "claude-sonnet-5"]);
        proxy.Upstream.Models = ["claude-opus-5.6", "claude-sonnet-5", "claude-haiku-5"];
        proxy.Options.ModelPriorityHighToLow = ["Opus", "Sonnet", "Haiku"];
        proxy.Options.Gearbox.Enabled = true;
        var gears = new GearboxState(Options.Create(proxy.Options));
        var gearbox = new GearboxMiddleware(
            Options.Create(proxy.Options), gears, [proxy.Provider], NullLogger<GearboxMiddleware>.Instance);
        gearbox.ValidateModels(await ProviderResolver.ListAllAsync([proxy.Provider], Token));
        proxy.Replacements.SelectionChanged += gearbox.RebuildAutoGears;
        gears.Selected = "2";

        await proxy.Replacements.RefreshAllAsync(Token);
        await proxy.Replacements.SelectAsync("fake", "claude-haiku-5", selected: true, Token);

        proxy.Options.Gearbox.Gears.Select(g => g.Model)
            .Should().Equal("claude-haiku-5", "claude-sonnet-5", "claude-opus-5.6");
        gears.Selected.Should().Be("3");

        await proxy.Replacements.SelectAsync("fake", "claude-opus-5.6", selected: false, Token);
        gears.IsNeutral.Should().BeTrue();
    }

    private sealed class Proxy
    {
        public required AiProxyOptions Options { get; init; }
        public required FakeUpstream Upstream { get; init; }
        public required IAuthProvider Provider { get; init; }
        public required ModelReplacementService Replacements { get; init; }
        public required ChatPipeline Pipeline { get; init; }

        public static async Task<Proxy> CreateAsync(string[] selected, string[]? listedAtConnect = null)
        {
            var store = new InMemoryTokenStore();
            await store.SaveAsync(new AuthState
            {
                Provider = "fake",
                ApiKey = "key",
                SelectedModels = selected,
                ModelInfos = (listedAtConnect ?? selected).ToDictionary(m => m, _ => new ModelInfo())
            }, Token);

            var upstream = new FakeUpstream { Models = selected };
            var options = new AiProxyOptions();
            var wrapped = Microsoft.Extensions.Options.Options.Create(options);
            IAuthProvider provider = new OpenAiCompatibleAuthProvider(
                new OpenAiCompatibleProviderOptions { Name = "fake", BaseUrl = "http://upstream/v1" },
                store,
                new OpenAiCompatibleModelsClient(new HttpClient(upstream)),
                NullLogger.Instance);
            var replacements = new ModelReplacementService(
                wrapped, [provider], NullLogger<ModelReplacementService>.Instance);

            return new Proxy
            {
                Options = options,
                Upstream = upstream,
                Provider = provider,
                Replacements = replacements,
                Pipeline = new ChatPipeline(
                    [
                        new ModelFallbackMiddleware(wrapped, [provider], NullLogger<ModelFallbackMiddleware>.Instance),
                        new ModelRetirementMiddleware(wrapped, replacements)
                    ],
                    new UpstreamChatInvoker(upstream, wrapped))
            };
        }

        public Task<IReadOnlyList<string>> SelectedAsync() => Provider.GetSelectedModelsAsync(Token);

        public async Task<string?> ChatAsync(string requested)
        {
            var resolved = await ProviderResolver.ResolveRequestedAsync(
                [Provider], requested, new ReasoningEffortOptions(), Token);
            var context = new ChatPipelineContext
            {
                Http = new DefaultHttpContext(),
                Surface = ClientSurface.OpenAi,
                Model = resolved!.Value.Model,
                IsStreaming = false,
                UpstreamRequest = new JsonObject { ["model"] = resolved.Value.Model, ["messages"] = new JsonArray() },
                Provider = resolved.Value.Provider,
                Logger = NullLogger.Instance
            };

            await Pipeline.InvokeAsync(context);

            string? text = null;
            await foreach (var chunk in context.ResponseChunks)
            {
                text += chunk.ContentDelta;
            }
            return text;
        }
    }

    /// <summary>Serves /models and /chat/completions; a null model list means the list is down.</summary>
    private sealed class FakeUpstream : HttpMessageHandler, IHttpClientFactory
    {
        public string[]? Models { get; set; }
        public string? Refused { get; set; }
        public List<string> Requested { get; } = [];

        public HttpClient CreateClient(string name) => new(this, disposeHandler: false);

        protected override async Task<HttpResponseMessage> SendAsync(
            HttpRequestMessage request, CancellationToken cancellationToken)
        {
            if (request.RequestUri!.AbsolutePath.EndsWith("/models", StringComparison.Ordinal))
            {
                return Models is null
                    ? new HttpResponseMessage(HttpStatusCode.BadGateway)
                    : Json(HttpStatusCode.OK, new { data = Models.Select(id => new { id }) });
            }

            var body = JsonNode.Parse(await request.Content!.ReadAsStringAsync(cancellationToken))!;
            var model = body["model"]!.GetValue<string>();
            Requested.Add(model);

            return model == Refused || Models?.Contains(model) != true
                ? Json(HttpStatusCode.NotFound, new { error = new { code = "model_not_found", message = "gone" } })
                : Json(HttpStatusCode.OK, new { choices = new[] { new { message = new { content = $"answer from {model}" } } } });
        }

        private static HttpResponseMessage Json(HttpStatusCode status, object body) => new(status)
        {
            Content = new StringContent(JsonSerializer.Serialize(body), Encoding.UTF8, "application/json")
        };
    }
}
