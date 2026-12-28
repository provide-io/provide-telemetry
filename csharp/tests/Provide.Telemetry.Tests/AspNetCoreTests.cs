// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Diagnostics;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Http;
using Microsoft.AspNetCore.Http.Features;
using Microsoft.AspNetCore.Routing;
using Microsoft.AspNetCore.Routing.Patterns;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using Provide.Telemetry.AspNetCore;
using static Provide.Telemetry.Tests.RequestTracingTests;

namespace Provide.Telemetry.Tests;

[Collection("Telemetry")]
public sealed class AspNetCoreTests
{
    private static async Task Invoke(HttpContext context, RequestDelegate next, TelemetryOptions? options = null)
    {
        using var services = new ServiceCollection().BuildServiceProvider();
        var app = new ApplicationBuilder(services);
        app.UseProvideTelemetry(options).Run(next);
        await app.Build()(context);
    }

    private static void Match(HttpContext context, string route) =>
        context.SetEndpoint(new RouteEndpoint(_ => Task.CompletedTask, RoutePatternFactory.Parse(route), 0, null, null));

    private static HttpContext Incoming()
    {
        var context = new DefaultHttpContext();
        context.Request.Method = "GET";
        context.Request.Scheme = "https";
        context.Request.Headers["traceparent"] = Sampled;
        context.Request.Headers["tracestate"] = "vendor=1";
        context.Request.Headers["baggage"] = "tenant=secret,session_id=bag;meta=foo";
        return context;
    }

    [Fact]
    public async Task RealHttpClientAndKestrelPreserveParentageOverTheWire()
    {
        using var capture = new HttpCapture();
        var builder = WebApplication.CreateBuilder();
        builder.Logging.ClearProviders();
        await using var app = builder.Build();
        app.Urls.Add("http://127.0.0.1:0");
        app.UseRouting();
        app.UseProvideTelemetry();
        app.MapGet("/orders/{id}", (HttpContext context) => context.Request.Headers["traceparent"].ToString());
        await app.StartAsync();
        Bind();
        string observed;
        try
        {
            using var client = new HttpClient(new TelemetryHttpHandler(new HttpClientHandler { UseProxy = false }));
            observed = await client.GetStringAsync($"{app.Urls.Single()}/orders/42?customer=secret");
        }
        finally
        {
            await app.StopAsync();
        }
        var server = Assert.Single(capture.Finished, span => span.Kind == ActivityKind.Server);
        var outbound = Assert.Single(capture.Finished, span => span.Kind == ActivityKind.Client);
        Assert.Equal(2, capture.Durations.Count);
        Assert.Equal($"00-{TraceId}-{outbound.SpanId}-01", observed);
        Assert.Equal(SpanId, outbound.ParentSpanId.ToHexString());
        Assert.Equal(outbound.SpanId, server.ParentSpanId);
        Assert.True(server.HasRemoteParent);
        Assert.Equal("vendor=a", server.TraceStateString);
        Assert.Equal("GET /orders/{id}", server.DisplayName);
        Assert.Equal(TraceId, server.TraceId.ToHexString());
        Assert.Equal((TraceId, SpanId), Context.GetTraceContext());
    }

