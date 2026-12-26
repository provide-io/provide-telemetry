// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

// SignalStatus describes whether a telemetry signal is enabled, provider-backed,
// or running on the local fallback path.
type SignalStatus struct {
	Logs    bool
	Traces  bool
	Metrics bool
}

// RuntimeStatus reports the active runtime/provider state using the shared
// cross-language shape.
type RuntimeStatus struct {
	SetupDone  bool
	Signals    SignalStatus
	Providers  SignalStatus
	Fallback   SignalStatus
	SetupError string
}

// GetRuntimeStatus returns current signal enablement, provider install state,
// fallback mode, and the last setup error if any.
func GetRuntimeStatus() RuntimeStatus {
	setupDone, cfg, providers := _setupSnapshot()

	if cfg == nil {
		var err error
		if cfg, err = ConfigFromEnv(); err != nil {
			cfg = DefaultTelemetryConfig()
		}
	}

	return RuntimeStatus{
		SetupDone: setupDone,
		Signals: SignalStatus{
			Logs:    true,
			Traces:  cfg.Tracing.Enabled,
			Metrics: cfg.Metrics.Enabled,
		},
		Providers: providers,
		Fallback: SignalStatus{
			Logs:    !providers.Logs,
			Traces:  !providers.Traces,
			Metrics: !providers.Metrics,
		},
		SetupError: GetHealthSnapshot().SetupError,
	}
}

// _setupSnapshot reads the setup state under its lock. The unlock is deferred
// because the active backend is asked for its providers here, and a backend that
// panics must not leave every later telemetry call waiting for the lock.
func _setupSnapshot() (setupDone bool, cfg *TelemetryConfig, providers SignalStatus) {
	_setupMu.Lock()
	defer _setupMu.Unlock()
	return _setupDone, cloneTelemetryConfig(_runtimeCfg), _providerStatusLocked()
}
