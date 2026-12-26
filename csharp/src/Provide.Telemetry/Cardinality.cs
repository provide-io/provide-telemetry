// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

using System.Collections;
using System.Globalization;

namespace Provide.Telemetry;

public static class Cardinality
{
    private const string Overflow = "__overflow__";
    private static readonly object Gate = new();
    private static readonly Dictionary<string, CardinalityLimit> Limits = new(StringComparer.Ordinal);
    // Per limited key, the values seen and when each expires.
    private static readonly Dictionary<string, Dictionary<string, DateTimeOffset>> Expiry =
        new(StringComparer.Ordinal);
    private static bool _limited;

    public static void RegisterCardinalityLimit(string key, CardinalityLimit limit)
    {
        lock (Gate)
        {
            var clamped = new CardinalityLimit
            {
                MaxValues = Math.Max(1, limit.MaxValues),
                TtlSeconds = Math.Max(1.0, limit.TtlSeconds),
            };
            Limits[key] = clamped;
            Expiry.Remove(key);
            Volatile.Write(ref _limited, true);
        }
    }

    public static IReadOnlyDictionary<string, CardinalityLimit> GetCardinalityLimits()
    {
        lock (Gate)
        {
            return Limits.ToDictionary(
                kv => kv.Key,
                kv => new CardinalityLimit { MaxValues = kv.Value.MaxValues, TtlSeconds = kv.Value.TtlSeconds },
                StringComparer.Ordinal);
        }
    }

    public static void ClearCardinalityLimits()
    {
        lock (Gate)
        {
            Limits.Clear();
            Expiry.Clear();
            Volatile.Write(ref _limited, false);
        }
    }

    public static Dictionary<string, string> GuardAttributes(IReadOnlyDictionary<string, string> attrs)
    {
        var result = new Dictionary<string, string>(StringComparer.Ordinal);
        lock (Gate)
        {
            foreach (var (key, value) in attrs) result[key] = Admits(key, value) ? value : Overflow;
        }
        return result;
    }

    /// <summary>
    /// Guard one attribute of a measurement. A value that is not a string counts
    /// by its string form, and keeps its type unless it is replaced.
    /// </summary>
    internal static object? GuardValue(string key, object? value)
    {
        // Every tag of every measurement comes through here, and most
        // applications register no limit, so they take no lock.
        if (!Volatile.Read(ref _limited)) return value;
        lock (Gate)
        {
            return !Limits.ContainsKey(key) || Admits(key, Text(value)) ? value : Overflow;
        }
    }

    /// <summary>The culture-invariant string form of a value; a sequence is its elements', not its type name.</summary>
    internal static string Text(object? value) => value is IEnumerable items and not string
        ? string.Join(',', items.Cast<object?>().Select(Text))
        : Convert.ToString(value, CultureInfo.InvariantCulture) ?? "";

    /// <summary>Whether the value may pass, taking one of the key's places if it is new. Call under the gate.</summary>
    private static bool Admits(string key, string value)
    {
        if (!Limits.TryGetValue(key, out var limit)) return true;
        // Already replaced once: it must not take a real value's place.
        if (value == Overflow) return false;
        if (!Expiry.TryGetValue(key, out var seen))
        {
            Expiry[key] = seen = new Dictionary<string, DateTimeOffset>(StringComparer.Ordinal);
        }
        var now = DateTimeOffset.UtcNow;
        if (seen.TryGetValue(value, out var until) && until > now) return true;
        // Expired values matter only when one of their places is needed.
        if (seen.Count >= limit.MaxValues)
        {
            foreach (var stale in seen.Where(kv => kv.Value <= now).ToList()) seen.Remove(stale.Key);
            if (seen.Count >= limit.MaxValues) return false;
        }
        seen[value] = now.AddSeconds(limit.TtlSeconds);
        return true;
    }

    internal static void Reset() => ClearCardinalityLimits();
}
