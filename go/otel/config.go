// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package otel

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"net/url"
	"strconv"
	"strings"

	telemetry "github.com/provide-io/provide-telemetry/go"
	"go.opentelemetry.io/otel/attribute"
	otlploghttp "go.opentelemetry.io/otel/exporters/otlp/otlplog/otlploghttp"
	otlpmetrichttp "go.opentelemetry.io/otel/exporters/otlp/otlpmetric/otlpmetrichttp"
	otlptracehttp "go.opentelemetry.io/otel/exporters/otlp/otlptrace/otlptracehttp"
	otelmetric "go.opentelemetry.io/otel/metric"
	sdklog "go.opentelemetry.io/otel/sdk/log"
	sdkmetric "go.opentelemetry.io/otel/sdk/metric"
	sdkresource "go.opentelemetry.io/otel/sdk/resource"
	sdktrace "go.opentelemetry.io/otel/sdk/trace"
)

func _signalEndpointURL(endpoint, signalPath string) string {
	trimmed := strings.TrimSpace(endpoint)
	if trimmed == "" {
		return ""
	}
	if parsed, err := url.Parse(trimmed); err == nil && parsed.Scheme != "" && parsed.Host != "" {
		currentPath := strings.TrimRight(parsed.Path, "/")
		switch {
		case !strings.HasSuffix(currentPath, signalPath):
			parsed.Path = currentPath + signalPath
		default:
			parsed.Path = currentPath
		}
		return parsed.String()
	}
	if strings.HasSuffix(strings.TrimRight(trimmed, "/"), signalPath) {
		return trimmed
	}
	return strings.TrimRight(trimmed, "/") + signalPath
}

func _validateURLPort(portStr string, parsed *url.URL, signalURL string) error {
	if portStr != "" {
		port, err := strconv.Atoi(portStr)
		if err != nil || port < 1 || port > 65535 {
			return fmt.Errorf("invalid OTLP endpoint port in %q", signalURL)
		}
	}
	// Past an IPv6 literal's "]", or from the start when there is none (-1 + 1).
	hostAfterBracket := parsed.Host[strings.LastIndex(parsed.Host, "]")+1:]
	if portStr == "" && strings.Contains(hostAfterBracket, ":") {
		return fmt.Errorf("invalid OTLP endpoint port in %q", signalURL)
	}
	return nil
}

func _validatedSignalEndpointURL(endpoint, signalPath string) (string, error) {
	if strings.TrimSpace(endpoint) == "" {
		return "", fmt.Errorf("invalid OTLP endpoint URL %q", endpoint)
	}
	signalURL := _signalEndpointURL(endpoint, signalPath)
	parsed, err := url.Parse(signalURL)
	if err != nil {
		return "", err
	}
	if parsed.Scheme == "" || parsed.Host == "" {
		return "", fmt.Errorf("invalid OTLP endpoint URL %q", signalURL)
	}
	if parsed.Scheme != "http" && parsed.Scheme != "https" {
		return "", fmt.Errorf("invalid OTLP endpoint scheme %q in %q", parsed.Scheme, signalURL)
	}
	if err := _validateURLPort(parsed.Port(), parsed, signalURL); err != nil {
		return "", err
	}
	return signalURL, nil
}

// _resourceSchemaURL is the OTel schema URL stamped on the floor and explicit
// resource layers. The env layer carries the empty schema URL, so no layer ever
// triggers a schema-conflict in resource.Merge.
const _resourceSchemaURL = "https://opentelemetry.io/schemas/1.26.0"

// _explicitResourceAttrs returns the identity attributes the caller explicitly
// set — those whose config value differs from the framework default. They form
// the top precedence layer (winning over env); keys left at the default are
// omitted so an OTEL_* env value can still fill them.
func _explicitResourceAttrs(cfg *telemetry.TelemetryConfig) []attribute.KeyValue {
	dflt := telemetry.DefaultTelemetryConfig()
	attrs := make([]attribute.KeyValue, 0, 3)
	if cfg.ServiceName != dflt.ServiceName {
		attrs = append(attrs, attribute.String("service.name", cfg.ServiceName))
	}
	if cfg.Environment != dflt.Environment {
		attrs = append(attrs, attribute.String("deployment.environment", cfg.Environment))
	}
	if cfg.Version != dflt.Version {
		attrs = append(attrs, attribute.String("service.version", cfg.Version))
	}
	return attrs
}

