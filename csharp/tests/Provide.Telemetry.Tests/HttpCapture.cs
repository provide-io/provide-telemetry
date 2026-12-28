// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Diagnostics;
using System.Diagnostics.Metrics;

namespace Provide.Telemetry.Tests;

/// <summary>Listen to real OTel-backed activities and histogram measurements.</summary>
internal sealed class HttpCapture : IDisposable
{
    private readonly ActivityListener _listener;
    private readonly MeterListener _meter = new();
    public List<Activity> Finished { get; } = [];
    public List<(Histogram<double> Histogram, double Value, Dictionary<string, object?> Labels)> Durations { get; } = [];

    public HttpCapture(bool tracing = true)
    {
        Testing.ResetForTests();
        var config = TelemetryConfig.Default();
        config.Tracing.Enabled = tracing;
        config.Tracing.OtlpEndpoint = "http://127.0.0.1:9";
        config.Metrics.OtlpEndpoint = "http://127.0.0.1:9";
        ProvideTelemetry.SetupTelemetry(config);
        _listener = new ActivityListener
        {
            ShouldListenTo = source => source.Name == "Provide.Telemetry",
            Sample = (ref ActivityCreationOptions<ActivityContext> _) => ActivitySamplingResult.PropagationData,
            ActivityStopped = activity =>
            {
                lock (Finished) Finished.Add(activity);
            },
        };
        ActivitySource.AddActivityListener(_listener);
        _meter.InstrumentPublished = (instrument, listener) =>
        {
            if (instrument.Meter.Name == "Provide.Telemetry") listener.EnableMeasurementEvents(instrument);
        };
        _meter.SetMeasurementEventCallback<double>((instrument, value, tags, _) =>
        {
            lock (Durations) Durations.Add(((Histogram<double>)instrument, value, tags.ToArray().ToDictionary()));
        });
        _meter.Start();
    }

    public void AssertFixture(RequestCase fixture, ActivityKind kind)
    {
        var span = Assert.Single(Finished);
        Assert.Equal(kind, span.Kind);
        Assert.Equal(fixture.SpanName, span.DisplayName);
        Assert.Equal(fixture.ErrorStatus ? ActivityStatusCode.Error : ActivityStatusCode.Unset, span.Status);
        Assert.Empty(span.Events);
        var expected = fixture.SpanAttributes.Where(kv => kv.Value is not null)
            .ToDictionary(kv => kv.Key, kv => kv.Key is "server.port" or "http.response.status_code"
                ? (object?)int.Parse(kv.Value!) : kv.Value);
        Assert.Equal(expected, span.TagObjects.ToDictionary());
        var (histogram, value, labels) = Assert.Single(Durations);
        Assert.Equal(kind == ActivityKind.Server ? "http.server.request.duration" : "http.client.request.duration", histogram.Name);
        Assert.Equal("s", histogram.Unit);
        Assert.Equal(new[] { 0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10 },
            histogram.Advice!.HistogramBucketBoundaries);
        Assert.True(value >= 0);
        expected.Remove("url.path");
        expected.Remove("url.full");
        Assert.Equal(expected, labels);
        Finished.Clear();
        Durations.Clear();
    }

    public void AssertFailure(Exception error)
    {
        var span = Assert.Single(Finished);
        var type = error.GetType().Name;
        Assert.Equal(ActivityStatusCode.Error, span.Status);
        Assert.Null(span.StatusDescription);
        Assert.Equal(type, span.GetTagItem("error.type"));
        var ev = Assert.Single(span.Events);
        Assert.Equal("exception", ev.Name);
        Assert.Equal(new KeyValuePair<string, object?>("exception.type", type), Assert.Single(ev.Tags));
        Assert.Equal(type, Assert.Single(Durations).Labels["error.type"]);
    }

    public void Dispose()
    {
        _meter.Dispose();
        _listener.Dispose();
        ProvideTelemetry.ShutdownTelemetry();
        Testing.ResetForTests();
    }
}
