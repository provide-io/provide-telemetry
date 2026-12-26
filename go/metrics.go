// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"fmt"
	"log/slog"
	"math"
	"sync/atomic"
)

// Option configures optional instrument metadata.
type Option func(*_instrumentOptions)

type _instrumentOptions struct {
	description string
	unit        string
	boundaries  []float64
}

func (o *_instrumentOptions) snapshot() InstrumentOptions {
	if o == nil {
		return InstrumentOptions{}
	}
	return InstrumentOptions{
		Description: o.description,
		Unit:        o.unit,
	}
}

// WithDescription sets a human-readable description on the instrument.
func WithDescription(desc string) Option {
	return func(o *_instrumentOptions) { o.description = desc }
}

// WithUnit sets the unit label on the instrument.
func WithUnit(unit string) Option {
	return func(o *_instrumentOptions) { o.unit = unit }
}

// WithBoundaries sets a histogram's bucket boundaries: the upper bound of each
// finite bucket, in ascending order. The +Inf bucket is always added; do not
// list it. A view the host configured on its own MeterProvider wins over these.
//
// Boundaries that are not strictly increasing and finite are ignored with a
// warning, leaving the default buckets. Other instruments ignore the option.
func WithBoundaries(boundaries ...float64) Option {
	return func(o *_instrumentOptions) { o.boundaries = boundaries }
}

// _validBoundaries returns boundaries, or nil for the default buckets when there
// are none or they cannot be used; the latter is logged.
func _validBoundaries(name string, boundaries []float64) []float64 {
	previous := math.Inf(-1)
	for _, b := range boundaries {
		// Negated so that NaN, which compares false to everything, is refused.
		if !(b > previous) || math.IsInf(b, 1) {
			if logger := Logger(); logger != nil {
				logger.Warn("metrics.histogram.invalid_boundaries",
					slog.String("instrument", name), slog.String("boundaries", fmt.Sprint(boundaries)))
			}
			return nil
		}
		previous = b
	}
	return boundaries
}

// _applyOptions applies all Option functions to a fresh _instrumentOptions.
func _applyOptions(opts []Option) *_instrumentOptions {
	o := &_instrumentOptions{}
	for _, fn := range opts {
		fn(o)
	}
	return o
}

// Counter is a monotonically increasing integer instrument.
type Counter interface {
	Add(ctx context.Context, value int64, attrs ...slog.Attr)
}

// Gauge is a floating-point instrument that holds the last-written value.
type Gauge interface {
	Set(ctx context.Context, value float64, attrs ...slog.Attr)
}

// Histogram records individual observations and tracks count and sum.
type Histogram interface {
	Record(ctx context.Context, value float64, attrs ...slog.Attr)
}

type _backendCounter struct {
	name  string
	inner Counter
}

type _backendGauge struct {
	name  string
	inner Gauge
}

type _backendHistogram struct {
	name  string
	inner Histogram
}

// _atomicCounter is the in-process fallback Counter backed by atomic.Int64.
type _atomicCounter struct {
	name  string
	value atomic.Int64
}

// Add increments the counter by value, subject to consent, sampling and backpressure.
func (c *_atomicCounter) Add(ctx context.Context, value int64, attrs ...slog.Attr) {
	_ = ctx
	_ = attrs
	if !MetricsEnabled() {
		return
	}
	if !ShouldAllow(signalMetrics, "") {
		return
	}
	if sampled, _ := ShouldSample(signalMetrics, c.name); !sampled { // signalMetrics is a package-level constant; err is always nil
		return
	}
	ticket := TryAcquire(signalMetrics)
	if ticket == nil {
		return
	}
	defer Release(ticket)
	c.value.Add(value)
	_incMetricsRecorded()
}

// Value returns the current counter value.
func (c *_atomicCounter) Value() int64 { return c.value.Load() }

// _atomicGauge is the in-process fallback Gauge backed by atomic.Uint64 (float64 bits).
type _atomicGauge struct {
	name  string
	value atomic.Uint64
}

// Set stores value as the current gauge reading, subject to consent, sampling and backpressure.
func (g *_atomicGauge) Set(ctx context.Context, value float64, attrs ...slog.Attr) {
	_ = ctx
	_ = attrs
	if !MetricsEnabled() {
		return
	}
	if !ShouldAllow(signalMetrics, "") {
		return
	}
	if sampled, _ := ShouldSample(signalMetrics, g.name); !sampled { // signalMetrics is a package-level constant; err is always nil
		return
	}
	ticket := TryAcquire(signalMetrics)
	if ticket == nil {
		return
	}
	defer Release(ticket)
	g.value.Store(math.Float64bits(value))
	_incMetricsRecorded()
}

// Value returns the current gauge reading.
func (g *_atomicGauge) Value() float64 { return math.Float64frombits(g.value.Load()) }

// _atomicHistogram is the in-process fallback Histogram backed by atomic integers.
type _atomicHistogram struct {
	name  string
	count atomic.Int64
	sum   atomic.Uint64 // stores float64 bits
}

