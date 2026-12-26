// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Text;

using Provide.Telemetry;
using Provide.Telemetry.OpenTelemetry.Prometheus;

namespace Provide.Telemetry.OpenTelemetry.Tests.Prometheus;

/// <summary>RegisterHealthMetrics: the health series in a prometheus-net registry the host owns.</summary>
[Collection("OpenTelemetry")]
public sealed class HostRegistryTests : PromTestBase
{
    private static async Task<string> Export(global::Prometheus.CollectorRegistry registry)
    {
        using var stream = new MemoryStream();
        await registry.CollectAndExportAsTextAsync(stream);
        return Encoding.UTF8.GetString(stream.ToArray());
    }

    private static IEnumerable<string> Lines(string text, bool types) =>
        text.Split('\n').Where(l => types ? l.StartsWith("# TYPE") : l.Length > 0 && l[0] != '#').Order(StringComparer.Ordinal);

    [Theory]
    [InlineData("")]
    [InlineData("myapp_")]
    public async Task ServesWhatTheHandlerServes(string prefix)
    {
        var registry = global::Prometheus.Metrics.NewCustomRegistry();
        PrometheusMetrics.RegisterHealthMetrics(registry, prefix);
        // Changes after registration show: each scrape reads a fresh snapshot.
        ProvideTelemetry.Counter("c").Add(1);
        Health.SetSetupError("boom");

        var host = await Export(registry);
        var handler = PrometheusRender.Render(PrometheusHealth.Families(Health.GetHealthSnapshot()));
        Assert.Equal(Lines(handler, types: false).Select(l => prefix + l), Lines(host, types: false));
        Assert.Equal(Lines(handler, types: true).Select(l => l.Replace("provide", prefix + "provide")), Lines(host, types: true));
        Assert.Contains(prefix + "provide_telemetry_emitted_total{signal=\"metrics\"} 1\n", host);
        Assert.Contains(prefix + "provide_telemetry_setup_error 1\n", host);
        Assert.Contains($"# HELP {prefix}provide_telemetry_setup_error \n", host);
        Assert.Contains($"# HELP {prefix}provide_telemetry_emitted_total \n", host);
    }

    [Fact]
    public async Task ASecondCallChangesNothing_AndNullsAreRefused()
    {
        var registry = global::Prometheus.Metrics.NewCustomRegistry();
        PrometheusMetrics.RegisterHealthMetrics(registry);
        var once = await Export(registry);
        PrometheusMetrics.RegisterHealthMetrics(registry);
        Assert.Equal(once, await Export(registry));
        Assert.Throws<ArgumentNullException>(() => PrometheusMetrics.RegisterHealthMetrics(null!));
        Assert.Throws<ArgumentNullException>(() => PrometheusMetrics.RegisterHealthMetrics(registry, null!));
    }
}
