// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

namespace Provide.Telemetry;

public interface ICounter
{
    void Add(long value, IReadOnlyDictionary<string, object?>? attributes = null);
    long Value { get; }
}

/// <summary>A counter whose increments may be fractional, such as seconds of CPU time.</summary>
public interface IFloatCounter
{
    void Add(double value, IReadOnlyDictionary<string, object?>? attributes = null);
    double Value { get; }
}

/// <summary>A meter that supports <see cref="IFloatCounter"/>.</summary>
/// <remarks>
/// Separate from <see cref="IMeter"/> so a meter written against the original
/// interface keeps compiling; without it, float counters are in-process only.
/// </remarks>
public interface IFloatCounterMeter
{
    IFloatCounter CreateFloatCounter(string name, string? description = null, string? unit = null);
}

public interface IGauge
{
    void Set(double value, IReadOnlyDictionary<string, object?>? attributes = null);
    double Value { get; }
}

public interface IHistogram
{
    void Record(double value, IReadOnlyDictionary<string, object?>? attributes = null);
    long Count { get; }
    double Sum { get; }
}

/// <summary>A meter that supports histogram bucket boundaries.</summary>
/// <remarks>
/// Separate from <see cref="IMeter"/> so a meter written against the original
/// interface keeps compiling; without it, histograms keep the default buckets.
/// </remarks>
public interface IBoundariesMeter
{
    /// <param name="boundaries">Finite, strictly increasing and not empty.</param>
    IHistogram CreateHistogram(
        string name, IReadOnlyList<double> boundaries, string? description = null, string? unit = null);
}

public interface IMeter
{
    ICounter CreateCounter(string name, string? description = null, string? unit = null);
    IGauge CreateGauge(string name, string? description = null, string? unit = null);
    IHistogram CreateHistogram(string name, string? description = null, string? unit = null);
}

/// <summary>In-process counter used when no backend meter is installed.</summary>
public sealed class FallbackCounter : ICounter
{
    private readonly string _name;
    private long _value;

    public FallbackCounter(string name = "counter") => _name = name;

    public long Value => Interlocked.Read(ref _value);

    public void Add(long value, IReadOnlyDictionary<string, object?>? attributes = null)
    {
        var admission = SignalPipeline.Admit(Signals.Metrics, _name);
        if (!admission.Admitted) return;
        try
        {
            Interlocked.Add(ref _value, value);
            Health.RecordEmitted(Signals.Metrics);
        }
        finally
        {
            admission.Release();
        }
    }
}

/// <summary>In-process float counter used when no backend meter is installed.</summary>
public sealed class FallbackFloatCounter : IFloatCounter
{
    private readonly string _name;
    private readonly AtomicDouble _value = new();

    public FallbackFloatCounter(string name = "counter") => _name = name;

    public double Value => _value.Read();

    public void Add(double value, IReadOnlyDictionary<string, object?>? attributes = null)
    {
        var admission = SignalPipeline.Admit(Signals.Metrics, _name);
        if (!admission.Admitted) return;
        try
        {
            _value.Add(value);
            Health.RecordEmitted(Signals.Metrics);
        }
        finally
        {
            admission.Release();
        }
    }
}

/// <summary>In-process gauge used when no backend meter is installed.</summary>
public sealed class FallbackGauge : IGauge
{
    private readonly string _name;
    private readonly AtomicDouble _value = new();

    public FallbackGauge(string name = "gauge") => _name = name;

    public double Value => _value.Read();

    public void Set(double value, IReadOnlyDictionary<string, object?>? attributes = null)
    {
        var admission = SignalPipeline.Admit(Signals.Metrics, _name);
        if (!admission.Admitted) return;
        try
        {
            _value.Write(value);
            Health.RecordEmitted(Signals.Metrics);
        }
        finally
        {
            admission.Release();
        }
    }
}

/// <summary>In-process histogram used when no backend meter is installed.</summary>
public sealed class FallbackHistogram : IHistogram
{
    private readonly string _name;
    private readonly AtomicDouble _sum = new();
    private long _count;

    public FallbackHistogram(string name = "histogram") => _name = name;

    public long Count => Interlocked.Read(ref _count);

    public double Sum => _sum.Read();

