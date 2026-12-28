// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Diagnostics;
using System.Net;
using static Provide.Telemetry.Tests.RequestTracingTests;

namespace Provide.Telemetry.Tests;

[Collection("Telemetry")]
public sealed class TelemetryHttpHandlerTests
{
    private const string Url = "https://api.example/items";

    private sealed class Transport(Func<HttpRequestMessage, CancellationToken, HttpResponseMessage> send)
        : HttpMessageHandler
    {
        protected override HttpResponseMessage Send(HttpRequestMessage request, CancellationToken token) =>
            send(request, token);

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken token)
        {
            await Task.Yield();
            return send(request, token);
        }
    }

    [Fact]
    public async Task SharedClientFixturesForwardTheClientSpanWithoutMutatingTheCaller()
    {
        using var capture = new HttpCapture();
        Bind();
        var fixtures = RequestCase.Read("client");
        Assert.NotEmpty(fixtures);
        foreach (var fixture in fixtures)
        {
            using var request = new HttpRequestMessage(new HttpMethod(fixture.Method), fixture.Url)
            {
                Version = HttpVersion.Version20,
                VersionPolicy = HttpVersionPolicy.RequestVersionExact,
                Content = new StringContent("secret"),
            };
            var key = new HttpRequestOptionsKey<int>("option");
            request.Options.Set(key, 42);
            request.Headers.Add("X-Private", "secret");
            request.Headers.Add("TraceState", "stale=true");
            var reply = new HttpResponseMessage((HttpStatusCode)fixture.Status);
            using var client = new HttpClient(new TelemetryHttpHandler(new Transport((outbound, _) =>
            {
                Assert.NotSame(request, outbound);
                Assert.Same(request.Content, outbound.Content);
                Assert.Equal(request.RequestUri, outbound.RequestUri);
                Assert.Equal(request.Method, outbound.Method);
                Assert.Equal(request.Version, outbound.Version);
                Assert.Equal(request.VersionPolicy, outbound.VersionPolicy);
                Assert.True(outbound.Options.TryGetValue(key, out var value));
                Assert.Equal(42, value);
                var current = Activity.Current!;
                Assert.Equal(ActivityKind.Client, current.Kind);
                Assert.Equal(SpanId, current.ParentSpanId.ToHexString());
                Assert.Equal($"00-{TraceId}-{current.SpanId}-01", Assert.Single(outbound.Headers.GetValues("traceparent")));
                Assert.Equal("vendor=a", Assert.Single(outbound.Headers.GetValues("tracestate")));
                Assert.Equal("secret", Assert.Single(outbound.Headers.GetValues("X-Private")));
                return reply;
            })));
            using var result = await client.SendAsync(request);
            Assert.Same(reply, result);
            Assert.False(request.Headers.Contains("traceparent"));
            Assert.Equal("stale=true", Assert.Single(request.Headers.GetValues("tracestate")));
            Assert.Equal("secret", await request.Content.ReadAsStringAsync());
            Assert.Equal((TraceId, SpanId), Context.GetTraceContext());
            Assert.Null(Activity.Current);
            capture.AssertFixture(fixture, ActivityKind.Client);
        }
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task ErrorTypesOnlyAndCancellationTokenIsPassedThrough(bool cancel)
    {
        using var capture = new HttpCapture();
        using var cts = new CancellationTokenSource();
        Exception error = cancel ? new OperationCanceledException("secret", cts.Token) : new HttpRequestException("secret");
        using var invoker = new HttpMessageInvoker(new TelemetryHttpHandler
        {
            InnerHandler = new Transport((_, token) =>
            {
                Assert.Equal(cts.Token, token);
                throw error;
            }),
        });
        using var request = new HttpRequestMessage(HttpMethod.Get, Url);
        var observed = await Record.ExceptionAsync(() => invoker.SendAsync(request, cts.Token));
        Assert.Same(error, observed);
        capture.AssertFailure(error);
        Assert.Null(Activity.Current);
        Assert.Equal(("", ""), Context.GetTraceContext());
    }

    [Fact]
    public async Task ExistingHeadersOrNativeListenersBypassTheWrapper()
    {
        using var capture = new HttpCapture();
        using var request = new HttpRequestMessage(HttpMethod.Get, Url);
        request.Headers.Add("TraceParent", "caller");
        request.Headers.Add("TraceState", "caller=1");
        using var other = new HttpRequestMessage(HttpMethod.Get, Url);
        var requests = new List<HttpRequestMessage>();
        using var invoker = new HttpMessageInvoker(new TelemetryHttpHandler(new Transport((message, _) =>
        {
            requests.Add(message);
            return new HttpResponseMessage();
        })));
        using var first = await invoker.SendAsync(request, default);
        Assert.Equal("caller", Assert.Single(request.Headers.GetValues("traceparent")));
        Assert.Equal("caller=1", Assert.Single(request.Headers.GetValues("tracestate")));
        using var listener = new ActivityListener { ShouldListenTo = source => source.Name == "System.Net.Http" };
        ActivitySource.AddActivityListener(listener);
        using var second = invoker.Send(other, default);
        Assert.Equal(new[] { request, other }, requests);
        Assert.Empty(capture.Finished);
        Assert.Empty(capture.Durations);
    }

    [Fact]
    public void SyncSendUnderSuppressedTracingStillInjectsAndMeasures()
    {
        using var capture = new HttpCapture(tracing: false);
        Bind(Prefix + "00", "");
        using var request = new HttpRequestMessage(new HttpMethod("BREW"), Url);
        request.Headers.Add("tracestate", "old=state");
        using var client = new HttpClient(new TelemetryHttpHandler(new Transport((outbound, _) =>
        {
            Assert.Equal(Prefix + "00", Assert.Single(outbound.Headers.GetValues("traceparent")));
            Assert.False(outbound.Headers.Contains("tracestate"));
            return new HttpResponseMessage(HttpStatusCode.BadRequest);
        })));
        using var response = client.Send(request);
        Assert.Equal(HttpStatusCode.BadRequest, response.StatusCode);
        Assert.Empty(capture.Finished);
        var duration = Assert.Single(capture.Durations);
        Assert.Equal("_OTHER", duration.Labels["http.request.method"]);
        Assert.Equal("400", duration.Labels["error.type"]);
    }

    [Fact]
    public async Task NoBoundTraceAndDisabledTracingSendsOriginalAndAppliesCardinalityLimits()
    {
        using var capture = new HttpCapture(tracing: false);
        Cardinality.RegisterCardinalityLimit("server.address", new CardinalityLimit { MaxValues = 1, TtlSeconds = 60 });
        using var client = new HttpClient(new TelemetryHttpHandler(new Transport((outbound, _) =>
        {
            Assert.False(outbound.Headers.Contains("traceparent"));
            return new HttpResponseMessage();
        })));
        using var first = await client.GetAsync(Url);
        using var second = await client.GetAsync("https://other.example");
        Assert.Equal(2, capture.Durations.Count);
        Assert.Equal("api.example", capture.Durations[0].Labels["server.address"]);
        Assert.Equal("__overflow__", capture.Durations[1].Labels["server.address"]);
        Assert.Same(capture.Durations[0].Histogram, capture.Durations[1].Histogram);
    }
}
