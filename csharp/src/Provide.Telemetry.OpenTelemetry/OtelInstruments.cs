// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Diagnostics;
using System.Diagnostics.Metrics;

using Provide.Telemetry;

namespace Provide.Telemetry.OpenTelemetry;

internal sealed class OtelTracer : ITracer
{
    private readonly ActivitySource _source;

    public OtelTracer(ActivitySource source, string name)
    {
        _source = source;
        _ = name;
    }

    public ISpan StartSpan(string name) => StartSpan(name, new SpanOptions());

    public ISpan StartSpan(string name, SpanOptions options)
    {
        // Probabilistic sampling is delegated to the SDK's ParentBased /
        // TraceIdRatioBased sampler so a span is not sampled twice; consent and
        // backpressure still apply here, as they do on the fallback path.
        var admission = SignalPipeline.Admit(Signals.Traces, name, sample: false);
        if (!admission.Admitted) return NoOpSpan.Dropped();

        try
        {
            var kind = options.Kind switch
            {
                SpanKind.Server => ActivityKind.Server,
                SpanKind.Client => ActivityKind.Client,
                _ => ActivityKind.Internal,
            };
            var links = options.Links.Count == 0 ? null : options.Links
                .Select(header => Propagation.ParseRemote(header))
                .Where(context => context != default)
                .Select(context => new ActivityLink(context))
                .ToArray();
            var activity = _source.StartActivity(name, kind, Propagation.RemoteParent(), options.Attributes, links);
            if (activity is null)
            {
                admission.Release();
                return NoOpSpan.Dropped();
            }
            Health.RecordEmitted(Signals.Traces);
            var scope = Context.PushTraceContext(activity.TraceId.ToString(), activity.SpanId.ToString());
            return new OtelSpan(activity, admission, scope);
        }
        catch
        {
            admission.Release();
            throw;
        }
    }
}

internal sealed class OtelSpan : ISpan, IHttpSpan
{
    private readonly Activity _activity;
    private readonly SignalAdmission _admission;
    private readonly IDisposable _contextScope;
    private int _disposed;

    public OtelSpan(Activity activity, SignalAdmission admission, IDisposable contextScope)
    {
        _activity = activity;
        _admission = admission;
        _contextScope = contextScope;
    }

    public string TraceId => _activity.TraceId.ToString();
    public string SpanId => _activity.SpanId.ToString();
    public void SetAttribute(string key, object? value) => _activity.SetTag(key, value);
    public void RecordException(Exception ex) => _activity.AddException(ex);
    public void Rename(string name) => _activity.DisplayName = name;
    public void RecordExceptionType(string type) =>
        _activity.AddEvent(new ActivityEvent("exception", tags: new ActivityTagsCollection { ["exception.type"] = type }));

    public void SetStatus(string status, string? description = null) =>
        _activity.SetStatus(
            status.Equals("ok", StringComparison.OrdinalIgnoreCase)
                ? ActivityStatusCode.Ok
                : ActivityStatusCode.Error,
            description);

    /// <summary>
    /// End the span, restore the enclosing trace context, and return the ticket.
    /// </summary>
    /// <remarks>
    /// Idempotent: a double dispose — from an explicit call inside a
    /// <c>using</c>, say — must not release a second queue ticket or roll the
    /// context back past the span that actually owns it.
    /// </remarks>
    public void Dispose()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
        _activity.Dispose();
        _contextScope.Dispose();
        _admission.Release();
    }
}

