// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using Provide.Telemetry;
using Xunit;

namespace Provide.Telemetry.Tests;

/// <summary>The in-process float counter runs the same gates as the integer one.</summary>
[Collection("Telemetry")]
public sealed class FloatCounterTests
{
    public FloatCounterTests() => Testing.ResetForTests();

    [Fact]
    public void AddsFractions()
    {
        var counter = ProvideTelemetry.FloatCounter("cpu.time", "CPU time", "s");
        Assert.IsType<FallbackFloatCounter>(counter);
        counter.Add(0.25);
        counter.Add(1.5, new Dictionary<string, object?> { ["mode"] = "user" });
        Assert.Equal(1.75, counter.Value);
        Assert.Equal(2, ProvideTelemetry.GetHealthSnapshot().MetricsEmitted);
        Assert.Equal(0, new FallbackFloatCounter().Value);
    }

    [Fact]
    public void AGateThatRefusesLeavesTheValue()
    {
        var counter = ProvideTelemetry.FloatCounter("cpu.time");
        ProvideTelemetry.SetConsentLevel(ConsentLevel.None);
        counter.Add(1);
        Assert.Equal(0, counter.Value);
        Assert.Equal(0, ProvideTelemetry.GetHealthSnapshot().MetricsEmitted);
    }

    [Fact]
    public void EachAddReturnsItsQueueTicket()
    {
        ProvideTelemetry.SetQueuePolicy(new QueuePolicy { MetricsMaxSize = 1 });
        var counter = ProvideTelemetry.FloatCounter("cpu.time");
        counter.Add(1);
        counter.Add(1);
        Assert.Equal(2, counter.Value);
        Assert.Equal(0, ProvideTelemetry.GetHealthSnapshot().MetricsDropped);
    }
}
