// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"bytes"
	"log/slog"
	"math"
	"reflect"
	"strings"
	"testing"
)

// _boundariesFake is a backend that supports bucket boundaries.
type _boundariesFake struct {
	_fakeBackend
	opts       InstrumentOptions
	boundaries []float64
}

func (b *_boundariesFake) NewHistogramWithBoundaries(name string, opts InstrumentOptions, boundaries []float64) (Histogram, bool) {
	b.opts, b.boundaries = opts, boundaries
	return b.NewHistogram(name, opts)
}

func _boundariesSetup(t *testing.T, backend Backend) *bytes.Buffer {
	t.Helper()
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	RegisterBackend("fake", backend)
	t.Cleanup(func() { UnregisterBackend("fake") })
	t.Setenv("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318")
	if _, err := SetupTelemetry(); err != nil {
		t.Fatal(err)
	}
	logs := &bytes.Buffer{}
	_activeLogger.Store(slog.New(slog.NewTextHandler(logs, nil)))
	return logs
}

func TestNewHistogram_BoundariesReachTheBackend(t *testing.T) {
	for _, boundaries := range [][]float64{{1, 2.5}, {-3}} {
		backend := &_boundariesFake{}
		logs := _boundariesSetup(t, backend)
		NewHistogram("h", WithUnit("ms"), WithBoundaries(boundaries...))
		if !reflect.DeepEqual(backend.boundaries, boundaries) || backend.opts.Unit != "ms" {
			t.Errorf("backend got %v %+v, want %v", backend.boundaries, backend.opts, boundaries)
		}
		if logs.Len() != 0 {
			t.Errorf("unexpected log: %s", logs)
		}
	}
}

func TestNewHistogram_UnusableBoundariesWarnAndUseTheDefault(t *testing.T) {
	for _, boundaries := range [][]float64{{2, 1}, {1, 1}, {math.NaN()}, {1, math.Inf(1)}, {math.Inf(-1), 1}} {
		backend := &_boundariesFake{}
		logs := _boundariesSetup(t, backend)
		h := NewHistogram("h", WithBoundaries(boundaries...))
		if _, ok := h.(*_backendHistogram); !ok || backend.boundaries != nil {
			t.Errorf("%v: got %T with %v, want a backend histogram without boundaries", boundaries, h, backend.boundaries)
		}
		if got := logs.String(); strings.Count(got, "metrics.histogram.invalid_boundaries") != 1 || !strings.Contains(got, "instrument=h") {
			t.Errorf("%v: log = %q", boundaries, got)
		}
	}
}

func TestNewHistogram_BoundariesWithoutBackendSupport(t *testing.T) {
	_boundariesSetup(t, &_fakeBackend{})
	if h, ok := NewHistogram("h", WithBoundaries(1)).(*_backendHistogram); !ok {
		t.Errorf("got %T, want the backend's plain histogram", h)
	}
}

func TestNewHistogram_UnusableBoundariesWithoutALogger(t *testing.T) {
	resetSetupState(t)
	previous := _activeLogger.Swap(nil)
	t.Cleanup(func() { _activeLogger.Store(previous) })
	if NewHistogram("h", WithBoundaries(2, 1)) == nil {
		t.Error("no histogram")
	}
}

func TestNewHistogram_WithoutBoundariesUsesThePlainConstructor(t *testing.T) {
	backend := &_boundariesFake{}
	_boundariesSetup(t, backend)
	NewHistogram("h", WithUnit("ms"))
	if backend.opts.Unit != "" {
		t.Error("NewHistogramWithBoundaries called for a histogram without boundaries")
	}
}