    public void Record(double value, IReadOnlyDictionary<string, object?>? attributes = null)
    {
        var admission = SignalPipeline.Admit(Signals.Metrics, _name);
        if (!admission.Admitted) return;
        try
        {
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

/// <remarks>
/// Description and unit are accepted for signature parity with the OTel meter
/// and dropped: the in-process instruments are never exported, so there is
/// nowhere for the metadata to go.
/// </remarks>
public sealed class FallbackMeter : IMeter
{
    public ICounter CreateCounter(string name, string? description = null, string? unit = null) =>
        new FallbackCounter(name);

    public IGauge CreateGauge(string name, string? description = null, string? unit = null) =>
        new FallbackGauge(name);

    public IHistogram CreateHistogram(string name, string? description = null, string? unit = null) =>
        new FallbackHistogram(name);
}

public static class Metrics
{
    private static readonly FallbackMeter Fallback = new();

    public static IMeter GetMeter(string name = "")
    {
        Setup.EnsureLazyInit();
        return Setup.CurrentBackend?.GetMeter(name) ?? Fallback;
    }

    public static ICounter Counter(string name, string? description = null, string? unit = null) =>
        GetMeter().CreateCounter(name, description, unit);

    /// <summary>Create a counter whose increments may be fractional.</summary>
    public static IFloatCounter FloatCounter(string name, string? description = null, string? unit = null) =>
        GetMeter() is IFloatCounterMeter meter
            ? meter.CreateFloatCounter(name, description, unit)
            : new FallbackFloatCounter(name);

    public static IGauge Gauge(string name, string? description = null, string? unit = null) =>
        GetMeter().CreateGauge(name, description, unit);

    public static IHistogram Histogram(string name, string? description = null, string? unit = null) =>
        GetMeter().CreateHistogram(name, description, unit);

    /// <summary>Create a histogram with its own bucket boundaries.</summary>
    /// <param name="boundaries">
    /// The upper bounds of the finite buckets, ascending; the +Inf bucket is
    /// always added. Boundaries that are not strictly increasing and finite are
    /// ignored with a warning, leaving the default buckets.
    /// </param>
    public static IHistogram Histogram(
        string name, IReadOnlyList<double> boundaries, string? description = null, string? unit = null)
    {
        ArgumentNullException.ThrowIfNull(boundaries);
        var meter = GetMeter();
        return UsableBoundaries(name, boundaries) && meter is IBoundariesMeter bounded
            ? bounded.CreateHistogram(name, boundaries, description, unit)
            : meter.CreateHistogram(name, description, unit);
    }

    private static bool UsableBoundaries(string name, IReadOnlyList<double> boundaries)
    {
        if (boundaries.Count == 0) return false;
        if (boundaries.All(double.IsFinite) && boundaries.Zip(boundaries.Skip(1)).All(p => p.First < p.Second)) return true;
        Setup.Warn("metrics.histogram.invalid_boundaries", new Dictionary<string, object?>(StringComparer.Ordinal)
        {
            ["instrument"] = name,
            ["boundaries"] = string.Join(", ", boundaries),
        });
        return false;
    }

    /// <summary>Register <paramref name="callback"/> as a monotonic counter reporting cumulative totals.</summary>
    /// <remarks>
    /// Binds to the provider live now: created before setup, or with no
    /// provider, the callback never runs and the handle is inert.
    /// </remarks>
    public static ObservableInstrument ObservableCounter(
        string name, Func<IEnumerable<Observation>> callback, string? description = null, string? unit = null) =>
        GetMeter() is IObservableMeter meter
            ? meter.CreateObservableCounter(name, callback, description, unit)
            : new ObservableInstrument(name, callback);

    /// <summary>Register <paramref name="callback"/> as a gauge; a series it stops reporting disappears.</summary>
    public static ObservableInstrument ObservableGauge(
        string name, Func<IEnumerable<Observation>> callback, string? description = null, string? unit = null) =>
        GetMeter() is IObservableMeter meter
            ? meter.CreateObservableGauge(name, callback, description, unit)
            : new ObservableInstrument(name, callback);

    /// <summary>Register <paramref name="callback"/> as a non-monotonic sum.</summary>
    public static ObservableInstrument ObservableUpDownCounter(
        string name, Func<IEnumerable<Observation>> callback, string? description = null, string? unit = null) =>
        GetMeter() is IObservableMeter meter
            ? meter.CreateObservableUpDownCounter(name, callback, description, unit)
            : new ObservableInstrument(name, callback);

    /// <summary>Register several observable instruments behind one callback.</summary>
    /// <remarks>
    /// The callback runs once per collection and every instrument reports from
    /// that one result, for a host whose metrics come from one snapshot. It maps
    /// an instrument's name to its observations; a missing name reports nothing.
    /// Like the single observables, a group created before setup is inert.
    /// </remarks>
    public static ObservableInstrumentGroup ObservableGroup(
        IReadOnlyList<ObservableSpec> specs, Func<IReadOnlyDictionary<string, IEnumerable<Observation>>> callback) =>
        GetMeter() is IObservableGroupMeter meter
            ? meter.CreateObservableGroup(specs, callback)
            : new ObservableInstrumentGroup(specs, callback);
}