// Record adds a single observation, subject to consent, sampling and backpressure.
func (h *_atomicHistogram) Record(ctx context.Context, value float64, attrs ...slog.Attr) {
	_ = ctx
	_ = attrs
	if !MetricsEnabled() {
		return
	}
	if !ShouldAllow(signalMetrics, "") {
		return
	}
	if sampled, _ := ShouldSample(signalMetrics, h.name); !sampled { // signalMetrics is a package-level constant; err is always nil
		return
	}
	ticket := TryAcquire(signalMetrics)
	if ticket == nil {
		return
	}
	defer Release(ticket)
	h.count.Add(1)
	for {
		old := h.sum.Load()
		newVal := math.Float64bits(math.Float64frombits(old) + value)
		if h.sum.CompareAndSwap(old, newVal) {
			break
		}
	}
	_incMetricsRecorded()
}

// Count returns the number of observations recorded.
func (h *_atomicHistogram) Count() int64 { return h.count.Load() }

// Sum returns the running sum of all observed values.
func (h *_atomicHistogram) Sum() float64 { return math.Float64frombits(h.sum.Load()) }

// NewCounter creates a named Counter with in-process atomic fallback.
func NewCounter(name string, opts ...Option) Counter {
	applied := _applyOptions(opts)
	if backend := _activeBackend(); backend != nil {
		if counter, ok := backend.NewCounter(name, applied.snapshot()); ok && counter != nil {
			return &_backendCounter{name: name, inner: counter}
		}
	}
	return &_atomicCounter{name: name}
}

// NewGauge creates a named Gauge with in-process atomic fallback.
func NewGauge(name string, opts ...Option) Gauge {
	applied := _applyOptions(opts)
	if backend := _activeBackend(); backend != nil {
		if gauge, ok := backend.NewGauge(name, applied.snapshot()); ok && gauge != nil {
			return &_backendGauge{name: name, inner: gauge}
		}
	}
	return &_atomicGauge{name: name}
}

// NewHistogram creates a named Histogram with in-process atomic fallback.
func NewHistogram(name string, opts ...Option) Histogram {
	applied := _applyOptions(opts)
	applied.boundaries = _validBoundaries(name, applied.boundaries)
	if backend := _activeBackend(); backend != nil {
		if histogram, ok := _newBackendHistogram(backend, name, applied); ok && histogram != nil {
			return &_backendHistogram{name: name, inner: histogram}
		}
	}
	return &_atomicHistogram{name: name}
}

func _newBackendHistogram(backend Backend, name string, applied *_instrumentOptions) (Histogram, bool) {
	if len(applied.boundaries) > 0 {
		if b, ok := backend.(BoundariesBackend); ok {
			return b.NewHistogramWithBoundaries(name, applied.snapshot(), applied.boundaries)
		}
	}
	return backend.NewHistogram(name, applied.snapshot())
}

// GetMeter returns a named backend meter when an optional provider backend has
// been installed. For the built-in OTel backend, import
// github.com/provide-io/provide-telemetry/go/otel and either rely on OTLP
// environment variables or call SetupTelemetry(WithMeterProvider(mp)).
// Returns nil if no provider backend has been wired.
func GetMeter(name string) any {
	if backend := _activeBackend(); backend != nil {
		return backend.Meter(name)
	}
	return nil
}

func (c *_backendCounter) Add(ctx context.Context, value int64, attrs ...slog.Attr) {
	if !MetricsEnabled() {
		return
	}
	if !ShouldAllow(signalMetrics, "") {
		return
	}
	if sampled, _ := ShouldSample(signalMetrics, c.name); !sampled {
		return
	}
	ticket := TryAcquire(signalMetrics)
	if ticket == nil {
		return
	}
	defer Release(ticket)
	c.inner.Add(ctx, value, attrs...)
	_incMetricsRecorded()
}

func (g *_backendGauge) Set(ctx context.Context, value float64, attrs ...slog.Attr) {
	if !MetricsEnabled() {
		return
	}
	if !ShouldAllow(signalMetrics, "") {
		return
	}
	if sampled, _ := ShouldSample(signalMetrics, g.name); !sampled {
		return
	}
	ticket := TryAcquire(signalMetrics)
	if ticket == nil {
		return
	}
	defer Release(ticket)
	g.inner.Set(ctx, value, attrs...)
	_incMetricsRecorded()
}

func (h *_backendHistogram) Record(ctx context.Context, value float64, attrs ...slog.Attr) {
	if !MetricsEnabled() {
		return
	}
	if !ShouldAllow(signalMetrics, "") {
		return
	}
	if sampled, _ := ShouldSample(signalMetrics, h.name); !sampled {
		return
	}
	ticket := TryAcquire(signalMetrics)
	if ticket == nil {
		return
	}
	defer Release(ticket)
	h.inner.Record(ctx, value, attrs...)
	_incMetricsRecorded()
}
