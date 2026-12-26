// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"log/slog"
	"strings"
	"sync/atomic"
)

// ObservableSpec declares one instrument of an ObservableGroup.
type ObservableSpec struct {
	Name        string
	Kind        ObservableKind
	Description string
	Unit        string
}

// ObservableGroupCallback reports the current observations of every instrument
// in a group, keyed by instrument name. It runs once per collection. A panic is
// recovered and that collection gets no observations from it.
type ObservableGroupCallback func(ctx context.Context) map[string][]Observation

// ObservableGroup is a registered group of observable instruments.
type ObservableGroup interface {
	// Unregister stops the callback for the whole group. Calling it again is a no-op.
	Unregister()
}

// ObservableGroupBackend is the optional half of Backend that supports groups.
// It is separate from Backend so adding it does not break third-party Backend
// implementations; without it, a group's callback never runs.
type ObservableGroupBackend interface {
	NewObservableGroup(specs []ObservableSpec, callback ObservableGroupCallback) (unregister func(), ok bool)
}

// NewObservableGroup registers one callback that reports several observable
// instruments from one snapshot, so a host whose metrics all come from one lock
// or query takes it once per collection. It replaces a client_golang Collector
// that describes many metrics.
//
// An instrument the callback leaves out reports nothing in that collection, and
// a series it stops reporting disappears. Like the other instruments, a group
// binds to the provider live now, so call this after SetupTelemetry.
func NewObservableGroup(specs []ObservableSpec, callback ObservableGroupCallback) ObservableGroup {
	if backend, ok := _activeBackend().(ObservableGroupBackend); ok && callback != nil {
		if unregister, ok := backend.NewObservableGroup(specs, _gatedGroupCallback(specs, callback)); ok {
			return &_observableRegistration{unregister: unregister}
		}
	}
	return &_observableRegistration{unregister: func() {}}
}

// _gatedGroupCallback applies the collection-time gates to callback and prepares
// what it reports.
func _gatedGroupCallback(specs []ObservableSpec, callback ObservableGroupCallback) ObservableGroupCallback {
	names := make([]string, 0, len(specs))
	declared := map[string]bool{}
	for _, spec := range specs {
		names = append(names, spec.Name)
		declared[spec.Name] = true
	}
	group := strings.Join(names, ",")
	collect := _collectionGate(group)
	var warned atomic.Bool
	return func(ctx context.Context) map[string][]Observation {
		admitted := map[string][]Observation{}
		collect(func() {
			for name, observations := range callback(ctx) {
				if declared[name] {
					admitted[name] = _admitObservations(observations)
				} else if logger := Logger(); logger != nil && warned.CompareAndSwap(false, true) {
					logger.Warn("metrics.observable_group.unknown_instrument",
						slog.String("instrument", name), slog.String("group", group))
				}
			}
		})
		return admitted
	}
}