// _buildResource layers the resource as: framework floor < OTEL_* env < explicit
// config. This honors OTEL_RESOURCE_ATTRIBUTES / OTEL_SERVICE_NAME (callers can
// attach host.name, service.instance.id, k8s.*, etc. without a custom provider)
// while an explicitly named service is never hijacked by ambient env, and an
// unset service name is still filled by OTEL_SERVICE_NAME.
//
// A malformed OTEL_RESOURCE_ATTRIBUTES yields a partial resource plus an error;
// the error is intentionally ignored so the well-formed entries are still
// applied (best-effort). resource.New never returns a nil resource, and
// _mergeResources preserves the earlier layer on any merge failure.
func _buildResource(cfg *telemetry.TelemetryConfig) *sdkresource.Resource {
	dflt := telemetry.DefaultTelemetryConfig()
	floor := sdkresource.NewWithAttributes(
		_resourceSchemaURL,
		attribute.String("service.name", dflt.ServiceName),
		attribute.String("deployment.environment", dflt.Environment),
		attribute.String("service.version", dflt.Version),
	)
	envRes, _ := sdkresource.New(context.Background(), sdkresource.WithFromEnv())
	explicit := sdkresource.NewWithAttributes(_resourceSchemaURL, _explicitResourceAttrs(cfg)...)
	// Each _mergeResources call lets the second (argument) resource win, so the
	// order floor → env → explicit yields ascending precedence.
	return _mergeResources(_mergeResources(floor, envRes), explicit)
}

// _mergeResources merges the env-detected resource onto base, with env winning
// on key conflict. If the two carry conflicting non-empty schema URLs (the only
// case resource.Merge reports an error for), base is returned unchanged rather
// than a schemaless blend, keeping the pinned schema URL and service identity.
func _mergeResources(base, envRes *sdkresource.Resource) *sdkresource.Resource {
	merged, err := sdkresource.Merge(base, envRes)
	if err != nil {
		return base
	}
	return merged
}

// _sdkTraceSampler builds ParentBased(TraceIDRatioBased(rate)) from the
// effective traces sample rate. Rate 0 drops all root spans; rate 1 samples all.
func _sdkTraceSampler(cfg *telemetry.TelemetryConfig) sdktrace.Sampler {
	rate := cfg.EffectiveTracesSampleRate()
	return sdktrace.ParentBased(sdktrace.TraceIDRatioBased(rate))
}

func _buildDefaultTracerProvider(cfg *telemetry.TelemetryConfig) (*sdktrace.TracerProvider, error) {
	traceURL, err := _validatedSignalEndpointURL(cfg.Tracing.OTLPEndpoint, "/v1/traces")
	if err != nil {
		return nil, err
	}
	tlsConfig, err := _otlpTLSFor("TRACES")
	if err != nil {
		return nil, err
	}
	opts := []otlptracehttp.Option{
		otlptracehttp.WithEndpointURL(traceURL),
		otlptracehttp.WithHeaders(cfg.Tracing.OTLPHeaders),
		// Since OTel Go v1.48 this exporter also retries transient network
		// failures (connection refused, reset, EOF) until its deadline. Left
		// on, an unreachable collector turns each attempt into a full-length
		// timeout that blocks flush and trips the circuit breaker. For all
		// three signals, retries belong to RunWithResilience
		// (PROVIDE_EXPORTER_*_RETRIES); the exporter's own would stack on them.
		otlptracehttp.WithRetry(otlptracehttp.RetryConfig{Enabled: false}),
	}
	if tlsConfig != nil {
		opts = append(opts, otlptracehttp.WithTLSClientConfig(tlsConfig))
	}
	exporter, err := _newOTLPTraceExporter(context.Background(), opts...)
	if err != nil {
		return nil, err
	}
	return sdktrace.NewTracerProvider(
		sdktrace.WithBatcher(_wrapSpanExporter(exporter)),
		sdktrace.WithResource(_buildResource(cfg)),
		sdktrace.WithSampler(_sdkTraceSampler(cfg)),
	), nil
}

