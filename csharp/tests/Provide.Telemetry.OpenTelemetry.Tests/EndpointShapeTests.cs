// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using Provide.Telemetry;
using Provide.Telemetry.OpenTelemetry;
using Xunit;

namespace Provide.Telemetry.OpenTelemetry.Tests;

/// <summary>
/// Host/port shape rules on OTLP endpoints — the bracket arithmetic, the
/// userinfo strip and the port range each carried surviving boundary mutants.
/// </summary>
[Collection("OpenTelemetry")]
public class EndpointShapeTests
{
    [Theory]
    [InlineData("http://collector.example:4318")]
    [InlineData("http://user:pw@collector.example")]
    [InlineData("http://[::1]:4318")]
    [InlineData("https://[2001:db8::1]/v1")]
    [InlineData("HTTPS://collector.example")]
    [InlineData("http://@collector.example:4318")]
    [InlineData("http://collector.example/a:b")]
    [InlineData("http://collector.example?a:b")]
    public void AWellShapedEndpointBuildsASignalUri(string endpoint)
    {
        Assert.NotNull(Endpoints.BuildSignalUri(endpoint, "logs"));
    }

    [Theory]
    [InlineData("http://[::1]:0")]
    [InlineData("http://[::1]:99999")]
    [InlineData("http://:4318")]
    [InlineData("http://collector.example:")]
    [InlineData("ftp://collector.example")]
    [InlineData("://collector.example")]
    [InlineData("http://collector.example:0/a")]
    [InlineData("http://user:pw@collector.example:0")]
    [InlineData("http:///path")]
    [InlineData("http://?query")]
    [InlineData("http://user:pw@")]
    [InlineData("http://user@:4318")]
    [InlineData("http://user@[::1]x@")]
    [InlineData("http://user@[::1]x@::1")]
    public void AMalformedHostOrPortIsRefused(string endpoint)
    {
        var error = Assert.Throws<ConfigurationError>(() => Endpoints.BuildSignalUri(endpoint, "logs"));
        Assert.Equal($"invalid OTLP endpoint: {endpoint}", error.Message);
    }

    [Fact]
    public void HeadersJoinWithCommasAndDeduplicateCaseInsensitively()
    {
        var formatted = Endpoints.FormatHeaders(new Dictionary<string, string>
        {
            ["Alpha"] = "1",
            ["alpha"] = "2",
            ["beta"] = "3",
        });

        Assert.Equal("Alpha=2,beta=3", formatted);
    }

    [Fact]
    public void HeaderValuesArePercentEncodedSoTheExporterDecodesThemBackExactly()
    {
        var formatted = Endpoints.FormatHeaders(new Dictionary<string, string>
        {
            ["authorization"] = "Basic a,b=%41",
        });

        Assert.Equal("authorization=Basic%20a%2Cb%3D%2541", formatted);
    }
}
