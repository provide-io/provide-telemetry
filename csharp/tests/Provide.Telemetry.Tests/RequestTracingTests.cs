// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Diagnostics;
using YamlDotNet.Serialization;
using YamlDotNet.Serialization.NamingConventions;

namespace Provide.Telemetry.Tests;

internal sealed class RequestCase
{
    public string Id { get; set; } = "";
    public string? Traceparent { get; set; }
    public string? Tracestate { get; set; }
    public Dictionary<string, string?> Expected { get; set; } = new();
    public string Method { get; set; } = "";
    public string Url { get; set; } = "";
    public string? Route { get; set; }
    public int Status { get; set; }
    public string SpanName { get; set; } = "";
    public bool ErrorStatus { get; set; }
    public Dictionary<string, string?> SpanAttributes { get; set; } = new();

    public static IReadOnlyList<RequestCase> Read(string section)
    {
        var path = Path.GetFullPath("../../../../../../spec/request_tracing_fixtures.yaml", AppContext.BaseDirectory);
        var yaml = new DeserializerBuilder().WithNamingConvention(UnderscoredNamingConvention.Instance).Build();
        return yaml.Deserialize<Dictionary<string, List<RequestCase>>>(File.ReadAllText(path))[section];
    }
}

[Collection("Telemetry")]
public sealed class RequestTracingTests : IDisposable
{
    internal const string TraceId = "4bf92f3577b34da6a3ce929d0e0e4736";
    internal const string SpanId = "00f067aa0ba902b7";
    internal const string Prefix = $"00-{TraceId}-{SpanId}-";
    internal const string Sampled = Prefix + "01";

    public RequestTracingTests() => Testing.ResetForTests();

    public void Dispose()
    {
        ProvideTelemetry.ShutdownTelemetry();
        Testing.ResetForTests();
    }

    internal static void Live(double rate = 1)
    {
        var cfg = TelemetryConfig.Default();
        cfg.Tracing.OtlpEndpoint = "http://127.0.0.1:9";
        cfg.Tracing.SampleRate = rate;
        ProvideTelemetry.SetupTelemetry(cfg);
    }

    internal static void Bind(string traceparent = Sampled, string state = "vendor=a") =>
        Propagation.BindPropagationContext(Propagation.ExtractW3CContext(new Dictionary<string, string>
        {
            ["traceparent"] = traceparent,
            ["Tracestate"] = state,
        }));

    [Fact]
    public void SharedInjectionFixtures()
    {
        var fixtures = RequestCase.Read("injection");
        Assert.NotEmpty(fixtures);
        foreach (var fixture in fixtures)
        {
            Context.ClearContext();
            Bind(fixture.Traceparent ?? "", fixture.Tracestate ?? "");
            var headers = new Dictionary<string, string>();
            Propagation.InjectTraceparent(headers);
            Assert.Equal(fixture.Expected.Where(pair => pair.Value is not null).ToDictionary(p => p.Key, p => p.Value!), headers);
        }
    }

    [Theory]
    [InlineData("00", false)]
    [InlineData("01", true)]
    public void ParentBasedSamplerFollowsTheRemoteAcrossNestedScopes(string flags, bool recorded)
    {
        Live(recorded ? 0 : 1);
        Bind(Prefix + flags);
        using (var server = Tracing.GetTracer().StartSpan("work", new SpanOptions
        {
            Kind = SpanKind.Server,
            Attributes = new Dictionary<string, object?> { ["test"] = 42 },
        }))
        {
            var activity = Activity.Current!;
            Assert.Equal(ActivityKind.Server, activity.Kind);
            Assert.Equal(42, activity.GetTagItem("test"));
            Assert.True(activity.HasRemoteParent);
            Assert.Equal(TraceId, server.TraceId);
            Assert.Equal(SpanId, activity.ParentSpanId.ToHexString());
            Assert.Equal(recorded, activity.Recorded);
            Assert.Equal("vendor=a", activity.TraceStateString);
            // The SDK may elide children of a local unsampled activity.
            if (recorded) Tracing.Trace("inner", () =>
            {
                Assert.Equal(ActivityKind.Internal, Activity.Current!.Kind);
                Assert.False(Activity.Current.HasRemoteParent);
                Assert.Equal(server.SpanId, Activity.Current.ParentSpanId.ToHexString());
                Assert.Equal(recorded, Activity.Current.Recorded);
            });
            var headers = new Dictionary<string, string>();
            Propagation.InjectTraceparent(headers);
            Assert.Equal($"00-{TraceId}-{server.SpanId}-{flags}", headers["traceparent"]);
            Assert.Equal("vendor=a", headers["tracestate"]);
        }
        Assert.Equal((TraceId, SpanId), Context.GetTraceContext());
        Context.ClearContext();
        using var root = Tracing.GetTracer().StartSpan("unrelated");
        Assert.NotEqual(TraceId, root.TraceId);
        Assert.False(Activity.Current!.HasRemoteParent);
    }