internal sealed class OtelMeter :
    IMeter, IObservableMeter, IBoundariesMeter, IObservableGroupMeter, IFloatCounterMeter
{
    private readonly Meter _meter;
    public OtelMeter(Meter meter) => _meter = meter;

    // Unit and description ride on the instrument itself, so every exporter
    // (OTLP, and Prometheus' unit-suffixed names behind it) sees them.
    public ICounter CreateCounter(string name, string? description = null, string? unit = null) =>
        new OtelCounter(_meter.CreateCounter<long>(name, unit, description), name);

    public IFloatCounter CreateFloatCounter(string name, string? description = null, string? unit = null) =>
        new OtelFloatCounter(_meter.CreateCounter<double>(name, unit, description), name);

    public IGauge CreateGauge(string name, string? description = null, string? unit = null) =>
        new OtelGauge(_meter.CreateGauge<double>(name, unit, description), name);

    public IHistogram CreateHistogram(string name, string? description = null, string? unit = null) =>
        new OtelHistogram(_meter.CreateHistogram<double>(name, unit, description), name);

    public IHistogram CreateHistogram(
        string name, IReadOnlyList<double> boundaries, string? description = null, string? unit = null) =>
        new OtelHistogram(
            _meter.CreateHistogram(
                name, unit, description, tags: null, new InstrumentAdvice<double> { HistogramBucketBoundaries = boundaries }),
            name);

    // Each observable's OTel callback defers to ObservableInstrument.Collect,
    // which owns the gates, the failure isolation and the unregister flag:
    // System.Diagnostics.Metrics cannot remove one instrument from a Meter.
    public ObservableInstrument CreateObservableCounter(
        string name, Func<IEnumerable<Observation>> callback, string? description = null, string? unit = null) =>
        Register(new ObservableInstrument(name, callback),
            h => _meter.CreateObservableCounter(name, () => Totals(h.Collect()), unit, description));

    public ObservableInstrument CreateObservableGauge(
        string name, Func<IEnumerable<Observation>> callback, string? description = null, string? unit = null) =>
        Register(new ObservableInstrument(name, callback),
            h => _meter.CreateObservableGauge(name, () => Measurements(h.Collect()), unit, description));

    public ObservableInstrument CreateObservableUpDownCounter(
        string name, Func<IEnumerable<Observation>> callback, string? description = null, string? unit = null) =>
        Register(new ObservableInstrument(name, callback),
            h => _meter.CreateObservableUpDownCounter(name, () => Totals(h.Collect()), unit, description));

    public ObservableInstrumentGroup CreateObservableGroup(
        IReadOnlyList<ObservableSpec> specs, Func<IReadOnlyDictionary<string, IEnumerable<Observation>>> callback)
    {
        var group = new ObservableInstrumentGroup(specs, callback);
        for (var i = 0; i < group.Specs.Count; i++)
        {
            var index = i;
            var (name, kind, description, unit) = group.Specs[i];
            IEnumerable<Measurement<double>> Sum() => Totals(group.Collect(index));
            IEnumerable<Measurement<double>> Last() => Measurements(group.Collect(index));
            if (kind == ObservableKind.Counter) _meter.CreateObservableCounter(name, Sum, unit, description);
            else if (kind == ObservableKind.Gauge) _meter.CreateObservableGauge(name, Last, unit, description);
            else _meter.CreateObservableUpDownCounter(name, Sum, unit, description);
        }
        group.Attach();
        return group;
    }

    private static ObservableInstrument Register(ObservableInstrument handle, Action<ObservableInstrument> create)
    {
        create(handle);
        handle.Attach();
        return handle;
    }

    private static List<Measurement<double>> Measurements(IReadOnlyList<Observation> observations) =>
        observations.Select(o => new Measurement<double>(o.Value, OtelTagHelper.ToTagList(o.Attributes))).ToList();

    /// <summary>
    /// The measurements of a counter or up-down counter, one per series: those
    /// the cardinality limits turned into the same one are added up, as
    /// OpenTelemetry would keep only the last.
    /// </summary>
    private static List<Measurement<double>> Totals(IReadOnlyList<Observation> observations) =>
        Measurements(observations)
            .GroupBy(m => SeriesKey(m.Tags), StringComparer.Ordinal)
            .Select(series => new Measurement<double>(series.Sum(m => m.Value), series.First().Tags))
            .ToList();

    private static string SeriesKey(ReadOnlySpan<KeyValuePair<string, object?>> tags) =>
        string.Join('\n', tags.ToArray().OrderBy(t => t.Key, StringComparer.Ordinal)
            .Select(t => $"{t.Key}\0{t.Value?.GetType()}\0{Cardinality.Text(t.Value)}"));
}

