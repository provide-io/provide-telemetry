// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"fmt"
	"net/url"
	"os"
)

// redactConfigKeys are the map keys used by RedactConfig.
const (
	_cfgKeyOTLPEndpoint  = "otlp_endpoint"
	_cfgKeyOTLPHeaders   = "otlp_headers"
	_cfgKeySignalLogging = "logging"
	_cfgKeySignalTracing = "tracing"
)

// Log format constants.
const (
	LogFormatConsole = "console"
	LogFormatJSON    = "json"
	LogFormatPretty  = "pretty"
)

// Log level constants.
const (
	LogLevelTrace    = "TRACE"
	LogLevelDebug    = "DEBUG"
	LogLevelInfo     = "INFO"
	LogLevelWarn     = "WARN"
	LogLevelWarning  = "WARNING"
	LogLevelError    = "ERROR"
	LogLevelCritical = "CRITICAL"
)

// LoggingConfig holds all logging-related configuration.
type LoggingConfig struct {
	Level             string            // default "INFO"
	Format            string            // default "console" (console|json|pretty)
	IncludeTimestamp  bool              // default true
	IncludeCaller     bool              // default true
	Sanitize          bool              // default true
	PIIMaxDepth       int               // default 0 (use SanitizePayload default of 8)
	OTLPEndpoint      string            // optional
	OTLPEnabled       bool              // default true; env PROVIDE_LOG_OTLP_ENABLED
	OTLPHeaders       map[string]string // optional
	LogCodeAttributes bool              // default false
	PrettyKeyColor    string            // default "dim"
	PrettyValueColor  string            // default ""
	PrettyFields      []string          // default []
	ModuleLevels      map[string]string // default {}
}

// TracingConfig holds all tracing-related configuration.
type TracingConfig struct {
	Enabled      bool    // default true
	SampleRate   float64 // default 1.0 — combined with Sampling.TracesRate for the SDK sampler
	OTLPEndpoint string
	OTLPHeaders  map[string]string
}

// EffectiveTracesSampleRate returns min(Sampling.TracesRate, Tracing.SampleRate).
// This is the rate applied to the OTel SDK ParentBased(TraceIDRatioBased) sampler
// and (when no live OTel tracer provider is installed) the facade ShouldSample gate.
func (c *TelemetryConfig) EffectiveTracesSampleRate() float64 {
	if c == nil {
		return 1.0
	}
	return min(c.Sampling.TracesRate, c.Tracing.SampleRate)
}

// MetricsConfig holds all metrics-related configuration.
type MetricsConfig struct {
	Enabled      bool // default true
	OTLPEndpoint string
	OTLPHeaders  map[string]string
	// Exporters lists the metric exporters from OTEL_METRICS_EXPORTER: any of
	// "otlp" and "prometheus", or empty for none. Default ["otlp"].
	Exporters []string
	// ExporterWarnings lists what OTEL_METRICS_EXPORTER asked for that was
	// ignored, in the spec's wording; setup logs each one and reports them as
	// HealthSnapshot.SetupError. Nil when nothing was ignored.
	ExporterWarnings []string
	// HealthOTLP also exports the health metrics over OTLP.
	HealthOTLP bool
	Prometheus PrometheusConfig
}

// PrometheusConfig configures the Prometheus pull reader, handler and listener.
// See the prometheus_metrics section of spec/telemetry-api.yaml.
type PrometheusConfig struct {
	// Listen is "false" (default), "true", or "auto" (listen whenever
	// "prometheus" is in MetricsConfig.Exporters).
	Listen string
	Host   string // default "127.0.0.1"
	Port   int    // default 9464; 0 asks the OS for a free port
	Path   string // default "/metrics"
	// Translation is the metric-name translation strategy, one of
	// PrometheusTranslationStrategies. Default "UnderscoreEscapingWithSuffixes".
	Translation string
	ScopeLabels bool   // default false
	TargetInfo  bool   // default true
	Runtime     bool   // also serve go_* and process_*; default false
	WebConfig   string // path to a Prometheus web config file; empty = plain HTTP
}

// HasExporter reports whether name is one of the configured metric exporters.
func (m MetricsConfig) HasExporter(name string) bool {
	for _, e := range m.Exporters {
		if e == name {
			return true
		}
	}
	return false
}

// PrometheusListenerEnabled reports whether the standalone Prometheus listener
// should run.
func (m MetricsConfig) PrometheusListenerEnabled() bool {
	if !m.Enabled {
		return false
	}
	switch m.Prometheus.Listen {
	case _prometheusListenTrue:
		return true
	case _prometheusListenAuto:
		return m.HasExporter(_metricsExporterPrometheus)
	default:
		return false
	}
}

// PrometheusReaderEnabled reports whether the Prometheus pull reader should be
// attached. Asking for the listener implies the reader.
func (m MetricsConfig) PrometheusReaderEnabled() bool {
	return m.Enabled && (m.HasExporter(_metricsExporterPrometheus) || m.PrometheusListenerEnabled())
}

