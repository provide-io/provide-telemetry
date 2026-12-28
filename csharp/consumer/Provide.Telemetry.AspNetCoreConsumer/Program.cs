// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using Provide.Telemetry;
using Provide.Telemetry.AspNetCore;

// A real socket verifies the traceparent that HttpClient puts on the wire,
// including the framework's own propagation behavior. No exporter is installed.
var builder = WebApplication.CreateBuilder();
builder.Logging.ClearProviders();
await using var app = builder.Build();
app.Urls.Add("http://127.0.0.1:0");
app.UseRouting();
app.UseProvideTelemetry(new TelemetryOptions());
app.MapGet("/items/{id}", (HttpContext context) =>
{
    var inbound = Propagation.ExtractW3CContext(new Dictionary<string, string>
    {
        ["traceparent"] = context.Request.Headers["traceparent"].ToString(),
        ["tracestate"] = context.Request.Headers["tracestate"].ToString(),
    });
    var (trace, span) = Context.GetTraceContext();
    return inbound.TraceID == trace && inbound.SpanID != span
        && inbound.Traceparent.EndsWith("-00", StringComparison.Ordinal)
        && inbound.Tracestate == "vendor=ok" && Context.GetSessionID() == "session"
        ? trace : "invalid";
});

ProvideTelemetry.SetupTelemetry(TelemetryConfig.Default());
await app.StartAsync();
try
{
    const string traceId = "4bf92f3577b34da6a3ce929d0e0e4736";
    Propagation.BindPropagationContext(new PropagationContext
    {
        Traceparent = $"00-{traceId}-00f067aa0ba902b7-00",
        Tracestate = "vendor=ok",
    });
    using var client = new HttpClient(new TelemetryHttpHandler(new HttpClientHandler { UseProxy = false }));
    client.DefaultRequestHeaders.Add("x-session-id", "session");
    var body = await client.GetStringAsync($"{app.Urls.Single()}/items/42");
    if (body != traceId) throw new InvalidOperationException("HTTP trace did not survive the client/server round trip");
    Console.WriteLine("ASPNETCORE_CONSUMER_OK");
}
finally
{
    await app.StopAsync();
    ProvideTelemetry.ShutdownTelemetry();
}
