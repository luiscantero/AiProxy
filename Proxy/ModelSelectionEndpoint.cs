using System.Text.Json;
using AiProxy.Pipeline;
using Microsoft.AspNetCore.Http;

namespace AiProxy.Proxy;

/// <summary>
/// Control API for choosing models while the proxy runs, used by the desktop UI.
///
/// <list type="bullet">
///   <item><c>GET  /models/state</c>   — every connected provider's models, selection and replacements.</item>
///   <item><c>POST /models/refresh</c> — <c>{}</c> re-reads the providers' model lists.</item>
///   <item><c>POST /models/select</c>  — <c>{ provider, model, selected }</c> adds or removes a model.</item>
///   <item><c>POST /models/replace</c> — <c>{ provider, from, to }</c> lets another model answer for an id.</item>
///   <item><c>POST /models/forget</c>  — <c>{ provider, from }</c> stops accepting a replaced id.</item>
/// </list>
///
/// Every POST answers with the new state.
/// </summary>
public static class ModelSelectionEndpoint
{
    private static readonly JsonSerializerOptions JsonOptions = new(JsonSerializerDefaults.Web) { RespectNullableAnnotations = true };

    public static async Task<IResult> GetState(ModelReplacementService models, CancellationToken cancellationToken) =>
        Results.Json(await models.GetStateAsync(cancellationToken).ConfigureAwait(false), JsonOptions);

    public static Task<IResult> Refresh(HttpContext context, ModelReplacementService models) =>
        ChangeAsync<EmptyRequest>(context, models, (_, ct) => models.RefreshAllAsync(ct));

    public static Task<IResult> Select(HttpContext context, ModelReplacementService models) =>
        ChangeAsync<SelectRequest>(context, models, (r, ct) => models.SelectAsync(r.Provider, r.Model, r.Selected, ct));

    public static Task<IResult> Replace(HttpContext context, ModelReplacementService models) =>
        ChangeAsync<ReplaceRequest>(context, models, (r, ct) => models.ReplaceAsync(r.Provider, r.From, r.To, ct));

    public static Task<IResult> Forget(HttpContext context, ModelReplacementService models) =>
        ChangeAsync<ForgetRequest>(context, models, (r, ct) => models.ForgetAsync(r.Provider, r.From, ct));

    private static async Task<IResult> ChangeAsync<TRequest>(
        HttpContext context,
        ModelReplacementService models,
        Func<TRequest, CancellationToken, Task> change)
        where TRequest : class
    {
        // Browsers only send this content type cross-origin after a CORS preflight, which this
        // proxy never approves, so a web page cannot change the selection behind the user's back.
        if (!context.Request.HasJsonContentType())
        {
            return Error("Send the request as application/json.", StatusCodes.Status415UnsupportedMediaType);
        }

        TRequest? request;
        try
        {
            request = await JsonSerializer.DeserializeAsync<TRequest>(
                context.Request.Body, JsonOptions, context.RequestAborted).ConfigureAwait(false);
        }
        catch (JsonException)
        {
            request = null;
        }

        if (request is null)
        {
            return Error("Invalid or incomplete JSON body.", StatusCodes.Status400BadRequest);
        }

        try
        {
            await change(request, context.RequestAborted).ConfigureAwait(false);
        }
        catch (ModelSelectionException ex)
        {
            return Error(ex.Message, StatusCodes.Status400BadRequest);
        }

        return await GetState(models, context.RequestAborted).ConfigureAwait(false);
    }

    private static IResult Error(string message, int status) =>
        Results.Json(new { error = message }, JsonOptions, statusCode: status);

    private sealed record EmptyRequest;

    private sealed record SelectRequest
    {
        public required string Provider { get; init; }
        public required string Model { get; init; }
        public required bool Selected { get; init; }
    }

    private sealed record ReplaceRequest
    {
        public required string Provider { get; init; }
        public required string From { get; init; }
        public required string To { get; init; }
    }

    private sealed record ForgetRequest
    {
        public required string Provider { get; init; }
        public required string From { get; init; }
    }
}