// OTLPReaderEnabled reports whether OTLP metrics export is selected. It still
// needs an endpoint to do anything.
func (m MetricsConfig) OTLPReaderEnabled() bool {
	return m.Enabled && m.HasExporter(_metricsExporterOTLP)
}

// SchemaConfig holds event schema validation configuration.
type SchemaConfig struct {
	StrictEventName bool
	RequiredKeys    []string
}

// SamplingConfig holds per-signal sampling rates and log correlation policy.
type SamplingConfig struct {
	LogsRate        float64 // default 1.0
	TracesRate      float64 // default 1.0
	MetricsRate     float64 // default 1.0
	LogsFollowTrace bool    // use the current trace's sampled flag when known
}

// BackpressureConfig holds bounded queue configuration.
type BackpressureConfig struct {
	LogsMaxSize    int // default 0
	TracesMaxSize  int
	MetricsMaxSize int
}

// ExporterPolicyConfig holds retry/timeout/fail-open policy for exporters.
type ExporterPolicyConfig struct {
	LogsRetries    int
	TracesRetries  int
	MetricsRetries int

	LogsBackoffSeconds    float64
	TracesBackoffSeconds  float64
	MetricsBackoffSeconds float64

	LogsTimeoutSeconds    float64 // default 10.0
	TracesTimeoutSeconds  float64 // default 10.0
	MetricsTimeoutSeconds float64 // default 10.0

	// LogsShutdownTimeoutSeconds bounds ShutdownTelemetry's per-provider
	// flush+shutdown when the caller's context has no deadline. Mirrors
	// PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS. Default 5.0.
	LogsShutdownTimeoutSeconds float64

	LogsFailOpen    bool // default true
	TracesFailOpen  bool // default true
	MetricsFailOpen bool // default true

	LogsAllowBlockingInEventLoop    bool
	TracesAllowBlockingInEventLoop  bool
	MetricsAllowBlockingInEventLoop bool
}

// SLOConfig holds SLO metric configuration.
type SLOConfig struct {
	EnableREDMetrics     bool
	EnableUSEMetrics     bool
	IncludeErrorTaxonomy bool // default true
}

// SecurityConfig holds attribute security limits.
type SecurityConfig struct {
	MaxAttrValueLength int // default 1024
	MaxAttrCount       int // default 64
	MaxNestingDepth    int // default 8
}

// RuntimeOverrides contains only hot-reloadable fields.
// Nil pointer fields mean "keep current value".
type RuntimeOverrides struct {
	Sampling     *SamplingConfig
	Backpressure *BackpressureConfig
	Exporter     *ExporterPolicyConfig
	Security     *SecurityConfig
	SLO          *SLOConfig
	EventSchema  *SchemaConfig
	PIIMaxDepth  *int
	StrictSchema *bool
	// Logging replaces the active LoggingConfig when non-nil. Level, Format,
	// and ModuleLevels take effect on the next GetLogger() call; provider-
	// changing fields (OTLPEndpoint, OTLPHeaders) must match the active
	// config — callers should use ReconfigureTelemetry for those.
	Logging *LoggingConfig
}

// TelemetryConfig is the top-level configuration for provide-telemetry.
type TelemetryConfig struct {
	ServiceName  string // default "provide-service"
	Environment  string // default "dev"
	Version      string // default "0.0.0"
	StrictSchema bool
	// StrictConfig makes config parsing fail on a value it would otherwise warn
	// about and ignore. Today that is OTEL_METRICS_EXPORTER only.
	StrictConfig bool
	Logging      LoggingConfig
	Tracing      TracingConfig
	Metrics      MetricsConfig
	EventSchema  SchemaConfig
	Sampling     SamplingConfig
	Backpressure BackpressureConfig
	Exporter     ExporterPolicyConfig
	SLO          SLOConfig
	Security     SecurityConfig
}

// _mask stands in for what a masked header value hides.
const _mask = "****"

// maskHeaderValue masks a header value: shows first 4 chars + **** if >= 8 chars, else ****.
func maskHeaderValue(v string) string {
	if len(v) < 8 {
		return _mask
	}
	return v[:4] + _mask
}

// maskHeaders returns a copy of h with all values masked.
func maskHeaders(h map[string]string) map[string]string {
	masked := make(map[string]string, len(h))
	for k, v := range h {
		masked[k] = maskHeaderValue(v)
	}
	return masked
}

// maskEndpointURL masks the password component of a URL's userinfo, if present.
// We rebuild the string manually to avoid url.URL.String() percent-encoding the
// asterisks in "****".
func maskEndpointURL(raw string) string {
	u, err := url.Parse(raw)
	if err != nil || u.User == nil {
		return raw
	}
	pass, hasPass := u.User.Password()
	if !hasPass || pass == "" {
		return raw
	}
	// Reconstruct: scheme://user:****@host[:port]/path?query
	host := u.Hostname()
	if port := u.Port(); port != "" {
		host = host + ":" + port
	}
	masked := u.Scheme + "://" + u.User.Username() + ":****@" + host + u.RequestURI()
	return masked
}

