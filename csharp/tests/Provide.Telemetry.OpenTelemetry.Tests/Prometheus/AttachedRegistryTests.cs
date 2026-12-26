// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Text;

using Provide.Telemetry;
using Provide.Telemetry.OpenTelemetry.Prometheus;
using Xunit;

using Prom = global::Prometheus;

namespace Provide.Telemetry.OpenTelemetry.Tests.Prometheus;

/// <summary>Host registries and the runtime series on the SDK's endpoint.</summary>
[Collection("OpenTelemetry")]
public sealed class AttachedRegistryTests : PromTestBase
{
    private static (Prom.CollectorRegistry Registry, Prom.MetricFactory Factory) NewRegistry()
    {
        var registry = Prom.Metrics.NewCustomRegistry();
        return (registry, Prom.Metrics.WithCustomRegistry(registry));
    }

    private static Prom.CollectorRegistry WithGauge(string name, double value)
    {
        var (registry, factory) = NewRegistry();
        factory.CreateGauge(name, "h").Set(value);
        return registry;
    }

    private int Count(string message) => Warnings.Count(w => w.Message == message);

    [Fact]
    public void FollowsTheSdkFamiliesInTheOrderAttached_AndIsReadAfresh()
    {
        ProvideTelemetry.SetupTelemetry(PromConfig());
        ProvideTelemetry.Gauge("sdk.gauge").Set(1);
        var (first, factory) = NewRegistry();
        var gauge = factory.CreateGauge("z_host", "Host");
        var second = WithGauge("a_host", 7);
        PrometheusMetrics.AttachPrometheusRegistry(first);
        PrometheusMetrics.AttachPrometheusRegistry(second);
        PrometheusMetrics.AttachPrometheusRegistry(first);
        gauge.Set(5);

        // The last health family, then the registries, and nothing after them.
        const string sdk = "\nprovide_telemetry_reserved_field_replacements_total 0\n";
        static string With(double z) =>
            $"{sdk}# HELP z_host Host\n# TYPE z_host gauge\nz_host {z}\n# HELP a_host h\n# TYPE a_host gauge\na_host 7\n";
        Assert.EndsWith(With(5), Scrape());
        gauge.Set(6);
        Assert.EndsWith(With(6), Encoding.UTF8.GetString(PrometheusMetrics.MetricsHandler("GET").Body));

        PrometheusMetrics.DetachPrometheusRegistry(first);
        PrometheusMetrics.DetachPrometheusRegistry(first);
        Assert.EndsWith(sdk + "# HELP a_host h\n# TYPE a_host gauge\na_host 7\n", Scrape());
        Assert.Empty(Warnings);
    }

    [Fact]
    public void ServedAloneWhereAScrapeWouldAnswer503()
    {
        const string alone = "# HELP host h\n# TYPE host gauge\nhost 1\n";
        var registry = WithGauge("host", 1);
        PrometheusMetrics.AttachPrometheusRegistry(registry);
        var response = PrometheusMetrics.MetricsHandler("GET");
        Assert.Equal((200, alone), (response.Status, Encoding.UTF8.GetString(response.Body)));

        ProvideTelemetry.SetupTelemetry(PromConfig());
        Assert.Contains("provide_telemetry_emitted_total", Scrape());
        ProvideTelemetry.ShutdownTelemetry();
        Assert.Equal(alone, Scrape());

        PrometheusMetrics.DetachPrometheusRegistry(registry);
        Assert.Equal(503, PrometheusMetrics.MetricsHandler("GET").Status);
        Assert.Throws<ArgumentNullException>(() => PrometheusMetrics.AttachPrometheusRegistry(null!));
        Assert.Throws<ArgumentNullException>(() => PrometheusMetrics.DetachPrometheusRegistry(null!));
    }

    [Fact]
    public void AFamilyAlreadyServedIsLeftOut_WithOneWarningPerName()
    {
        ProvideTelemetry.SetupTelemetry(PromConfig());
        ProvideTelemetry.Gauge("shared").Set(1);
        var (first, factory) = NewRegistry();
        factory.CreateGauge("shared", "h").Set(2);
        factory.CreateGauge("host", "h").Set(3);
        PrometheusMetrics.RegisterHealthMetrics(first);
        PrometheusMetrics.AttachPrometheusRegistry(first);
        PrometheusMetrics.AttachPrometheusRegistry(WithGauge("host", 4));

        for (var i = 0; i < 2; i++)
        {
            var lines = Scrape().Split('\n');
            Assert.Equal(["shared 1"], lines.Where(l => l.StartsWith("shared", StringComparison.Ordinal)));
            Assert.Equal(["host 3"], lines.Where(l => l.StartsWith("host", StringComparison.Ordinal)));
            var types = lines.Where(l => l.StartsWith("# TYPE ", StringComparison.Ordinal)).ToList();
            Assert.Equal(types.Count, types.Distinct().Count());
        }
        // Eleven health families, "shared" and "host".
        Assert.Equal(13, Count("metrics.prometheus.duplicate_family"));
        Assert.Equal(13, Warnings.Count);
        Assert.Equal(13, Warnings.Select(w => w.Fields["name"]).Distinct().Count());
        Assert.Contains(Warnings, w => (string?)w.Fields["name"] == "shared");
    }

