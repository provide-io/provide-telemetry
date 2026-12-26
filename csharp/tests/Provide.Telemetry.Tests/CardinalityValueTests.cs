// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Globalization;

using Provide.Telemetry;
using Xunit;

namespace Provide.Telemetry.Tests;

/// <summary>The guard the instruments apply: any value type, and a sentinel that takes no place.</summary>
[Collection("Telemetry")]
public sealed class CardinalityValueTests
{
    private const string Overflow = "__overflow__";

    public CardinalityValueTests() => Testing.ResetForTests();

    private static void Limit(int max) =>
        ProvideTelemetry.RegisterCardinalityLimit("k", new CardinalityLimit { MaxValues = max, TtlSeconds = 60 });

    [Fact]
    public void AValueKeepsItsTypeUnlessItIsReplaced()
    {
        Limit(2);
        Assert.Equal(1L, Cardinality.GuardValue("k", 1L));
        Assert.Equal(true, Cardinality.GuardValue("k", true));
        Assert.Equal(Overflow, Cardinality.GuardValue("k", 2.5));
        Assert.Equal(1L, Cardinality.GuardValue("k", 1L));
        // Counted by string form: "1" is the value 1 already has.
        Assert.Equal("1", Cardinality.GuardValue("k", "1"));
        Assert.Equal(2.5, Cardinality.GuardValue("other", 2.5));
        Assert.Null(Cardinality.GuardValue("other", null));
    }

    [Fact]
    public void TheStringFormIgnoresTheCulture()
    {
        var original = CultureInfo.CurrentCulture;
        try
        {
            CultureInfo.CurrentCulture = new CultureInfo("de-DE");
            Limit(1);
            Assert.Equal("1.5", Cardinality.GuardValue("k", "1.5"));
            Assert.Equal(1.5, Cardinality.GuardValue("k", 1.5));
        }
        finally
        {
            CultureInfo.CurrentCulture = original;
        }
    }

    [Fact]
    public void ASequenceIsCountedByItsElements()
    {
        Limit(1);
        int[] first = [1, 2];
        Assert.Same(first, Cardinality.GuardValue("k", first));
        Assert.Equal("1,2", Cardinality.GuardValue("k", "1,2"));
        Assert.Equal(Overflow, Cardinality.GuardValue("k", new[] { 1, 3 }));
    }

    private sealed class NoText
    {
        public override string? ToString() => null;
    }

    [Fact]
    public void ANullIsCountedAsEmptyText()
    {
        Limit(1);
        Assert.Null(Cardinality.GuardValue("k", null));
        Assert.Equal("", Cardinality.GuardValue("k", ""));
        Assert.IsType<NoText>(Cardinality.GuardValue("k", new NoText()));
        Assert.Equal(Overflow, Cardinality.GuardValue("k", "x"));
    }

    [Fact]
    public void TheSentinelTakesNoPlace()
    {
        Limit(1);
        Assert.Equal(Overflow, Cardinality.GuardValue("k", Overflow));
        Assert.Equal(Overflow, ProvideTelemetry.GuardAttributes(new Dictionary<string, string> { ["k"] = Overflow })["k"]);
        Assert.Equal("real", Cardinality.GuardValue("k", "real"));
        Assert.Equal(Overflow, Cardinality.GuardValue("k", Overflow));
    }

    [Fact]
    public void ClearingTheLimitsStopsTheGuard()
    {
        Limit(1);
        Assert.Equal("a", Cardinality.GuardValue("k", "a"));
        Assert.Equal(Overflow, Cardinality.GuardValue("k", "b"));
        ProvideTelemetry.ClearCardinalityLimits();
        Assert.Equal("b", Cardinality.GuardValue("k", "b"));
    }

    [Fact]
    public void AnExpiredValueGivesItsPlaceUp()
    {
        ProvideTelemetry.RegisterCardinalityLimit("k", new CardinalityLimit { MaxValues = 2, TtlSeconds = 1 });
        Assert.Equal("a", Cardinality.GuardValue("k", "a"));
        Assert.Equal("b", Cardinality.GuardValue("k", "b"));
        Assert.Equal(Overflow, Cardinality.GuardValue("k", "c"));
        Thread.Sleep(1100);
        // Seen again after expiry, "a" is new: its lifetime starts over, and "b" has gone.
        Assert.Equal("a", Cardinality.GuardValue("k", "a"));
        Assert.Equal("c", Cardinality.GuardValue("k", "c"));
        Assert.Equal(Overflow, Cardinality.GuardValue("k", "b"));
        Assert.Equal("a", Cardinality.GuardValue("k", "a"));
    }
}
