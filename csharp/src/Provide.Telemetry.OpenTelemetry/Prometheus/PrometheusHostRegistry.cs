// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using global::Prometheus;

using Provide.Telemetry;

namespace Provide.Telemetry.OpenTelemetry.Prometheus;

/// <summary>
/// The health families in a prometheus-net registry the host owns
/// (<c>prometheus_metrics.host_registry</c>).
/// </summary>
/// <remarks>
/// prometheus-net has no custom collectors, so these are ordinary counters and
/// gauges brought up to date by a callback that runs before each collection.
/// </remarks>
internal static class PrometheusHostRegistry
{
    public static void Register(CollectorRegistry registry, string prefix)
    {
        var factory = global::Prometheus.Metrics.WithCustomRegistry(registry);
        // Families come back in a fixed order, so each setter reads its own by position.
        var setters = PrometheusHealth.Families(Health.GetHealthSnapshot())
            .Select(family => Setter(factory, prefix, family))
            .ToArray();
        registry.AddBeforeCollectCallback(() =>
        {
            var families = PrometheusHealth.Families(Health.GetHealthSnapshot());
            for (var i = 0; i < setters.Length; i++)
            {
                foreach (var sample in families[i].Samples) setters[i](sample);
            }
        });
    }

    private static Action<Sample> Setter(MetricFactory factory, string prefix, Family family)
    {
        string[] labels = [.. family.Samples[0].Labels.Keys];
        if (family.Kind == "counter")
        {
            var counter = factory.CreateCounter(prefix + family.Name, "", labels);
            return s => counter.WithLabels([.. s.Labels.Values]).IncTo(s.Value);
        }
        var gauge = factory.CreateGauge(prefix + family.Name, "", labels);
        return s => gauge.WithLabels([.. s.Labels.Values]).Set(s.Value);
    }
}