// _wantsDefaultMeterProvider reports whether setup should build a meter
// provider of its own: an OTLP endpoint with otlp selected, or the Prometheus
// reader.
func _wantsDefaultMeterProvider(cfg *telemetry.TelemetryConfig) bool {
	return (cfg.Metrics.OTLPReaderEnabled() && cfg.Metrics.OTLPEndpoint != "") || cfg.Metrics.PrometheusReaderEnabled()
}

// _buildDefaultMeterProvider builds the provider with the readers cfg selects:
// a periodic OTLP reader, the Prometheus pull reader, or both. The returned
// registry is the Prometheus reader's, or nil when it is not attached.
func _buildDefaultMeterProvider(cfg *telemetry.TelemetryConfig) (*sdkmetric.MeterProvider, _promRegistryLike, error) {
	opts := []sdkmetric.Option{sdkmetric.WithResource(_buildResource(cfg))}
	if cfg.Metrics.OTLPReaderEnabled() && cfg.Metrics.OTLPEndpoint != "" {
		reader, err := _newOTLPMetricsReader(cfg)
		var tlsErr *_tlsFileError
		// A TLS file error is noted for setup_error; the pull reader, if any,
		// still serves.
		if !errors.As(err, &tlsErr) {
			if err != nil {
				return nil, nil, err
			}
			opts = append(opts, sdkmetric.WithReader(reader))
		}
	}
	var registry _promRegistryLike
	if cfg.Metrics.PrometheusReaderEnabled() {
		reader, reg, err := _newPrometheusReader(cfg)
		if err != nil {
			return nil, nil, err
		}
		opts = append(opts, sdkmetric.WithReader(reader), sdkmetric.WithView(_prometheusLabelView(cfg.Metrics.Prometheus)))
		registry = reg
	}
	provider := sdkmetric.NewMeterProvider(opts...)
	if cfg.Metrics.HealthOTLP {
		if err := _registerHealth(provider.Meter("provide.telemetry"), telemetry.GetHealthSnapshot); err != nil {
			return nil, nil, err
		}
	}
	return provider, registry, nil
}

func _newOTLPMetricsReader(cfg *telemetry.TelemetryConfig) (sdkmetric.Reader, error) {
	metricsURL, err := _validatedSignalEndpointURL(cfg.Metrics.OTLPEndpoint, "/v1/metrics")
	if err != nil {
		return nil, err
	}
	tlsConfig, err := _otlpTLSFor("METRICS")
	if err != nil {
		return nil, err
	}
	opts := []otlpmetrichttp.Option{
		otlpmetrichttp.WithEndpointURL(metricsURL),
		otlpmetrichttp.WithHeaders(cfg.Metrics.OTLPHeaders),
		otlpmetrichttp.WithRetry(otlpmetrichttp.RetryConfig{Enabled: false}),
	}
	if tlsConfig != nil {
		opts = append(opts, otlpmetrichttp.WithTLSClientConfig(tlsConfig))
	}
	exporter, err := _newOTLPMetricsExporter(context.Background(), opts...)
	if err != nil {
		return nil, err
	}
	return sdkmetric.NewPeriodicReader(_wrapMetricsExporter(exporter)), nil
}

func _buildLoggerProvider(cfg *telemetry.TelemetryConfig) (*sdklog.LoggerProvider, error) {
	logsURL, err := _validatedSignalEndpointURL(cfg.Logging.OTLPEndpoint, "/v1/logs")
	if err != nil {
		return nil, err
	}
	tlsConfig, err := _otlpTLSFor("LOGS")
	if err != nil {
		return nil, err
	}
	opts := []otlploghttp.Option{
		otlploghttp.WithEndpointURL(logsURL),
		otlploghttp.WithHeaders(cfg.Logging.OTLPHeaders),
		otlploghttp.WithRetry(otlploghttp.RetryConfig{Enabled: false}),
	}
	if tlsConfig != nil {
		opts = append(opts, otlploghttp.WithTLSClientConfig(tlsConfig))
	}
	exporter, err := _newOTLPLogExporter(context.Background(), opts...)
	if err != nil {
		return nil, err
	}
	return sdklog.NewLoggerProvider(
		sdklog.WithProcessor(sdklog.NewBatchProcessor(_wrapLogExporter(exporter))),
		sdklog.WithResource(_buildResource(cfg)),
	), nil
}

