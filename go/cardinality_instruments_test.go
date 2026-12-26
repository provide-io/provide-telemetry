// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"log/slog"
	"reflect"
	"testing"
)

func _limitTenant(t *testing.T) {
	t.Helper()
	_resetCardinalityLimits()
	t.Cleanup(_resetCardinalityLimits)
	SetCardinalityLimit("tenant", CardinalityLimit{MaxValues: 2, TTLSeconds: 60})
}

func TestGuardAttrs_ReplacesOnlyValuesOverTheLimit(t *testing.T) {
	_limitTenant(t)
	over := slog.String("tenant", "__overflow__")
	for _, step := range []struct{ in, want []slog.Attr }{
		{[]slog.Attr{slog.Int("tenant", 1)}, []slog.Attr{slog.Int("tenant", 1)}},
		// An already guarded value takes no slot, so "b" still fits.
		{[]slog.Attr{over}, []slog.Attr{over}},
		{[]slog.Attr{slog.String("tenant", "b")}, []slog.Attr{slog.String("tenant", "b")}},
		{[]slog.Attr{slog.String("zone", "z"), slog.Bool("tenant", true)}, []slog.Attr{slog.String("zone", "z"), over}},
		{[]slog.Attr{slog.Int("tenant", 1)}, []slog.Attr{slog.Int("tenant", 1)}},
	} {
		in := append([]slog.Attr(nil), step.in...)
		if got := _guardAttrs(step.in); !reflect.DeepEqual(got, step.want) {
			t.Errorf("%v became %v, want %v", in, got, step.want)
		}
		if !reflect.DeepEqual(step.in, in) {
			t.Errorf("the caller's attributes were changed to %v", step.in)
		}
	}
	twice := []slog.Attr{slog.String("tenant", "c"), slog.String("tenant", "d")}
	if got := _guardAttrs(twice); !reflect.DeepEqual(got, []slog.Attr{over, over}) {
		t.Errorf("both values are over the limit, got %v", got)
	}
}

func TestGuardAttributes_OverflowValueTakesNoSlot(t *testing.T) {
	_limitTenant(t)
	for _, v := range []string{"__overflow__", "a", "b"} {
		if got := GuardAttributes(map[string]string{"tenant": v})["tenant"]; got != v {
			t.Errorf("%q became %q", v, got)
		}
	}
}

type _attrSpy struct{ attrs []slog.Attr }

func (s *_attrSpy) Set(_ context.Context, _ float64, attrs ...slog.Attr)    { s.attrs = attrs }
func (s *_attrSpy) Record(_ context.Context, _ float64, attrs ...slog.Attr) { s.attrs = attrs }

type _counterSpy struct{ attrs []slog.Attr }

func (s *_counterSpy) Add(_ context.Context, _ int64, attrs ...slog.Attr) { s.attrs = attrs }

// Every instrument applies the limits without the caller asking.
func TestCardinalityLimits_ApplyToEveryInstrument(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	ctx := context.Background()
	counter, other := &_counterSpy{}, &_attrSpy{}
	instruments := map[string]func(slog.Attr) []slog.Attr{
		"counter": func(a slog.Attr) []slog.Attr {
			(&_backendCounter{name: "c", inner: counter}).Add(ctx, 1, a)
			return counter.attrs
		},
		"gauge": func(a slog.Attr) []slog.Attr {
			(&_backendGauge{name: "g", inner: other}).Set(ctx, 1, a)
			return other.attrs
		},
		"histogram": func(a slog.Attr) []slog.Attr {
			(&_backendHistogram{name: "h", inner: other}).Record(ctx, 1, a)
			return other.attrs
		},
		"observable": func(a slog.Attr) []slog.Attr {
			return _gatedCallback("o", func(context.Context) []Observation {
				return []Observation{{Value: 1, Attrs: []slog.Attr{a}}}
			})(ctx)[0].Attrs
		},
	}
	for name, measure := range instruments {
		t.Run(name, func(t *testing.T) {
			_limitTenant(t)
			var got []string
			for _, v := range []string{"a", "b", "c"} {
				got = append(got, measure(slog.String("tenant", v))[0].Value.String())
			}
			if !reflect.DeepEqual(got, []string{"a", "b", "__overflow__"}) {
				t.Errorf("reported %v", got)
			}
		})
	}
}
