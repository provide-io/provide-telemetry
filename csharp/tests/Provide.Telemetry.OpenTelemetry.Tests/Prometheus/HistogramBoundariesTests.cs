// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Globalization;
using System.Text.RegularExpressions;

using Provide.Telemetry;

namespace Provide.Telemetry.OpenTelemetry.Tests.Prometheus;

/// <summary>Histogram bucket boundaries, against the shared histogram_boundaries cases.</summary>
[Collection("OpenTelemetry")]
public sealed class HistogramBoundariesTests : PromTestBase
{
    public static IEnumerable<object[]> Cases() => PromFixtures.Rows("histogram_boundaries");

    private static double[] Numbers(Dictionary<object, object?> c, string key) =>
        [.. c.Strings(key).Select(s => double.Parse(s, CultureInfo.InvariantCulture))];

    [Theory]
    [MemberData(nameof(Cases))]
    public void FixtureCase(string id, Dictionary<object, object?> c)
    {
        ProvideTelemetry.SetupTelemetry(PromConfig());
        var histogram = ProvideTelemetry.Histogram("app.sizes", Numbers(c, "boundaries"), "Sizes", "By");
        foreach (var value in Numbers(c, "records")) histogram.Record(value);

        var body = Scrape();
        Assert.Contains("# HELP app_sizes_bytes Sizes", body);
        var buckets = Regex.Matches(body, "^app_sizes_bytes_bucket\\{le=\"([^\"]+)\"\\} (\\S+)$", RegexOptions.Multiline)
            .Select(m => $"{m.Groups[1].Value} {m.Groups[2].Value}").ToList();
        if (c.ContainsKey("expected_buckets"))
        {
            var want = ((List<object?>)c["expected_buckets"]!).Select(b => string.Join(" ", (List<object?>)b!));
            Assert.Equal(want, buckets);
        }
        else
        {
            Assert.Equal(["0 0", "5 1"], buckets.Take(2));
        }
        Assert.True(Warnings.Count == (c.Flag("warns") ? 1 : 0), id);
    }

    [Theory]
    [InlineData("NaN")]
    [InlineData("1 Infinity")]
    [InlineData("-Infinity 1")]
    [InlineData("1 3 2")]
    public void UnusableBoundaries_NameTheInstrument(string text)
    {
        double[] boundaries = [.. text.Split(' ').Select(s => double.Parse(s, CultureInfo.InvariantCulture))];
        ProvideTelemetry.SetupTelemetry(PromConfig());
        Assert.NotNull(ProvideTelemetry.Histogram("app.bad", boundaries));
        var (message, fields) = Assert.Single(Warnings);
        Assert.Equal("metrics.histogram.invalid_boundaries", message);
        Assert.Equal("app.bad", fields["instrument"]);
        Assert.Equal(string.Join(", ", boundaries), fields["boundaries"]);
    }

    [Fact]
    public void WithoutAProvider_TheFallbackCounts()
    {
        var histogram = Metrics.Histogram("app.sizes", [1, 2]);
        histogram.Record(5);
        Assert.Equal(1, Assert.IsType<FallbackHistogram>(histogram).Count);
        Assert.Throws<ArgumentNullException>(() => Metrics.Histogram("app.sizes", (IReadOnlyList<double>)null!));
    }
}