    [Fact]
    public async Task AsyncOptionsAwaitWorkAndUnwindOnFailure()
    {
        Live();
        var options = new SpanOptions { Kind = SpanKind.Client };
        await Assert.ThrowsAsync<OperationCanceledException>(() => Tracing.TraceAsync("client", options, async span =>
        {
            await Task.Yield();
            Assert.Equal(ActivityKind.Client, Activity.Current!.Kind);
            Assert.Equal(span.SpanId, Context.GetTraceContext().SpanId);
            throw new OperationCanceledException();
        }));
        Assert.Equal(("", ""), Context.GetTraceContext());
        Assert.Null(Activity.Current);
        await Tracing.TraceAsync("client", options, async span =>
        {
            await Task.Yield();
            Assert.Equal(span.SpanId, Activity.Current!.SpanId.ToHexString());
        });
        var result = await Tracing.TraceAsync("client", options, async span =>
        {
            await Task.Yield();
            return span.SpanId;
        });
        Assert.Matches("^[a-f0-9]{16}$", result);
        Assert.Null(Activity.Current);
    }

    [Fact]
    public void ManuallyBoundIdsNeverResurrectAnUnrelatedRemoteParent()
    {
        Live();
        Bind();
        Context.SetTraceContext(new string('c', 32), SpanId);
        using (var span = Tracing.GetTracer().StartSpan("work"))
        {
            Assert.NotEqual(TraceId, span.TraceId);
            Assert.False(Activity.Current!.HasRemoteParent);
        }
        Propagation.BindPropagationContext(new PropagationContext { TraceID = TraceId });
        Assert.Equal((TraceId, ""), Context.GetTraceContext());
    }

    [Fact]
    public void FallbackKeepsFlagsThroughChildrenAndReplacesAllHeaderCasings()
    {
        Bind(Prefix + "02");
        var headers = new Dictionary<string, string>
        {
            ["Traceparent"] = "old",
            ["traceparent"] = "old",
            ["TRACESTATE"] = "old=value",
            ["other"] = "untouched",
        };
        Tracing.Trace("work", new SpanOptions { Attributes = new Dictionary<string, object?> { ["k"] = 42 } }, span =>
        {
            Assert.Equal(TraceId, span.TraceId);
            Assert.NotEqual(SpanId, span.SpanId);
            Propagation.InjectTraceparent(headers);
            Assert.Equal(3, headers.Count);
            Assert.Equal($"00-{TraceId}-{span.SpanId}-02", headers["traceparent"]);
            Assert.Equal("vendor=a", headers["tracestate"]);
            Assert.Equal("untouched", headers["other"]);
        });
        Context.SetTraceContext(new string('c', 32), SpanId);
        Propagation.InjectTraceparent(headers);
        Assert.Equal($"00-{new string('c', 32)}-{SpanId}-01", headers["traceparent"]);
        Assert.False(headers.ContainsKey("tracestate"));

        ProvideTelemetry.SetConsentLevel(ConsentLevel.None);
        Assert.Equal(new string('0', 16), Tracing.Trace("work", new SpanOptions(), span => span.SpanId));
    }

    [Fact]
    public void InjectionRechecksLiveTracestateAndUsesLiveActivityOverBoundIds()
    {
        Bind(Prefix + "00");
        using var activity = new Activity("external").SetIdFormat(ActivityIdFormat.W3C).Start();
        activity.ActivityTraceFlags = ActivityTraceFlags.Recorded;
        activity.TraceStateString = "vendor=x\n";
        var headers = new Dictionary<string, string> { ["TraceState"] = "stale=value" };
        Propagation.InjectTraceparent(headers);
        Assert.Single(headers);
        Assert.Equal($"00-{activity.TraceId}-{activity.SpanId}-01", headers["traceparent"]);
    }

    [Theory]
    [InlineData("4BF92F3577B34DA6A3CE929D0E0E4736", SpanId)]
    [InlineData(TraceId, "0000000000000000")]
    [InlineData("00000000000000000000000000000000", SpanId)]
    [InlineData(TraceId, "z0f067aa0ba902b7")]
    public void InvalidManualIdsLeaveHeadersAlone(string traceId, string spanId)
    {
        Context.SetTraceContext(traceId, spanId);
        var headers = new Dictionary<string, string> { ["TraceParent"] = "old", ["tracestate"] = "keep=me" };
        Propagation.InjectTraceparent(headers);
        Assert.Equal(2, headers.Count);
        Assert.Equal("old", headers["TraceParent"]);
        Assert.Equal("keep=me", headers["tracestate"]);
    }
}
