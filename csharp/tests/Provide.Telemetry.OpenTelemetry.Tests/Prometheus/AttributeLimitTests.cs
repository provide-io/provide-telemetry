// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using Provide.Telemetry;
using Xunit;

namespace Provide.Telemetry.OpenTelemetry.Tests.Prometheus;

/// <summary>Cardinality limits reach every instrument (prometheus_metrics.attribute_limits).</summary>
[Collection("OpenTelemetry")]
public sealed class AttributeLimitTests : PromTestBase
{
    private static Dictionary<string, object?> User(object? id) => new() { ["user"] = id, ["free"] = id };

    [Fact]
    public void EveryInstrumentReplacesValuesOverTheLimit()
    {
        ProvideTelemetry.SetupTelemetry(PromConfig());
        ProvideTelemetry.RegisterCardinalityLimit("user", new CardinalityLimit { MaxValues = 1, TtlSeconds = 60 });
        var counter = ProvideTelemetry.Counter("m.counter");
        var floats = ProvideTelemetry.FloatCounter("m.floats");
        var gauge = ProvideTelemetry.Gauge("m.gauge");
        var histogram = ProvideTelemetry.Histogram("m.histogram");
        IEnumerable<Observation> Observe() => [new Observation(1, User(1)), new Observation(2, User(2))];
        ProvideTelemetry.ObservableGauge("m.observable", Observe);
        ProvideTelemetry.ObservableGroup(
            [new ObservableSpec("m.group", ObservableKind.Gauge)],
            () => new Dictionary<string, IEnumerable<Observation>> { ["m.group"] = Observe() });
        foreach (var id in new[] { 1, 2 })
        {
            counter.Add(id, User(id));
            floats.Add(id, User(id));
            gauge.Set(id, User(id));
            histogram.Record(id, User(id));
        }

        var body = Scrape();
        string[] samples =
            ["m_counter_total", "m_floats_total", "m_gauge", "m_histogram_sum", "m_observable", "m_group"];
        Assert.All(samples, name =>
        {
            Assert.Contains($"\n{name}{{free=\"1\",user=\"1\"}} 1\n", body);
            Assert.Contains($"\n{name}{{free=\"2\",user=\"__overflow__\"}} 2\n", body);
        });
    }

    [Fact]
    public void ObservedCountsThatOverflowAddUp_AndAGaugeKeepsTheLast()
    {
        ProvideTelemetry.SetupTelemetry(PromConfig());
        ProvideTelemetry.RegisterCardinalityLimit("vm", new CardinalityLimit { MaxValues = 1, TtlSeconds = 60 });
        static Observation Vm(double value, object vm, string host = "h") =>
            new(value, new Dictionary<string, object?> { ["vm"] = vm, ["host"] = host });
        // The last two are the same series with its attributes in another order.
        IEnumerable<Observation> Observe() =>
        [
            Vm(1, "a"), Vm(2, "b"), Vm(9, "b", "other"),
            new Observation(5, new Dictionary<string, object?> { ["host"] = "h", ["vm"] = "c" }),
        ];
        ProvideTelemetry.ObservableCounter("m.count", Observe);
        ProvideTelemetry.ObservableUpDownCounter("m.updown", Observe);
        ProvideTelemetry.ObservableGauge("m.gauge", Observe);
        ProvideTelemetry.ObservableGroup(
            [
                new ObservableSpec("g.count", ObservableKind.Counter),
                new ObservableSpec("g.updown", ObservableKind.UpDownCounter),
                new ObservableSpec("g.gauge", ObservableKind.Gauge),
            ],
            () => new Dictionary<string, IEnumerable<Observation>>
            {
                ["g.count"] = Observe(),
                ["g.updown"] = Observe(),
                ["g.gauge"] = Observe(),
            });
        Scrape();
        var body = Scrape();
        (string, int)[] expected =
        [
            ("m_count_total", 7), ("m_updown", 7), ("m_gauge", 5), ("g_count_total", 7), ("g_updown", 7), ("g_gauge", 5),
        ];
        Assert.All(expected, e =>
        {
            Assert.Contains($"\n{e.Item1}{{host=\"h\",vm=\"a\"}} 1\n", body);
            Assert.Contains($"\n{e.Item1}{{host=\"h\",vm=\"__overflow__\"}} {e.Item2}\n", body);
            Assert.Contains($"\n{e.Item1}{{host=\"other\",vm=\"__overflow__\"}} 9\n", body);
        });
    }

    [Fact]
    public void AFloatCounterServesFractions_BehindTheMetricsGates()
    {
        var config = PromConfig();
        config.Backpressure.MetricsMaxSize = 1;
        ProvideTelemetry.SetupTelemetry(config);
        var counter = ProvideTelemetry.FloatCounter("cpu.time", "CPU time", "s");
        counter.Add(0.25);
        counter.Add(1.5);
        ProvideTelemetry.SetConsentLevel(ConsentLevel.None);
        counter.Add(100);
        ProvideTelemetry.SetConsentLevel(ConsentLevel.Full);
        Assert.Equal(1.75, counter.Value);
        Assert.Equal(2, ProvideTelemetry.GetHealthSnapshot().MetricsEmitted);
        Assert.Contains(
            "# HELP cpu_time_seconds_total CPU time\n# TYPE cpu_time_seconds_total counter\ncpu_time_seconds_total 1.75\n",
            Scrape());
    }
}
