// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using Provide.Telemetry;
using Xunit;

namespace Provide.Telemetry.OpenTelemetry.Tests.Prometheus;

/// <summary>Observable groups on a real provider (prometheus_metrics.observable_groups).</summary>
[Collection("OpenTelemetry")]
public sealed class ObservableGroupScrapeTests : PromTestBase
{
    private static readonly ObservableSpec[] Pool =
    [
        new("pool.checkouts", ObservableKind.Counter, "Checkouts", "s"),
        new("pool.size", ObservableKind.Gauge, "Size", "By"),
        new("pool.waiting", ObservableKind.UpDownCounter),
    ];

    private static IEnumerable<Observation> One(double value, string? key = null) =>
        [new Observation(value, key is null ? null : new Dictionary<string, object?> { ["k"] = key })];

    [Fact]
    public void EveryInstrumentReportsOneSnapshotPerScrape()
    {
        ProvideTelemetry.SetupTelemetry(PromConfig());
        var calls = 0;
        var group = ProvideTelemetry.ObservableGroup(Pool, () =>
        {
            calls++;
            var result = new Dictionary<string, IEnumerable<Observation>>
            {
                ["pool.checkouts"] = One(10 * calls),
                ["pool.size"] = calls == 1 ? [.. One(1, "a"), .. One(2, "b")] : One(1, "a"),
            };
            if (calls == 1) result["pool.waiting"] = One(-3);
            return result;
        });
        Assert.True(group.Registered);

        var body = Scrape();
        Assert.Contains("# HELP pool_checkouts_seconds_total Checkouts\n# TYPE pool_checkouts_seconds_total counter\npool_checkouts_seconds_total 10\n", body);
        Assert.Contains("# HELP pool_size_bytes Size\n# TYPE pool_size_bytes gauge\n", body);
        Assert.Contains("pool_size_bytes{k=\"b\"} 2\n", body);
        Assert.Contains("# TYPE pool_waiting gauge\npool_waiting -3\n", body);
        Assert.Equal(1, calls);

        // What the second result leaves out is gone: one series, and one instrument.
        body = Scrape();
        Assert.Equal(2, calls);
        Assert.Contains("pool_checkouts_seconds_total 20\n", body);
        Assert.Contains("pool_size_bytes{k=\"a\"} 1\n", body);
        Assert.DoesNotContain("k=\"b\"", body);
        Assert.DoesNotContain("\npool_waiting ", body);

        group.Unregister();
        Assert.DoesNotContain("\npool_checkouts_seconds_total ", Scrape());
        Assert.Equal(2, calls);
    }

    [Fact]
    public void EachReaderRunsTheCallbackOncePerCollection()
    {
        using var collector = new FakeOtlpCollector();
        var config = PromConfig();
        config.Metrics.Exporters = ["otlp", "prometheus"];
        config.Metrics.OtlpEndpoint = collector.Endpoint;
        ProvideTelemetry.SetupTelemetry(config);
        var calls = 0;
        ProvideTelemetry.ObservableGroup(Pool, () =>
        {
            calls++;
            return Pool.ToDictionary(s => s.Name, _ => One(calls));
        });
        Scrape();
        Assert.Equal(1, calls);
        ProvideTelemetry.FlushTelemetry(TimeSpan.FromSeconds(5));
        var afterFlush = calls;
        // A flush collects once for each reader.
        Assert.InRange(afterFlush, 2, 3);
        Assert.Contains($"pool_waiting {afterFlush + 1}\n", Scrape());
        Assert.Equal(afterFlush + 1, calls);
    }

    [Fact]
    public void FailuresAndUnknownNamesWarnOncePerGroup()
    {
        var config = PromConfig();
        config.Logging.Format = "json";
        ProvideTelemetry.SetupTelemetry(config);
        ProvideTelemetry.ObservableGroup(Pool, () => throw new InvalidOperationException("boom"));
        ProvideTelemetry.ObservableGroup(
            [new("x", ObservableKind.Gauge), new("y", ObservableKind.Gauge)],
            () => new Dictionary<string, IEnumerable<Observation>>
            {
                ["x"] = One(1),
                ["typo"] = One(2),
                ["typo2"] = One(3),
            });
        var stderr = StderrOf(() =>
        {
            for (var i = 0; i < 3; i++)
            {
                var body = Scrape();
                Assert.Contains("\nx 1\n", body);
                Assert.DoesNotContain("typo", body);
                Assert.DoesNotContain("\npool_", body);
            }
        })!;
        Assert.Equal(1, stderr.Split("metrics.observable_callback_failed").Length - 1);
        Assert.Contains("\"instrument\":\"pool.checkouts,pool.size,pool.waiting\"", stderr);
        Assert.Contains("\"error\":\"boom\"", stderr);
        Assert.Equal(1, stderr.Split("metrics.observable_group.unknown_instrument").Length - 1);
        Assert.Contains("\"instrument\":\"typo,typo2\"", stderr);
        Assert.Contains("\"group\":\"x,y\"", stderr);
        Assert.Contains("\"logger_name\":\"provide.telemetry.metrics\"", stderr);
    }
}