// RedactedString returns a string representation of the config with secrets masked.
func (c *TelemetryConfig) RedactedString() string {
	return fmt.Sprintf(
		"TelemetryConfig{ServiceName:%q, Environment:%q, Logging.OTLPHeaders:%v, Tracing.OTLPHeaders:%v, Tracing.OTLPEndpoint:%q, Metrics.OTLPHeaders:%v, Metrics.OTLPEndpoint:%q}",
		c.ServiceName, c.Environment,
		maskHeaders(c.Logging.OTLPHeaders),
		maskHeaders(c.Tracing.OTLPHeaders),
		maskEndpointURL(c.Tracing.OTLPEndpoint),
		maskHeaders(c.Metrics.OTLPHeaders),
		maskEndpointURL(c.Metrics.OTLPEndpoint),
	)
}

// String implements fmt.Stringer and always returns a redacted representation.
func (c *TelemetryConfig) String() string { return c.RedactedString() }

// GoString implements fmt.GoStringer and always returns a redacted representation.
func (c *TelemetryConfig) GoString() string { return c.RedactedString() }

// RedactConfig returns the config fields as a map with OTLP headers and
// endpoint passwords masked. Safe to log or store — no secrets are exposed.
func RedactConfig(c *TelemetryConfig) map[string]interface{} {
	return map[string]interface{}{
		"service_name": c.ServiceName,
		"environment":  c.Environment,
		_wireVersion:   c.Version,
		_cfgKeySignalLogging: map[string]interface{}{
			_cfgKeyOTLPEndpoint: maskEndpointURL(c.Logging.OTLPEndpoint),
			_cfgKeyOTLPHeaders:  maskHeaders(c.Logging.OTLPHeaders),
		},
		_cfgKeySignalTracing: map[string]interface{}{
			_cfgKeyOTLPEndpoint: maskEndpointURL(c.Tracing.OTLPEndpoint),
			_cfgKeyOTLPHeaders:  maskHeaders(c.Tracing.OTLPHeaders),
		},
		signalMetrics: map[string]interface{}{
			_cfgKeyOTLPEndpoint: maskEndpointURL(c.Metrics.OTLPEndpoint),
			_cfgKeyOTLPHeaders:  maskHeaders(c.Metrics.OTLPHeaders),
		},
	}
}

// DefaultTelemetryConfig returns a *TelemetryConfig with all defaults applied.
func DefaultTelemetryConfig() *TelemetryConfig {
	return &TelemetryConfig{
		ServiceName: "provide-service",
		Environment: "dev",
		Version:     "0.0.0",
		Logging: LoggingConfig{
			Level:            LogLevelInfo,
			Format:           LogFormatConsole,
			IncludeTimestamp: true,
			IncludeCaller:    true,
			Sanitize:         true,
			OTLPEnabled:      true,
			OTLPHeaders:      map[string]string{},
			PrettyKeyColor:   _prettyColorDimName,
			PrettyValueColor: "",
			PrettyFields:     []string{},
			ModuleLevels:     map[string]string{},
		},
		Tracing: TracingConfig{
			Enabled:     true,
			SampleRate:  1.0,
			OTLPHeaders: map[string]string{},
		},
		Metrics: MetricsConfig{
			Enabled:     true,
			OTLPHeaders: map[string]string{},
			Exporters:   []string{_metricsExporterOTLP},
			Prometheus: PrometheusConfig{
				Listen:      _prometheusListenFalse,
				Host:        _prometheusDefaultHost,
				Port:        _prometheusDefaultPort,
				Path:        _prometheusDefaultPath,
				Translation: _prometheusDefaultTranslation,
				TargetInfo:  true,
			},
		},
		EventSchema: SchemaConfig{
			RequiredKeys: []string{},
		},
		Sampling: SamplingConfig{
			LogsRate:    1.0,
			TracesRate:  1.0,
			MetricsRate: 1.0,
		},
		Exporter: ExporterPolicyConfig{
			LogsTimeoutSeconds:         10.0,
			TracesTimeoutSeconds:       10.0,
			MetricsTimeoutSeconds:      10.0,
			LogsShutdownTimeoutSeconds: 5.0,
			LogsFailOpen:               true,
			TracesFailOpen:             true,
			MetricsFailOpen:            true,
		},
		SLO: SLOConfig{
			IncludeErrorTaxonomy: true,
		},
		Security: SecurityConfig{
			MaxAttrValueLength: 1024,
			MaxAttrCount:       64,
			MaxNestingDepth:    8,
		},
	}
}

// ConfigFromEnv reads environment variables and returns a fully populated *TelemetryConfig.
// Returns *ConfigurationError for invalid values.
func ConfigFromEnv() (*TelemetryConfig, error) {
	cfg := DefaultTelemetryConfig()
	env := os.Getenv
	helpers := []func(*TelemetryConfig, func(string) string) error{
		applyTopLevelEnv,
		applyLoggingEnv,
		applyExporterEnv,
		applyTracingEnv,
		applyMetricsEnv,
		applyPrometheusEnv,
		applySamplingEnv,
		applyBackpressureEnv,
		applySLOEnv,
		applySecurityEnv,
	}
	for _, fn := range helpers {
		if err := fn(cfg, env); err != nil {
			return nil, err
		}
	}
	return cfg, nil
}
