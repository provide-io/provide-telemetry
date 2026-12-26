// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"log/slog"
	"maps"
	"reflect"
	"slices"
	"testing"
)

type _groupBackend struct {
	_stubBackend
	accept      bool
	specs       []ObservableSpec
	callback    ObservableGroupCallback
	unregisters int
}

func (b *_groupBackend) NewObservableGroup(specs []ObservableSpec, cb ObservableGroupCallback) (func(), bool) {
	b.specs, b.callback = specs, cb
	return func() { b.unregisters++ }, b.accept
}

func _withGroupBackend(t *testing.T, backend Backend) *_contextHandler {
	t.Helper()
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	RegisterBackend("test-group", backend)
	t.Cleanup(func() { UnregisterBackend("test-group") })
	records := &_contextHandler{}
	_activeLogger.Store(slog.New(records))
	return records
}

func TestObservableGroup_RegistersOnceAndUnregistersOnce(t *testing.T) {
	backend := &_groupBackend{accept: true}
	_withGroupBackend(t, backend)
	specs := []ObservableSpec{{Name: "a", Kind: ObservableKindGauge, Description: "d", Unit: "s"}, {Name: "b"}}
	group := NewObservableGroup(specs, func(context.Context) map[string][]Observation {
		return map[string][]Observation{"a": {{Value: 1}}, "b": {{Value: 2}, {Value: 3}}}
	})
	if !reflect.DeepEqual(backend.specs, specs) {
		t.Errorf("the backend got %+v", backend.specs)
	}
	before := GetHealthSnapshot().MetricsEmitted
	got := backend.callback(context.Background())
	if len(got["a"]) != 1 || len(got["b"]) != 2 || got["b"][1].Value != 3 {
		t.Errorf("observations = %+v", got)
	}
	if n := GetHealthSnapshot().MetricsEmitted - before; n != 3 {
		t.Errorf("counted %d observations, want 3", n)
	}
	group.Unregister()
	group.Unregister()
	if backend.unregisters != 1 {
		t.Errorf("unregistered %d times", backend.unregisters)
	}
}

func TestObservableGroup_IsInertWithoutAProvider(t *testing.T) {
	refusing := &_groupBackend{}
	for name, backend := range map[string]Backend{"no group support": &_stubBackend{}, "refused": refusing} {
		t.Run(name, func(t *testing.T) {
			_withGroupBackend(t, backend)
			NewObservableGroup(nil, func(context.Context) map[string][]Observation { return nil }).Unregister()
		})
	}
	if refusing.unregisters != 0 {
		t.Error("a refused group has nothing to unregister")
	}
	accepting := &_groupBackend{accept: true}
	_withGroupBackend(t, accepting)
	NewObservableGroup(nil, nil).Unregister()
	if accepting.callback != nil {
		t.Error("a nil callback must not reach the backend")
	}
}

func TestObservableGroup_WarnsOnceAboutAnUndeclaredName(t *testing.T) {
	backend := &_groupBackend{accept: true}
	records := _withGroupBackend(t, backend)
	NewObservableGroup([]ObservableSpec{{Name: "a"}, {Name: "b"}}, func(context.Context) map[string][]Observation {
		return map[string][]Observation{"a": {{Value: 1}}, "typo": {{Value: 2}}}
	})
	for range 2 {
		got := slices.Collect(maps.Keys(backend.callback(context.Background())))
		if !slices.Equal(got, []string{"a"}) {
			t.Fatalf("reported %v, want only a", got)
		}
	}
	if len(records.records) != 1 {
		t.Fatalf("%d warnings, want 1", len(records.records))
	}
	fields := _attrsToMap(records.records[0])
	if records.records[0].Message != "metrics.observable_group.unknown_instrument" ||
		fields["instrument"] != "typo" || fields["group"] != "a,b" {
		t.Errorf("warned %q %v", records.records[0].Message, fields)
	}
}

func TestObservableGroup_ObeysTheGatesAndSurvivesAPanic(t *testing.T) {
	backend := &_groupBackend{accept: true}
	records := _withGroupBackend(t, backend)
	explode := false
	calls := 0
	NewObservableGroup([]ObservableSpec{{Name: "a"}}, func(context.Context) map[string][]Observation {
		calls++
		if explode {
			panic("boom")
		}
		return map[string][]Observation{"a": {{Value: 1}}}
	})
	t.Cleanup(ResetConsentForTests)
	SetConsentLevel(ConsentNone)
	if got := backend.callback(context.Background()); len(got) != 0 || calls != 0 {
		t.Errorf("consent denied, yet %v after %d calls", got, calls)
	}
	SetConsentLevel(ConsentFull)
	explode = true
	for range 2 {
		if got := backend.callback(context.Background()); len(got) != 0 {
			t.Errorf("a panic still reported %v", got)
		}
	}
	if len(records.records) != 1 || _attrsToMap(records.records[0])["panic"] != "boom" {
		t.Errorf("want one warning naming the panic, got %v", records.records)
	}
}

func TestObservableGroup_WithoutALoggerDoesNotFail(t *testing.T) {
	backend := &_groupBackend{accept: true}
	_withGroupBackend(t, backend)
	_activeLogger.Store(nil)
	NewObservableGroup(nil, func(context.Context) map[string][]Observation { return map[string][]Observation{"x": nil} })
	if got := backend.callback(context.Background()); len(got) != 0 {
		t.Errorf("got %v", got)
	}
}
