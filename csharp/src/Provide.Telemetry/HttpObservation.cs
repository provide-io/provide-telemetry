// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Diagnostics;
using System.Globalization;

namespace Provide.Telemetry;

// HTTP errors need an exception event containing only the type. The general
// RecordException API also exports messages and stacks, which may contain URLs.
internal interface IHttpSpan
{
    void Rename(string name);
    void RecordExceptionType(string type);
}

/// <summary>One HTTP operation. Keep the metric label set separate from span-only URL data.</summary>
internal sealed class HttpObservation
{
    private static readonly double[] Boundaries =
        [0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10];

    private readonly long _started = Stopwatch.GetTimestamp();
    private readonly Dictionary<string, object?> _labels;
    private readonly string _method;
    private readonly ISpan _span;
    private readonly IHistogram _duration;
    private readonly bool _server;

    internal static HttpObservation Server(string method, string scheme, string path, string? route) =>
        new(SpanKind.Server, method, new() { ["url.scheme"] = scheme }, "url.path", path, route);

    internal static HttpObservation Client(string method, Uri url) =>
        new(SpanKind.Client, method, new() { ["server.address"] = url.IdnHost, ["server.port"] = url.Port },
            "url.full", url.GetComponents(UriComponents.SchemeAndServer | UriComponents.Path, UriFormat.UriEscaped));

    private HttpObservation(SpanKind kind, string method, Dictionary<string, object?> labels,
        string urlKey, string urlValue, string? route = null)
    {
        _server = kind == SpanKind.Server;
        _method = method is "CONNECT" or "DELETE" or "GET" or "HEAD" or "OPTIONS" or "PATCH" or "POST" or "PUT" or "TRACE"
            ? method : "_OTHER";
        _labels = labels;
        _labels["http.request.method"] = _method;
        if (route is not null) _labels["http.route"] = route;
        var metric = _server ? "http.server.request.duration" : "http.client.request.duration";
        _duration = Metrics.Histogram(metric, Boundaries, unit: "s");
        _span = Tracing.GetTracer().StartSpan(Name(route), new SpanOptions
        {
            Kind = kind,
            Attributes = new Dictionary<string, object?>(_labels) { [urlKey] = urlValue },
        });
    }

    private string Name(string? route)
    {
        var name = _method == "_OTHER" ? "HTTP" : _method;
        return route is null ? name : $"{name} {route}";
    }

    private void Add(string key, object value)
    {
        _labels[key] = value;
        _span.SetAttribute(key, value);
    }

    internal void Finish(int? status, Exception? error = null, string? route = null)
    {
        using var span = _span;
        if (route is not null)
        {
            Add("http.route", route);
            (span as IHttpSpan)?.Rename(Name(route));
        }
        if (status.HasValue) Add("http.response.status_code", status.Value);
        if (error is not null)
        {
            var type = error.GetType().Name;
            Add("error.type", type);
            span.SetStatus("error");
            (span as IHttpSpan)?.RecordExceptionType(type);
        }
        else if (status >= (_server ? 500 : 400) && status <= 599)
        {
            Add("error.type", status.Value.ToString(CultureInfo.InvariantCulture));
            span.SetStatus("error");
        }
        _duration.Record(Stopwatch.GetElapsedTime(_started).TotalSeconds, _labels);
    }
}