func _counterOptions(opts telemetry.InstrumentOptions) []otelmetric.Int64CounterOption {
	options := make([]otelmetric.Int64CounterOption, 0, 2)
	if opts.Description != "" {
		options = append(options, otelmetric.WithDescription(opts.Description))
	}
	if opts.Unit != "" {
		options = append(options, otelmetric.WithUnit(opts.Unit))
	}
	return options
}

func _gaugeOptions(opts telemetry.InstrumentOptions) []otelmetric.Float64GaugeOption {
	options := make([]otelmetric.Float64GaugeOption, 0, 2)
	if opts.Description != "" {
		options = append(options, otelmetric.WithDescription(opts.Description))
	}
	if opts.Unit != "" {
		options = append(options, otelmetric.WithUnit(opts.Unit))
	}
	return options
}

func _histogramOptions(opts telemetry.InstrumentOptions) []otelmetric.Float64HistogramOption {
	options := make([]otelmetric.Float64HistogramOption, 0, 2)
	if opts.Description != "" {
		options = append(options, otelmetric.WithDescription(opts.Description))
	}
	if opts.Unit != "" {
		options = append(options, otelmetric.WithUnit(opts.Unit))
	}
	return options
}

func _addOptions(attrs []slog.Attr) []otelmetric.AddOption {
	if len(attrs) == 0 {
		return nil
	}
	keyValues := make([]attribute.KeyValue, 0, len(attrs))
	for _, attr := range attrs {
		keyValues = append(keyValues, _attributeFromSlogAttr(attr))
	}
	return []otelmetric.AddOption{otelmetric.WithAttributes(keyValues...)}
}

func _recordOptions(attrs []slog.Attr) []otelmetric.RecordOption {
	if len(attrs) == 0 {
		return nil
	}
	keyValues := make([]attribute.KeyValue, 0, len(attrs))
	for _, attr := range attrs {
		keyValues = append(keyValues, _attributeFromSlogAttr(attr))
	}
	return []otelmetric.RecordOption{otelmetric.WithAttributes(keyValues...)}
}

func _attributeFromSlogAttr(attr slog.Attr) attribute.KeyValue {
	value := attr.Value.Resolve()
	switch value.Kind() {
	case slog.KindBool:
		return attribute.Bool(attr.Key, value.Bool())
	case slog.KindDuration:
		return attribute.String(attr.Key, value.Duration().String())
	case slog.KindFloat64:
		return attribute.Float64(attr.Key, value.Float64())
	case slog.KindInt64:
		return attribute.Int64(attr.Key, value.Int64())
	case slog.KindString:
		return attribute.String(attr.Key, value.String())
	case slog.KindTime:
		return attribute.String(attr.Key, value.Time().Format("2006-01-02T15:04:05.999999999Z07:00"))
	case slog.KindUint64:
		u := value.Uint64()
		if u > math.MaxInt64 {
			return attribute.String(attr.Key, fmt.Sprint(u))
		}
		return attribute.Int64(attr.Key, int64(u))
	default:
		return attribute.String(attr.Key, fmt.Sprint(value.Any()))
	}
}

func _defaultOTLPTraceExporterFactory(ctx context.Context, opts ...otlptracehttp.Option) (sdktrace.SpanExporter, error) {
	return otlptracehttp.New(ctx, opts...)
}

func _defaultOTLPMetricsExporterFactory(ctx context.Context, opts ...otlpmetrichttp.Option) (sdkmetric.Exporter, error) {
	return otlpmetrichttp.New(ctx, opts...)
}

func _defaultOTLPLogExporterFactory(ctx context.Context, opts ...otlploghttp.Option) (sdklog.Exporter, error) {
	return otlploghttp.New(ctx, opts...)
}

var _newOTLPTraceExporter = _defaultOTLPTraceExporterFactory     //nolint:gochecknoglobals
var _newOTLPMetricsExporter = _defaultOTLPMetricsExporterFactory //nolint:gochecknoglobals
var _newOTLPLogExporter = _defaultOTLPLogExporterFactory         //nolint:gochecknoglobals
