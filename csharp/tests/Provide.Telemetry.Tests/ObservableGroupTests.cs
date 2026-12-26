// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using Provide.Telemetry;
using Xunit;

namespace Provide.Telemetry.Tests;

/// <summary>How a group shares one callback run between its instruments.</summary>
[Collection("Telemetry")]
public sealed class ObservableGroupTests
{
    private static readonly ObservableSpec[] Three =
    [
        new("a", ObservableKind.Counter), new("b", ObservableKind.Gauge), new("c", ObservableKind.UpDownCounter),
    ];

    private int _calls;

    public ObservableGroupTests() => Testing.ResetForTests();

    /// <summary>Every instrument reports the number of the callback run it read.</summary>
    private Dictionary<string, IEnumerable<Observation>> RunNumber()
    {
        var run = Interlocked.Increment(ref _calls);
        return Three.ToDictionary(s => s.Name, _ => (IEnumerable<Observation>)[new Observation(run)]);
    }

    private ObservableInstrumentGroup Attached()
    {
        var group = new ObservableInstrumentGroup(Three, RunNumber);
        group.Attach();
        return group;
    }

    private static double Value(ObservableInstrumentGroup group, int index) => group.Collect(index).Single().Value;

    [Fact]
    public void EveryInstrumentOfACollectionReadsOneRun()
    {
        var group = Attached();
        for (var collection = 1; collection <= 3; collection++)
        {
            Assert.All(new[] { 0, 1, 2 }, i => Assert.Equal(collection, Value(group, i)));
        }
        Assert.Equal(3, _calls);
        Assert.Equal(9, ProvideTelemetry.GetHealthSnapshot().MetricsEmitted);
    }

    [Fact]
    public void AnInstrumentThatAsksTwiceStartsANewCollection()
    {
        // "b" is never asked, as when a view drops it.
        var group = Attached();
        Assert.Equal(1, Value(group, 0));
        Assert.Equal(1, Value(group, 2));
        Assert.Equal(2, Value(group, 0));
        Assert.Equal(2, Value(group, 2));
        Assert.Equal(3, Value(group, 2));
        Assert.Equal(3, Value(group, 0));
    }

    [Fact]
    public void ConcurrentCollectionsDoNotMix()
    {
        var group = Attached();
        using var barrier = new Barrier(2);
        double[] Collect()
        {
            var values = new double[3];
            for (var i = 0; i < 3; i++)
            {
                Assert.True(barrier.SignalAndWait(TimeSpan.FromSeconds(30)));
                values[i] = Value(group, i);
            }
            return values;
        }
        var results = new double[2][];
        var threads = Enumerable.Range(0, 2).Select(t => new Thread(() => results[t] = Collect())).ToList();
        threads.ForEach(t => t.Start());
        threads.ForEach(t => t.Join());
        Assert.All(results, values => Assert.Single(values.Distinct()));
        Assert.Equal([1, 2], results.Select(values => values[0]).Order());
        Assert.Equal(2, _calls);
    }

    [Fact]
    public void TheGatesApplyToTheWholeCollection()
    {
        var group = new ObservableInstrumentGroup(Three, RunNumber);
        Assert.False(group.Registered);
        Assert.Empty(group.Collect(0));
        group.Attach();
        Assert.True(group.Registered);
        // The collection "a" opened unattached stays empty for the others.
        Assert.Empty(group.Collect(1));
        Assert.Empty(group.Collect(2));
        Assert.Equal(1, Value(group, 0));

        ProvideTelemetry.SetConsentLevel(ConsentLevel.None);
        Assert.Empty(group.Collect(0));
        ProvideTelemetry.SetConsentLevel(ConsentLevel.Full);
        Assert.Empty(group.Collect(1));
        Assert.Equal(2, Value(group, 1));

        group.Unregister();
        group.Unregister();
        Assert.False(group.Registered);
        Assert.Empty(group.Collect(1));
        Assert.Equal(2, _calls);
    }

    [Fact]
    public void AFailedCallbackIsNotRetriedForTheOtherInstruments()
    {
        var calls = 0;
        var group = new ObservableInstrumentGroup(Three, () => { calls++; throw new InvalidOperationException("boom"); });
        group.Attach();
        Assert.All(new[] { 0, 1, 2 }, i => Assert.Empty(group.Collect(i)));
        Assert.Equal(1, calls);
    }

    [Fact]
    public void WithoutAGroupMeter_TheGroupIsInert()
    {
        var group = ProvideTelemetry.ObservableGroup(Three, RunNumber);
        Assert.False(group.Registered);
        Assert.Equal(Three, group.Specs);
        Assert.Empty(group.Collect(0));
        Assert.Equal(0, _calls);
        Assert.Throws<ArgumentNullException>(() => ProvideTelemetry.ObservableGroup(null!, RunNumber));
        Assert.Throws<ArgumentNullException>(() => ProvideTelemetry.ObservableGroup(Three, null!));
    }
}
