// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using Provide.Telemetry;
using Xunit;

namespace Provide.Telemetry.OpenTelemetry.Tests.Prometheus;

/// <summary>NoTranslation serves names exactly as written (prometheus_metrics.exact_names).</summary>
[Collection("OpenTelemetry")]
public sealed class ExactNamesTests : PromTestBase
{
    // Prometheus 3 negotiates UTF-8 names; an older scraper must see the same
    // thing for a name that is already a valid Prometheus one.
    [Theory]
    [InlineData(null)]
    [InlineData("text/plain;version=1.0.0;escaping=allow-utf-8")]
    public void NoSuffixIsAddedAndNothingIsCollapsed(string? accept)
    {
        var config = PromConfig();
        config.Metrics.Prometheus.Translation = "NoTranslation";
        ProvideTelemetry.SetupTelemetry(config);
        ProvideTelemetry.Counter("app_requests", unit: "By").Add(1);
        ProvideTelemetry.FloatCounter("app_cpu", unit: "s").Add(0.5);
        ProvideTelemetry.Counter("app__jobs_total").Add(2);
        ProvideTelemetry.Gauge("app_load", unit: "1").Set(3);
        ProvideTelemetry.Gauge("app_temperature", unit: "Cel").Set(4);
        ProvideTelemetry.Histogram("app_latency", [1], unit: "s").Record(0.5);
        ProvideTelemetry.ObservableGroup(
            [new ObservableSpec("app__group", ObservableKind.Counter, Unit: "ms")],
            () => new Dictionary<string, IEnumerable<Observation>> { ["app__group"] = [new Observation(5)] });

        var names = Scrape(accept).Split('\n')
            .Where(l => l.StartsWith("app", StringComparison.Ordinal));
        Assert.Equal(
            [
                "app__group 5",
                "app__jobs_total 2",
                "app_cpu 0.5",
                "app_latency_bucket{le=\"1\"} 1",
                "app_latency_bucket{le=\"+Inf\"} 1",
                "app_latency_sum 0.5",
                "app_latency_count 1",
                "app_load 3",
                "app_requests 1",
                "app_temperature 4",
            ],
            names);
    }
}
