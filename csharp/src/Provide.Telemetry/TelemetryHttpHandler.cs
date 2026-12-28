// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Diagnostics;

namespace Provide.Telemetry;

/// <summary>Opt-in client tracing and HTTP request duration for HttpClient.</summary>
public sealed class TelemetryHttpHandler : DelegatingHandler
{
    // The built-in transport starts its own activity inside the handler chain.
    // A listener on that source means another instrumentation owns the request.
    private static readonly ActivitySource HttpSource = new("System.Net.Http");

    public TelemetryHttpHandler() { }
    public TelemetryHttpHandler(HttpMessageHandler innerHandler) : base(innerHandler) { }

    protected override HttpResponseMessage Send(HttpRequestMessage request, CancellationToken cancellationToken) =>
        SendCore(request, cancellationToken, async: false).GetAwaiter().GetResult();

    protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken) =>
        SendCore(request, cancellationToken, async: true);

    private async Task<HttpResponseMessage> SendCore(HttpRequestMessage request, CancellationToken token, bool async)
    {
        if (request.Headers.Contains("traceparent") || request.RequestUri is not { IsAbsoluteUri: true } url ||
            HttpSource.HasListeners())
        {
            return async ? await base.SendAsync(request, token).ConfigureAwait(false) : base.Send(request, token);
        }

        var operation = HttpObservation.Client(request.Method.Method, url);
        HttpResponseMessage response;
        try
        {
            var outbound = Inject(request);
            response = async ? await base.SendAsync(outbound, token).ConfigureAwait(false) : base.Send(outbound, token);
        }
        catch (Exception error)
        {
            operation.Finish(null, error);
            throw;
        }
        operation.Finish((int)response.StatusCode);
        return response;
    }

    private static HttpRequestMessage Inject(HttpRequestMessage request)
    {
        var propagation = new Dictionary<string, string>();
        Propagation.InjectTraceparent(propagation);
        if (propagation.Count == 0) return request;

        // Only copy the envelope. Keep the caller's content stream alive and
        // unread, including on a failed send.
        var copy = new HttpRequestMessage(request.Method, request.RequestUri)
        {
            Content = request.Content,
            Version = request.Version,
            VersionPolicy = request.VersionPolicy,
        };
        foreach (var (key, value) in request.Options)
            copy.Options.Set(new HttpRequestOptionsKey<object?>(key), value);
        foreach (var (key, values) in request.Headers.NonValidated)
            if (!key.Equals("tracestate", StringComparison.OrdinalIgnoreCase))
                copy.Headers.TryAddWithoutValidation(key, values);
        foreach (var (key, value) in propagation)
            copy.Headers.TryAddWithoutValidation(key, value);
        return copy;
    }
}
