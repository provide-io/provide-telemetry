// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"log/slog"
	"reflect"
	"testing"
)

type _floatCounterSpy struct {
	total float64
	attrs []slog.Attr
}

func (c *_floatCounterSpy) Add(_ context.Context, value float64, attrs ...slog.Attr) {
	c.total += value
	c.attrs = attrs
}

type _floatBackend struct {
	_stubBackend
	counter FloatCounter
	opts    InstrumentOptions
	ok      bool
}

func (b *_floatBackend) NewFloatCounter(_ string, opts InstrumentOptions) (FloatCounter, bool) {
	b.opts = opts
	return b.counter, b.ok
}

func _useBackend(t *testing.T, backend Backend) {
	t.Helper()
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	RegisterBackend("test-float", backend)
	t.Cleanup(func() { UnregisterBackend("test-float") })
}

func TestFloatCounter_FallsBackInProcess(t *testing.T) {
	spy := &_floatCounterSpy{}
	backends := map[string]Backend{
		"no float support": &_stubBackend{},
		"refused":          &_floatBackend{counter: spy},
		"nil counter":      &_floatBackend{ok: true},
	}
	for name, backend := range backends {
		t.Run(name, func(t *testing.T) {
			_useBackend(t, backend)
			counter, ok := NewFloatCounter("cost").(*_atomicFloatCounter)
			if !ok {
				t.Fatal("want the in-process counter")
			}
			before := GetHealthSnapshot().MetricsEmitted
			counter.Add(context.Background(), 0.25)
			counter.Add(context.Background(), 1.5)
			if counter.Value() != 1.75 || GetHealthSnapshot().MetricsEmitted-before != 2 {
				t.Errorf("value %v, counted %d", counter.Value(), GetHealthSnapshot().MetricsEmitted-before)
			}
		})
	}
}

func TestFloatCounter_ReachesTheBackend(t *testing.T) {
	_resetCardinalityLimits()
	t.Cleanup(_resetCardinalityLimits)
	SetCardinalityLimit("tenant", CardinalityLimit{MaxValues: 1, TTLSeconds: 60})
	spy := &_floatCounterSpy{}
	backend := &_floatBackend{counter: spy, ok: true}
	_useBackend(t, backend)
	counter := NewFloatCounter("cost", WithUnit("USD"), WithDescription("spend"))
	counter.Add(context.Background(), 0.5, slog.String("tenant", "a"))
	counter.Add(context.Background(), 0.25, slog.String("tenant", "b"))
	if spy.total != 0.75 || !reflect.DeepEqual(spy.attrs, []slog.Attr{slog.String("tenant", "__overflow__")}) {
		t.Errorf("total %v, last attributes %v", spy.total, spy.attrs)
	}
	if backend.opts != (InstrumentOptions{Description: "spend", Unit: "USD"}) {
		t.Errorf("options = %+v", backend.opts)
	}
}