    [Fact]
    public void ARegistryThatFailsIsLeftOut_WithOneWarningEach()
    {
        var (bad, good) = (WithGauge("bad", 1), WithGauge("good", 1));
        PrometheusMetrics.AttachPrometheusRegistry(bad);
        PrometheusMetrics.AttachPrometheusRegistry(good);
        AttachedRegistries.Export = async (registry, stream) =>
        {
            await AttachedRegistries.DefaultExport(registry, stream);
            if (registry == bad) throw new InvalidOperationException("boom");
        };
        for (var i = 0; i < 2; i++) Assert.Equal("# HELP good h\n# TYPE good gauge\ngood 1\n", Scrape());
        var warning = Assert.Single(Warnings);
        Assert.Equal("metrics.prometheus.registry_failed", warning.Message);
        Assert.Equal("boom", warning.Fields["error"]);
        // Attached anew, it warns anew.
        PrometheusMetrics.DetachPrometheusRegistry(bad);
        PrometheusMetrics.AttachPrometheusRegistry(bad);
        Scrape();
        Assert.Equal(2, Count("metrics.prometheus.registry_failed"));
    }

    [Fact]
    public void LabelsAndHelpSurviveWhateverTheyHold()
    {
        var (registry, factory) = NewRegistry();
        factory.CreateCounter("odd_total", "one\n# HELP fake two\\three", "l")
            .WithLabels("a b{c=\"d\"}\\\n# HELP z z").Inc(1.5);
        factory.CreateHistogram("h", "", new Prom.HistogramConfiguration { Buckets = [1] }).Observe(0.5);
        factory.CreateSummary("s", "sum").Observe(2);
        factory.CreateGauge("silent", "no series", "l");
        PrometheusMetrics.AttachPrometheusRegistry(registry);
        Assert.Equal(
            "# HELP odd_total one\\n# HELP fake two\\\\three\n# TYPE odd_total counter\n" +
            "odd_total{l=\"a b{c=\\\"d\\\"}\\\\\\n# HELP z z\"} 1.5\n" +
            "# HELP h \n# TYPE h histogram\nh_sum 0.5\nh_count 1\nh_bucket{le=\"1\"} 1\nh_bucket{le=\"+Inf\"} 1\n" +
            "# HELP s sum\n# TYPE s summary\ns_sum 2\ns_count 1\n" +
            "# HELP silent no series\n# TYPE silent gauge\n",
            Scrape());
    }

    [Fact]
    public void AnEmptyRegistryAddsNothing()
    {
        PrometheusMetrics.AttachPrometheusRegistry(NewRegistry().Registry);
        Assert.Equal("", Scrape());
        Assert.Empty(Warnings);
    }

    private sealed class NeverRuns : SynchronizationContext
    {
        public override void Post(SendOrPostCallback d, object? state)
        {
        }
    }

    [Fact]
    public async Task ACallbackThatAwaitsDoesNotDeadlockUnderASynchronizationContext()
    {
        var (registry, factory) = NewRegistry();
        var gauge = factory.CreateGauge("slow", "h");
        registry.AddBeforeCollectCallback(async _ =>
        {
            await Task.Yield();
            gauge.Set(9);
        });
        PrometheusMetrics.AttachPrometheusRegistry(registry);
        // Continuations posted to this context are lost, as they are while a UI
        // thread blocks on the scrape.
        var scrape = Task.Factory.StartNew(() =>
        {
            SynchronizationContext.SetSynchronizationContext(new NeverRuns());
            return Scrape();
        }, CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default);
        Assert.Contains("slow 9\n", await scrape.WaitAsync(TimeSpan.FromSeconds(30)));
    }

    [Fact]
    public void RuntimeSeries_AreServedBetweenTheSdkAndAttachedRegistries_UntilShutdown()
    {
        var (host, factory) = NewRegistry();
        Prom.DotNetStats.Register(host);
        factory.CreateGauge("host", "h").Set(1);
        var config = PromConfig();
        config.Metrics.Prometheus.Runtime = true;
        ProvideTelemetry.SetupTelemetry(config);
        var body = Scrape();
        Assert.Contains("# TYPE process_cpu_seconds_total counter\n", body);
        Assert.Contains("\ndotnet_total_memory_bytes ", body);
        Assert.Contains("\ndotnet_collection_count_total{generation=\"0\"} ", body);

        PrometheusMetrics.AttachPrometheusRegistry(host);
        var order = Scrape().Split('\n').Where(l => l.StartsWith("# TYPE ", StringComparison.Ordinal))
            .Select(l => l.Split(' ')[2]).ToList();
        Assert.Equal(order.Count, order.Distinct().Count());
        Assert.InRange(
            order.IndexOf("process_cpu_seconds_total"),
            order.IndexOf("provide_telemetry_reserved_field_replacements_total") + 1,
            order.IndexOf("host") - 1);
        Assert.Equal("host", order[^1]);

        ProvideTelemetry.ShutdownTelemetry();
        PrometheusMetrics.DetachPrometheusRegistry(host);
        Assert.Equal(503, PrometheusMetrics.MetricsHandler("GET").Status);
    }

    [Fact]
    public void RuntimeSeries_AreOffByDefault()
    {
        ProvideTelemetry.SetupTelemetry(PromConfig());
        Assert.DoesNotContain("process_cpu_seconds_total", Scrape());
    }
}
