// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Diagnostics;
using static Provide.Telemetry.Tests.RequestTracingTests;

namespace Provide.Telemetry.Tests;

[Collection("Telemetry")]
public sealed class TracePolicyTests : IDisposable
{
    public TracePolicyTests() => Testing.ResetForTests();

    public void Dispose()
    {
        ProvideTelemetry.ShutdownTelemetry();
        Testing.ResetForTests();
    }

    [Fact]
    public void ValidLinksAreIndependentOfParentAndSampling()
    {
        Live();
        const string otherTrace = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        const string otherSpan = "bbbbbbbbbbbbbbbb";
        var options = new SpanOptions
        {
            Links =
            [
                "bad", $"ff-{TraceId}-{SpanId}-01", $"00-{otherTrace}-{otherSpan}-00",
                $"00-{TraceId}-0000000000000000-01", Sampled, Sampled + "\n",
            ],
        };
        Tracing.Trace("root", options, span =>
        {
            Assert.NotEqual(otherTrace, span.TraceId);
            Assert.NotEqual(TraceId, span.TraceId);
            Assert.True(Activity.Current!.Recorded);
            Assert.Null(Activity.Current.ParentId);
            Assert.Collection(Activity.Current.Links,
                link =>
                {
                    Assert.Equal(otherTrace, link.Context.TraceId.ToHexString());
                    Assert.Equal(otherSpan, link.Context.SpanId.ToHexString());
                    Assert.True(link.Context.IsRemote);
                    Assert.Equal(ActivityTraceFlags.None, link.Context.TraceFlags);
                },
                link => Assert.Equal(ActivityTraceFlags.Recorded, link.Context.TraceFlags));
        });
        Bind();
        Tracing.Trace("child", options, span =>
        {
            Assert.Equal(TraceId, span.TraceId);
            Assert.Equal(SpanId, Activity.Current!.ParentSpanId.ToHexString());
            Assert.Equal(2, Activity.Current.Links.Count());
        });
    }

    [Theory]
    [InlineData("00", 1, false, true)]
    [InlineData("01", 0, false, false)]
    [InlineData("02", 1, true, false)]
    [InlineData("03", 0, true, true)]
    [InlineData("zz", 1, true, true)]
    [InlineData("zz", 0, true, false)]
    public void TraceSamplingIsOptInAndUsesTheRecordedBit(string flags, double rate, bool follow, bool expected)
    {
        var cfg = TelemetryConfig.Default();
        Assert.False(cfg.Sampling.LogsFollowTrace);
        cfg.Sampling.LogsFollowTrace = follow;
        cfg.Sampling.LogsRate = rate;
        ProvideTelemetry.SetupTelemetry(cfg);
        Bind(Prefix + flags);
        var logger = ProvideTelemetry.GetLogger("test");
        logger.Info("test.bound");
        Tracing.Trace("fallback", () => logger.Info("test.child"));
        var health = Health.GetHealthSnapshot();
        Assert.Equal(expected ? 2 : 0, health.LogsEmitted);
        Assert.Equal(expected ? 0 : 2, health.LogsDropped);
    }

    [Fact]
    public void LiveDecisionSupersedesBoundDecisionAndHotUpdatesRetainOtherGates()
    {
        var cfg = TelemetryConfig.Default();
        cfg.Sampling.LogsRate = 0;
        var runtime = new TelemetryRuntime(cfg);
        runtime.Start();
        cfg.Sampling.LogsFollowTrace = true;
        Assert.True(runtime.UpdateConfig(cfg).Sampling.LogsFollowTrace);
        var logger = runtime.GetLogger("test");
        Bind(Prefix + "00");
        using (var active = new Activity("external").SetIdFormat(ActivityIdFormat.W3C).Start())
        {
            active.ActivityTraceFlags = ActivityTraceFlags.Recorded;
            logger.Info("test.live");
            Assert.Equal(1, Health.GetHealthSnapshot().LogsEmitted);
            Consent.SetConsentLevel(ConsentLevel.None);
            logger.Info("test.no_consent");
            Consent.SetConsentLevel(ConsentLevel.Full);
            Backpressure.SetQueuePolicy(new QueuePolicy { LogsMaxSize = 1 });
            var ticket = Backpressure.TryAcquire("logs");
            logger.Info("test.queue_full");
            Backpressure.Release(ticket);
            Assert.Equal(2, Health.GetHealthSnapshot().LogsDropped);
            Assert.Equal(1, Health.GetHealthSnapshot().LogsEmitted);
            active.ActivityTraceFlags = ActivityTraceFlags.None;
            Setup.UpdateRuntimeConfig(new RuntimeOverrides { SamplingLogsRate = 1 });
            logger.Info("test.unsampled");
            Assert.Equal(3, Health.GetHealthSnapshot().LogsDropped);
        }
        Context.SetTraceContext(TraceId, "invalid");
        logger.Info("test.invalid");
        Assert.Equal(2, Health.GetHealthSnapshot().LogsEmitted);
        Context.SetTraceContext(new string('c', 32), SpanId);
        logger.Info("test.unrelated");
        Assert.Equal(3, Health.GetHealthSnapshot().LogsEmitted);
    }
}
