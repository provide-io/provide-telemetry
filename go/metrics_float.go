// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"log/slog"
	"math"
	"sync/atomic"
)

// FloatCounter is a monotonically increasing instrument that takes fractional
// amounts, such as seconds of CPU time or a cost. Counter takes whole numbers.
type FloatCounter interface {
	Add(ctx context.Context, value float64, attrs ...slog.Attr)
}

// FloatCounterBackend is the optional half of Backend that supports
// FloatCounter. It is separate from Backend so adding it does not break
// third-party Backend implementations; without it, a FloatCounter only counts
// in process.
type FloatCounterBackend interface {
	NewFloatCounter(name string, opts InstrumentOptions) (FloatCounter, bool)
}

type _backendFloatCounter struct {
	name  string
	inner FloatCounter
}

func (c *_backendFloatCounter) Add(ctx context.Context, value float64, attrs ...slog.Attr) {
	_measure(c.name, func() { c.inner.Add(ctx, value, _guardAttrs(attrs)...) })
}

// _atomicFloatCounter is the in-process fallback FloatCounter.
type _atomicFloatCounter struct {
	name  string
	value atomic.Uint64 // float64 bits
}

func (c *_atomicFloatCounter) Add(_ context.Context, value float64, _ ...slog.Attr) {
	_measure(c.name, func() { _addFloat(&c.value, value) })
}

// Value returns the current counter value.
func (c *_atomicFloatCounter) Value() float64 { return math.Float64frombits(c.value.Load()) }

// NewFloatCounter creates a named FloatCounter with in-process atomic fallback.
func NewFloatCounter(name string, opts ...Option) FloatCounter {
	if backend, ok := _activeBackend().(FloatCounterBackend); ok {
		if counter, ok := backend.NewFloatCounter(name, _applyOptions(opts).snapshot()); ok && counter != nil {
			return &_backendFloatCounter{name: name, inner: counter}
		}
	}
	return &_atomicFloatCounter{name: name}
}
