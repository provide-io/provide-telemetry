// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Text;

using global::Prometheus;

namespace Provide.Telemetry.OpenTelemetry.Prometheus;

/// <summary>
/// prometheus-net registries served after the SDK's own families
/// (<c>prometheus_metrics.attached_registries</c>).
/// </summary>
/// <remarks>
/// prometheus-net gives its metrics out only as text, so a scrape splits that
/// text into families to leave out a name already served. Everything below a
/// family's header is passed on as written.
/// </remarks>
internal static class AttachedRegistries
{
    private const string HelpStart = "# HELP ";

    private static readonly object Gate = new();
    private static readonly List<CollectorRegistry> Attached = [];
    // Family names and registries already warned about.
    private static readonly HashSet<object> Warned = [];

    /// <summary>How a registry is read; a test's failing reader otherwise.</summary>
    internal static Func<CollectorRegistry, Stream, Task> Export { get; set; } = DefaultExport;

    internal static Task DefaultExport(CollectorRegistry registry, Stream stream) =>
        registry.CollectAndExportAsTextAsync(stream);

    public static void Attach(CollectorRegistry registry)
    {
        lock (Gate)
        {
            if (!Attached.Contains(registry)) Attached.Add(registry);
        }
    }

    public static void Detach(CollectorRegistry registry)
    {
        lock (Gate)
        {
            Attached.Remove(registry);
            Warned.Remove(registry);
        }
    }

    /// <summary>A copy of the attached registries, in the order attached.</summary>
    public static List<CollectorRegistry> Snapshot()
    {
        lock (Gate) { return [.. Attached]; }
    }

    /// <summary>A registry of the SDK's own with prometheus-net's process and .NET series.</summary>
    public static CollectorRegistry NewRuntimeRegistry()
    {
        var registry = global::Prometheus.Metrics.NewCustomRegistry();
        DotNetStats.Register(registry);
        return registry;
    }

    /// <summary>The text of every family in <paramref name="registries"/> whose name is not served yet.</summary>
    public static string Render(IEnumerable<CollectorRegistry> registries, IEnumerable<string> served)
    {
        var names = served.ToHashSet(StringComparer.Ordinal);
        var text = new StringBuilder();
        foreach (var (name, family) in registries.SelectMany(Gather))
        {
            if (names.Add(name)) text.Append(family);
            else WarnOnce(name, "metrics.prometheus.duplicate_family", "name", name);
        }
        return text.ToString();
    }

    private static List<(string Name, string Text)> Gather(CollectorRegistry registry)
    {
        try
        {
            using var stream = new MemoryStream();
            // On the thread pool, so a collect callback that awaits cannot
            // deadlock on the synchronization context this thread is blocking.
            Task.Run(() => Export(registry, stream)).GetAwaiter().GetResult();
            return Families(Encoding.UTF8.GetString(stream.ToArray()));
        }
        catch (Exception ex)
        {
            WarnOnce(registry, "metrics.prometheus.registry_failed", "error", ex.Message);
            return [];
        }
    }

    /// <summary>Split prometheus-net's text output into (name, text) families.</summary>
    /// <remarks>
    /// Each family is a HELP line, a TYPE line and its samples. Label values
    /// arrive with newlines escaped, so a sample is always one line whatever it
    /// holds. Help does not: it is written raw, and one that contains a newline
    /// runs on until the family's TYPE line, so it is escaped here.
    /// </remarks>
    internal static List<(string Name, string Text)> Families(string text)
    {
        var families = new List<(string, string)>();
        var lines = text.Split('\n')[..^1];
        for (var i = 0; i < lines.Length;)
        {
            var name = lines[i].Split(' ')[2];
            var help = lines[i++][(HelpStart.Length + name.Length + 1)..];
            while (!lines[i].StartsWith($"# TYPE {name} ", StringComparison.Ordinal)) help += "\n" + lines[i++];
            var family = new StringBuilder($"{HelpStart}{name} {PrometheusRender.EscapeHelp(help)}\n");
            do family.Append(lines[i++]).Append('\n');
            while (i < lines.Length && !lines[i].StartsWith(HelpStart, StringComparison.Ordinal));
            families.Add((name, family.ToString()));
        }
        return families;
    }

    private static void WarnOnce(object about, string message, string field, string detail)
    {
        lock (Gate)
        {
            if (!Warned.Add(about)) return;
        }
        SdkWarnings.Warn(message, new Dictionary<string, object?>(StringComparer.Ordinal) { [field] = detail });
    }

    internal static void ResetForTests()
    {
        lock (Gate)
        {
            Attached.Clear();
            Warned.Clear();
        }
        Export = DefaultExport;
    }
}