internal sealed class OtelCounter : ICounter
{
    private readonly Counter<long> _counter;
    private readonly string _name;
    private long _value;

    public OtelCounter(Counter<long> counter, string name)
    {
        _counter = counter;
        _name = name;
    }

    public long Value => Interlocked.Read(ref _value);

    public void Add(long value, IReadOnlyDictionary<string, object?>? attributes = null)
    {
        // The live OTLP path runs the same admission ladder as the fallback:
        // a metric that consent or sampling rejected must not reach a collector
        // just because an exporter happens to be installed.
        var admission = SignalPipeline.Admit(Signals.Metrics, _name);
        if (!admission.Admitted) return;
        try
        {
            _counter.Add(value, OtelTagHelper.ToTagList(attributes));
            Interlocked.Add(ref _value, value);
            Health.RecordEmitted(Signals.Metrics);
        }
        finally
        {
            admission.Release();
        }
    }
}

internal sealed class OtelFloatCounter : IFloatCounter
{
    private readonly Counter<double> _counter;
    private readonly string _name;
    private readonly AtomicDouble _value = new();

    public OtelFloatCounter(Counter<double> counter, string name)
    {
        _counter = counter;
        _name = name;
    }

    public double Value => _value.Read();

    public void Add(double value, IReadOnlyDictionary<string, object?>? attributes = null)
    {
        var admission = SignalPipeline.Admit(Signals.Metrics, _name);
        if (!admission.Admitted) return;
        try
        {
            _counter.Add(value, OtelTagHelper.ToTagList(attributes));
            _value.Add(value);
            Health.RecordEmitted(Signals.Metrics);
        }
        finally
        {
            admission.Release();
        }
    }
}

internal sealed class OtelGauge : IGauge
{
    private readonly Gauge<double> _gauge;
    private readonly string _name;
    private readonly AtomicDouble _value = new();

    public OtelGauge(Gauge<double> gauge, string name)
    {
        _gauge = gauge;
        _name = name;
    }

    public double Value => _value.Read();

    public void Set(double value, IReadOnlyDictionary<string, object?>? attributes = null)
    {
        var admission = SignalPipeline.Admit(Signals.Metrics, _name);
        if (!admission.Admitted) return;
        try
        {
            _gauge.Record(value, OtelTagHelper.ToTagList(attributes));
            _value.Write(value);
            Health.RecordEmitted(Signals.Metrics);
        }
        finally
        {
            admission.Release();
        }
    }
}

internal sealed class OtelHistogram : IHistogram
{
    private readonly Histogram<double> _histogram;
    private readonly string _name;
    private readonly AtomicDouble _sum = new();
    private long _count;

    public OtelHistogram(Histogram<double> histogram, string name)
    {
        _histogram = histogram;
        _name = name;
    }

    public long Count => Interlocked.Read(ref _count);
    public double Sum => _sum.Read();

    public void Record(double value, IReadOnlyDictionary<string, object?>? attributes = null)
    {
        var admission = SignalPipeline.Admit(Signals.Metrics, _name);
        if (!admission.Admitted) return;
        try
        {
            _histogram.Record(value, OtelTagHelper.ToTagList(attributes));
            Interlocked.Increment(ref _count);
            _sum.Add(value);
            Health.RecordEmitted(Signals.Metrics);
        }
        finally
        {
            admission.Release();
        }
    }
}

internal static class OtelTagHelper
{
    /// <summary>The attributes of one measurement, with the registered cardinality limits applied.</summary>
    internal static TagList ToTagList(IReadOnlyDictionary<string, object?>? attributes)
    {
        var tags = new TagList();
        if (attributes is null) return tags;
        foreach (var (key, value) in attributes) tags.Add(key, Cardinality.GuardValue(key, value));
        return tags;
    }
}
