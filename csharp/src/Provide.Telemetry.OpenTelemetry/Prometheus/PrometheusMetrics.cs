// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using Provide.Telemetry.OpenTelemetry.Prometheus;

namespace Provide.Telemetry.OpenTelemetry;

/// <summary>One rendered collection: the exposition body and its content type.</summary>
public sealed record PrometheusPayload(byte[] Body, string ContentType);

/// <summary>A framework-neutral HTTP response for one scrape.</summary>
public sealed record PrometheusResponse(int Status, IReadOnlyList<KeyValuePair<string, string>> Headers, byte[] Body);

/// <summary>
/// The Tier 2 Prometheus pull surface (<c>prometheus_metrics</c> in spec/telemetry-api.yaml).
/// </summary>
/// <remarks>
/// Both read the pull reader setup attaches when <c>OTEL_METRICS_EXPORTER</c>
/// includes <c>prometheus</c> (or the listener is requested). Each call runs
/// one collection — observable callbacks, then the health families.
/// </remarks>
public static class PrometheusMetrics
{
    /// <summary>
    /// Render one collection in the Prometheus text format.
    /// </summary>
    /// <param name="accept">The scraper's Accept header; <c>escaping=allow-utf-8</c> allows UTF-8 names.</param>
    /// <exception cref="TelemetryError">
    /// Before setup, after shutdown, with metrics disabled, without the
    /// Prometheus reader, or when the host owns the MeterProvider; the message
    /// names which. Never thrown while a registry is attached.
    /// </exception>
    public static PrometheusPayload RenderPrometheus(string? accept = null) => PrometheusEndpoint.Render(accept);

    /// <summary>
    /// Answer one scrape: 200 with the exposition for GET and HEAD, 405 for any
    /// other method, and 503 with a one-line reason when there is nothing to serve.
    /// </summary>
    /// <remarks>
    /// Framework-neutral so any server can mount it: copy the status, headers
    /// and body onto the host's response. For ASP.NET Core,
    /// <c>app.MapMethods(path, ["GET", "HEAD"], ctx => …)</c> around this call.
    /// </remarks>
    public static PrometheusResponse MetricsHandler(string method, string? accept = null)
    {
        ArgumentNullException.ThrowIfNull(method);
        return PrometheusEndpoint.ResponseFor(method, accept);
    }

    /// <summary>
    /// Serve the <c>provide_telemetry_*</c> health series from a prometheus-net
    /// registry the host owns, for a host that scrapes its own registry rather
    /// than <see cref="MetricsHandler"/>.
    /// </summary>
    /// <remarks>
    /// The series are read from a fresh health snapshot at each scrape, whether
    /// or not setup has run. prometheus-net returns the existing metric for a
    /// name it already has, so a second call changes nothing.
    /// </remarks>
    /// <param name="registry">The host's registry.</param>
    /// <param name="prefix">
    /// Put in front of every name verbatim, so include the separator (<c>myapp_</c>).
    /// </param>
    public static void RegisterHealthMetrics(global::Prometheus.CollectorRegistry registry, string prefix = "")
    {
        ArgumentNullException.ThrowIfNull(registry);
        ArgumentNullException.ThrowIfNull(prefix);
        PrometheusHostRegistry.Register(registry, prefix);
    }

    /// <summary>
    /// Serve a prometheus-net registry the host owns from this endpoint too:
    /// <see cref="MetricsHandler"/>, <see cref="RenderPrometheus"/> and the listener.
    /// </summary>
    /// <remarks>
    /// Its families follow the SDK's, under their own names, read afresh at each
    /// scrape. It works before setup and after shutdown, when the registry is
    /// served alone instead of a 503. A family name already served is left out,
    /// with one warning. Attaching a registry twice is a no-op.
    /// <para>
    /// prometheus-net's default registry also republishes every .NET
    /// <c>Meter</c>, this SDK's included, under its own names; attach a custom
    /// registry, or suppress that with <c>Metrics.SuppressDefaultMetrics</c>.
    /// </para>
    /// </remarks>
    public static void AttachPrometheusRegistry(global::Prometheus.CollectorRegistry registry)
    {
        ArgumentNullException.ThrowIfNull(registry);
        AttachedRegistries.Attach(registry);
    }

    /// <summary>Stop serving a registry; a no-op for one that is not attached.</summary>
    public static void DetachPrometheusRegistry(global::Prometheus.CollectorRegistry registry)
    {
        ArgumentNullException.ThrowIfNull(registry);
        AttachedRegistries.Detach(registry);
    }
}
