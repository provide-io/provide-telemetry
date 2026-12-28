// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.

namespace Provide.Telemetry.AspNetCore;

public sealed class TelemetryOptions
{
    /// <summary>False ignores incoming traceparent, tracestate and baggage at a public boundary.</summary>
    public bool TrustIncomingTrace { get; init; } = true;
}
