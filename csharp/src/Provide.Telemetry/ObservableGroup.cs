// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

namespace Provide.Telemetry;

/// <summary>What an instrument of an observable group reports.</summary>
public enum ObservableKind
{
    /// <summary>A monotonic counter reporting cumulative totals.</summary>
    Counter,
    Gauge,
    /// <summary>A non-monotonic sum.</summary>
    UpDownCounter,
}

/// <summary>One instrument of an observable group.</summary>
public sealed record ObservableSpec(string Name, ObservableKind Kind, string? Description = null, string? Unit = null);

/// <summary>A meter that can register several observable instruments behind one callback.</summary>
/// <remarks>
/// Separate from <see cref="IObservableMeter"/> so a meter written against that
/// interface keeps compiling; without it a group is inert.
/// </remarks>
public interface IObservableGroupMeter
{
    ObservableInstrumentGroup CreateObservableGroup(
        IReadOnlyList<ObservableSpec> specs, Func<IReadOnlyDictionary<string, IEnumerable<Observation>>> callback);
}

/// <summary>
/// A registered observable group; <see cref="Unregister"/> stops its callback.
/// </summary>
/// <remarks>
/// .NET asks each instrument for its values separately, but one collection asks
/// them one after another on one thread. So the callback runs for the first
/// instrument that asks, and its result is kept for that thread until every
/// other instrument has read it. An instrument that asks a second time starts a
/// new collection, which covers an instrument that is never asked, such as one a
/// view drops. Collections on other threads have results of their own.
/// </remarks>
public sealed class ObservableInstrumentGroup
{
    private readonly ObservableSpec[] _specs;
    private readonly Func<IReadOnlyDictionary<string, IEnumerable<Observation>>> _callback;
    private readonly ThreadLocal<Round?> _round = new();
    private int _registered;
    private int _failures;
    private int _unknownNames;

    public ObservableInstrumentGroup(
        IReadOnlyList<ObservableSpec> specs, Func<IReadOnlyDictionary<string, IEnumerable<Observation>>> callback)
    {
        ArgumentNullException.ThrowIfNull(specs);
        _specs = [.. specs];
        _callback = callback ?? throw new ArgumentNullException(nameof(callback));
    }

    /// <summary>The group's instruments, in the order given.</summary>
    public IReadOnlyList<ObservableSpec> Specs => _specs;

    /// <summary>Whether the callback is attached to a provider and not unregistered.</summary>
    public bool Registered => Volatile.Read(ref _registered) == 1;

    /// <summary>Stop the callback for every instrument. Calling it again, or on an unattached group, is a no-op.</summary>
    public void Unregister() => Volatile.Write(ref _registered, 0);

    /// <summary>Mark the group as attached; called by the meter that registered it.</summary>
    public void Attach() => Volatile.Write(ref _registered, 1);

    /// <summary>
    /// Return what the callback observed for the instrument at
    /// <paramref name="index"/> in <see cref="Specs"/>, running it if this
    /// instrument is the first of the collection to ask.
    /// </summary>
    /// <remarks>The gates and failure rules are those of <see cref="ObservableInstrument.Collect"/>.</remarks>
    public IReadOnlyList<Observation> Collect(int index)
    {
        var round = _round.Value;
        if (round is null || !round.Waiting.Remove(index))
        {
            round = new Round(Run(), [.. Enumerable.Range(0, _specs.Length).Where(i => i != index)]);
        }
        _round.Value = round.Waiting.Count > 0 ? round : null;
        var observations = round.Results[index];
        foreach (var _ in observations) Health.RecordEmitted(Signals.Metrics);
        return observations;
    }

    /// <summary>One collection's result, and the instruments that have not read it yet.</summary>
    private sealed record Round(IReadOnlyList<Observation>[] Results, HashSet<int> Waiting);

    private IReadOnlyList<Observation>[] Run()
    {
        try
        {
            // The gates are read once per collection, so its instruments agree.
            var reported = Registered && ObservableInstrument.CollectionAllowed()
                ? _callback()
                : new Dictionary<string, IEnumerable<Observation>>();
            WarnUnknownNames(reported.Keys);
            return [.. _specs.Select(s => reported.TryGetValue(s.Name, out var o) ? o.ToList() : [])];
        }
        catch (Exception ex)
        {
            if (Interlocked.Increment(ref _failures) == 1)
            {
                Warn("metrics.observable_callback_failed", new(StringComparer.Ordinal)
                {
                    ["instrument"] = Names,
                    ["error"] = ex.Message,
                });
            }
            return [.. _specs.Select(_ => Array.Empty<Observation>())];
        }
    }

    private void WarnUnknownNames(IEnumerable<string> reported)
    {
        var unknown = reported.Except(_specs.Select(s => s.Name)).ToList();
        if (unknown.Count == 0 || Interlocked.Increment(ref _unknownNames) != 1) return;
        Warn("metrics.observable_group.unknown_instrument", new(StringComparer.Ordinal)
        {
            ["instrument"] = string.Join(",", unknown),
            ["group"] = Names,
        });
    }

    private string Names => string.Join(",", _specs.Select(s => s.Name));

    private static void Warn(string message, Dictionary<string, object?> fields) =>
        Logging.GetLogger("provide.telemetry.metrics").Warning(message, fields);
}
