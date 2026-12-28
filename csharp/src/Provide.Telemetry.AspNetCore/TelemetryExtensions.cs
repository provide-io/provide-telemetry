// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Diagnostics;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Http.Features;
using Microsoft.AspNetCore.Routing;
using Provide.Telemetry;
using Provide.Telemetry.AspNetCore;

namespace Microsoft.AspNetCore.Builder;

/// <summary>ASP.NET Core request instrumentation.</summary>
public static class TelemetryExtensions
{
    public static IApplicationBuilder UseProvideTelemetry(this IApplicationBuilder app, TelemetryOptions? options = null)
    {
        var trustIncoming = options?.TrustIncomingTrace ?? true;
        return app.Use(next => context => InvokeAsync(context, next, trustIncoming));
    }

    private static string? Route(HttpContext context) =>
        (context.GetEndpoint() as RouteEndpoint)?.RoutePattern.RawText;

    private static void BindRequest(IHeaderDictionary headers, bool trustIncoming)
    {
        var incoming = trustIncoming
            ? Propagation.ExtractW3CContext(new Dictionary<string, string>
            {
                ["traceparent"] = headers["traceparent"].ToString(),
                ["tracestate"] = headers["tracestate"].ToString(),
                ["baggage"] = headers["baggage"].ToString(),
            })
            : new PropagationContext();

        Context.SetTraceContext("", "");
        // Never copy arbitrary baggage into log fields.
        Propagation.BindTrace(incoming);
        Context.ClearSessionContext();
        if (!Consent.ShouldAllow(Signals.Context, "")) return;
        var id = headers["x-request-id"].ToString();
        Context.BindContext(new Dictionary<string, object?>
        {
            ["request_id"] = id.Length == 0 ? ActivityTraceId.CreateRandom().ToHexString() : id,
        });
        var session = headers["x-session-id"].ToString();
        if (session.Length == 0) session = Propagation.ParseBaggage(incoming.Baggage).GetValueOrDefault("session_id", "");
        if (session.Length > 0) Context.BindSessionContext(session);
    }

    // The async method isolates all AsyncLocal writes, including Activity.Current,
    // from the host's execution context on every exit.
    private static async Task InvokeAsync(HttpContext context, RequestDelegate next, bool trustIncoming)
    {
        Setup.EnsureLazyInit();
        var request = context.Request;
        BindRequest(request.Headers, trustIncoming);
        var host = Activity.Current;
        if (host is { Source.Name: "Microsoft.AspNetCore" } && host.Source.HasListeners())
        {
            // The host already owns this span. It was started before middleware
            // ran, so detach it at an untrusted boundary.
            if (trustIncoming) Context.SetTraceContext(host.TraceId.ToHexString(), host.SpanId.ToHexString());
            else Activity.Current = null;
            await next(context).ConfigureAwait(false);
            return;
        }

        // Even without instrumentation the framework creates a hosting activity.
        // Its implicit parent bypasses extraction guards and TrustIncomingTrace.
        Activity.Current = null;
        var operation = HttpObservation.Server(request.Method, request.Scheme, request.Path.Value ?? "/", Route(context));
        try
        {
            await next(context).ConfigureAwait(false);
        }
        catch (Exception error)
        {
            operation.Finish(context.Response.HasStarted ? context.Response.StatusCode : null, error, Route(context));
            throw;
        }

        // The bare HttpResponseFeature in a DefaultHttpContext has no completion
        // callbacks. Real servers run OnCompleted after the final response write.
        if (context.Features.Get<IHttpResponseFeature>()!.GetType() == typeof(HttpResponseFeature)
            || context.RequestAborted.IsCancellationRequested || ExecutionContext.Capture() is not { } scope)
        {
            operation.Finish(context.Response.StatusCode, route: Route(context));
            return;
        }
        // OnCompleted can run in the host's context. Dispose the span in the
        // context that owns it so restoring its parent cannot leak to the host.
        context.Response.OnCompleted(() =>
        {
            ExecutionContext.Run(scope, _ => operation.Finish(context.Response.StatusCode, route: Route(context)), null);
            return Task.CompletedTask;
        });
    }
}