    [Fact]
    public async Task SharedServerFixturesAndLateRouting()
    {
        using var capture = new HttpCapture();
        var fixtures = RequestCase.Read("server");
        Assert.NotEmpty(fixtures);
        foreach (var fixture in fixtures)
        {
            var context = Incoming();
            var uri = new Uri(fixture.Url);
            context.Request.Method = fixture.Method;
            context.Request.Scheme = uri.Scheme;
            context.Request.Path = uri.AbsolutePath;
            context.Request.QueryString = new QueryString(uri.Query);
            context.Request.Headers.Authorization = "secret";
            await Invoke(context, async ctx =>
            {
                await Task.Yield();
                Assert.Equal(ActivityKind.Server, Activity.Current!.Kind);
                Assert.Equal(SpanId, Activity.Current.ParentSpanId.ToHexString());
                Assert.Equal("vendor=1", Activity.Current.TraceStateString);
                Assert.Equal((TraceId, Activity.Current.SpanId.ToHexString()), Context.GetTraceContext());
                Assert.Equal("bag", Context.GetSessionID());
                var fields = Context.GetBoundFields();
                Assert.Matches("^[0-9a-f]{32}$", (string)fields["request_id"]!);
                Assert.Equal("bag", fields["session_id"]);
                Assert.Equal(2, fields.Count);
                if (fixture.Route is not null) Match(ctx, fixture.Route);
                ctx.Response.StatusCode = fixture.Status;
            });
            capture.AssertFixture(fixture, ActivityKind.Server);
            Assert.Equal(("", ""), Context.GetTraceContext());
            Assert.Equal("", Context.GetSessionID());
            Assert.Empty(Context.GetBoundFields());
            Assert.Null(Activity.Current);
        }
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task TrustOptionClearsImplicitHostParentButHonorsExplicitRequestAndSessionIds(bool trust)
    {
        using var capture = new HttpCapture();
        var context = Incoming();
        context.Request.Headers["x-request-id"] = "request";
        context.Request.Headers["x-session-id"] = "direct";
        Match(context, "/accounts/{id}");
        using var ambient = new Activity("hosting").SetParentId(Sampled).Start();
        await Invoke(context, _ =>
        {
            Assert.Equal(trust, Activity.Current!.HasRemoteParent);
            Assert.Equal(trust, Context.GetTraceContext().TraceId == TraceId);
            Assert.Equal(trust, Context.GetPropagationContext().Baggage.Contains("tenant"));
            Assert.Equal(trust, Context.GetPropagationContext().Tracestate.Length > 0);
            Assert.Equal("request", Context.GetBoundFields()["request_id"]);
            Assert.Equal("direct", Context.GetSessionID());
            Assert.Equal("GET /accounts/{id}", Activity.Current.DisplayName);
            return Task.CompletedTask;
        }, new TelemetryOptions { TrustIncomingTrace = trust });
        Assert.Same(ambient, Activity.Current);
        Assert.Single(capture.Finished);
        Assert.Single(capture.Durations);
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task HostInstrumentationOwnsTheOperation(bool trust)
    {
        using var capture = new HttpCapture();
        using var source = new ActivitySource("Microsoft.AspNetCore");
        using var listener = new ActivityListener
        {
            ShouldListenTo = s => ReferenceEquals(s, source),
            Sample = (ref ActivityCreationOptions<ActivityContext> _) => ActivitySamplingResult.AllDataAndRecorded,
        };
        ActivitySource.AddActivityListener(listener);
        using var host = source.StartActivity("request", ActivityKind.Server)!;
        await Invoke(Incoming(), _ =>
        {
            Assert.Same(trust ? host : null, Activity.Current);
            Assert.Equal(trust ? host.SpanId.ToHexString() : "", Context.GetTraceContext().SpanId);
            Assert.Equal(trust ? "bag" : "", Context.GetSessionID());
            Assert.Contains("request_id", Context.GetBoundFields().Keys);
            return Task.CompletedTask;
        }, new TelemetryOptions { TrustIncomingTrace = trust });
        Assert.Same(host, Activity.Current);
        Assert.Empty(capture.Finished);
        Assert.Empty(capture.Durations);
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task ErrorsAndCancellationPreserveTheFailureAndRestoreTheOuterContext(bool cancel)
    {
        using var capture = new HttpCapture();
        Bind(Prefix + "00");
        Context.BindSessionContext("outer");
        Exception error = cancel ? new OperationCanceledException("secret") : new InvalidOperationException("secret");
        var actual = await Record.ExceptionAsync(() => Invoke(Incoming(), async _ =>
        {
            await Task.Yield();
            throw error;
        }));
        Assert.Same(error, actual);
        capture.AssertFailure(error);
        Assert.Null(capture.Finished[0].GetTagItem("http.response.status_code"));
        Assert.Equal("outer", Context.GetSessionID());
        Assert.Equal(Prefix + "00", Context.GetPropagationContext().Traceparent);
        Assert.Equal((TraceId, SpanId), Context.GetTraceContext());
    }

    [Fact]
    public async Task MethodNamesAreCaseSensitiveAndBounded()
    {
        using var capture = new HttpCapture();
        string[] known = ["CONNECT", "DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT", "TRACE"];
        foreach (var method in known.Concat(["get", "CUSTOM", ""]))
        {
            var context = Incoming();
            context.Request.Method = method;
            await Invoke(context, _ => Task.CompletedTask);
            var valid = known.Contains(method);
            Assert.Equal(valid ? method : "HTTP", capture.Finished[^1].DisplayName);
            Assert.Equal(valid ? method : "_OTHER", capture.Durations[^1].Labels["http.request.method"]);
        }
    }

    [Fact]
    public async Task ConsentAndTraceRefusalNeverBlockTheRequest()
    {
        using var capture = new HttpCapture(tracing: false);
        Consent.SetConsentLevel(ConsentLevel.Functional);
        int ran = 0;
        await Invoke(Incoming(), ctx =>
        {
            ran++;
            Match(ctx, "/orders");
            Assert.Empty(Context.GetBoundFields());
            Assert.Equal("", Context.GetSessionID());
            return Task.CompletedTask;
        });
        Assert.Equal(1, ran);
        Assert.Empty(capture.Finished);
        Assert.Single(capture.Durations);

        Consent.SetConsentLevel(ConsentLevel.None);
        await Invoke(Incoming(), _ => { ran++; return Task.CompletedTask; });
        Assert.Equal(2, ran);
        Assert.Single(capture.Durations);
        var failure = new InvalidOperationException("secret");
        var actual = await Record.ExceptionAsync(() => Invoke(Incoming(), _ => throw failure));
        Assert.Same(failure, actual);
        Assert.Single(capture.Durations);
        Assert.Empty(capture.Finished);
    }

    private sealed class DeferredResponse : HttpResponseFeature
    {
        public override bool HasStarted => true;
        public Func<Task> Complete { get; private set; } = null!;
        public override void OnCompleted(Func<object, Task> callback, object state) => Complete = () => callback(state);
    }

    [Fact]
    public async Task FailureAfterHeadersKeepsTheActualResponseCode()
    {
        using var capture = new HttpCapture();
        var context = Incoming();
        context.Features.Set<IHttpResponseFeature>(new DeferredResponse { StatusCode = 202 });
        var failure = new IOException("connection closed");
        Assert.Same(failure, await Record.ExceptionAsync(() => Invoke(context, _ => throw failure)));
        capture.AssertFailure(failure);
        Assert.Equal(202, capture.Durations.Single().Labels["http.response.status_code"]);
    }

    [Fact]
    public async Task CompletionIncludesTheFinalStatusAndDisconnectsReleaseImmediately()
    {
        using var capture = new HttpCapture();
        var context = Incoming();
        var response = new DeferredResponse();
        context.Features.Set<IHttpResponseFeature>(response);
        await Invoke(context, _ => Task.CompletedTask);
        Assert.Empty(capture.Durations);
        Assert.Empty(capture.Finished);
        Assert.Null(Activity.Current);
        response.StatusCode = 500;
        await response.Complete();
        Assert.Equal(500, Assert.Single(capture.Finished).GetTagItem("http.response.status_code"));
        Assert.Equal("500", Assert.Single(capture.Durations).Labels["error.type"]);
        Assert.Equal(("", ""), Context.GetTraceContext());

        context.RequestAborted = new CancellationToken(true);
        await Invoke(context, _ => Task.CompletedTask);
        Assert.Equal(2, capture.Finished.Count);
        Assert.Equal(2, capture.Durations.Count);
    }
}
