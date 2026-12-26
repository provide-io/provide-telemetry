// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package otel

import (
	"log/slog"
	"reflect"
	"slices"
	"sync"
	"sync/atomic"

	"github.com/prometheus/client_golang/prometheus"
	"github.com/prometheus/client_golang/prometheus/collectors"
	dto "github.com/prometheus/client_model/go"
	telemetry "github.com/provide-io/provide-telemetry/go"
)

var (
	_attachedMu sync.Mutex           //nolint:gochecknoglobals
	_attached   []*_attachedRegistry //nolint:gochecknoglobals

	// _duplicateWarned holds the family names already warned about.
	_duplicateWarned sync.Map //nolint:gochecknoglobals
)

// AttachPrometheusRegistry makes MetricsHandler, RenderPrometheus and the
// listener serve what registry gathers as well, after the SDK's own series. A
// host can then scrape one endpoint while it moves its metrics over one at a
// time. For the default client_golang registry pass prometheus.DefaultGatherer.
//
// The registry's series are served whether or not SetupTelemetry has run. A
// family whose name is already served is left out, with one warning. Attaching
// a registry again is a no-op.
func AttachPrometheusRegistry(registry prometheus.Gatherer) {
	_attachedMu.Lock()
	defer _attachedMu.Unlock()
	if _attachedIndex(registry) < 0 {
		_attached = append(slices.Clone(_attached), &_attachedRegistry{Gatherer: registry})
	}
}

// DetachPrometheusRegistry undoes AttachPrometheusRegistry. It is a no-op for a
// registry that is not attached. A Gatherer of a type Go cannot compare, such as
// prometheus.Gatherers, is never recognised; attach a pointer to it instead.
func DetachPrometheusRegistry(registry prometheus.Gatherer) {
	_attachedMu.Lock()
	defer _attachedMu.Unlock()
	if i := _attachedIndex(registry); i >= 0 {
		_attached = slices.Delete(slices.Clone(_attached), i, i+1)
	}
}

// _attachedIndex finds registry among those attached, or -1. The caller holds _attachedMu.
func _attachedIndex(registry prometheus.Gatherer) int {
	if !reflect.ValueOf(registry).Comparable() {
		return -1 // == would panic
	}
	return slices.IndexFunc(_attached, func(a *_attachedRegistry) bool { return a.Gatherer == registry })
}

func _attachedRegistries() []*_attachedRegistry {
	_attachedMu.Lock()
	defer _attachedMu.Unlock()
	return _attached
}

func _resetAttached() {
	_attachedMu.Lock()
	defer _attachedMu.Unlock()
	_attached = nil
	_duplicateWarned.Clear()
}

// _currentGatherer returns everything a scrape serves, or nil and the reason
// there is nothing.
func _currentGatherer() (prometheus.Gatherer, string) {
	registry, reason := _currentProm()
	attached := _attachedRegistries()
	if registry == nil && len(attached) == 0 {
		return nil, reason
	}
	served := make(_mergedGatherer, 0, len(attached)+1)
	if registry != nil {
		served = append(served, registry)
	}
	for _, r := range attached {
		served = append(served, r)
	}
	return served, ""
}

// _runtimeRegistry holds the Go runtime and process collectors
// (PROVIDE_METRICS_PROMETHEUS_RUNTIME).
func _runtimeRegistry() prometheus.Gatherer {
	registry := prometheus.NewRegistry()
	registry.MustRegister(
		collectors.NewGoCollector(), collectors.NewProcessCollector(collectors.ProcessCollectorOpts{}))
	return registry
}

// _attachedRegistry keeps a host registry's error out of the scrape: what it did
// gather is served, and its first error is logged.
type _attachedRegistry struct {
	prometheus.Gatherer
	warned atomic.Bool
}

func (a *_attachedRegistry) Gather() ([]*dto.MetricFamily, error) {
	families, err := a.Gatherer.Gather()
	if err != nil {
		if logger := telemetry.Logger(); logger != nil && a.warned.CompareAndSwap(false, true) {
			logger.Warn("metrics.prometheus.registry_failed", slog.String("error", err.Error()))
		}
	}
	return families, nil
}

// _mergedGatherer gathers in order. A family whose name an earlier gatherer
// already reported is left out: two of one name make a scrape invalid.
type _mergedGatherer []prometheus.Gatherer

func (m _mergedGatherer) Gather() ([]*dto.MetricFamily, error) {
	var merged []*dto.MetricFamily
	var errs prometheus.MultiError
	seen := map[string]bool{}
	for _, g := range m {
		families, err := g.Gather()
		errs.Append(err)
		for _, f := range families {
			if seen[f.GetName()] {
				_warnDuplicate(f.GetName())
				continue
			}
			seen[f.GetName()] = true
			merged = append(merged, f)
		}
	}
	return merged, errs.MaybeUnwrap()
}

func _warnDuplicate(name string) {
	logger := telemetry.Logger()
	if logger == nil {
		return
	}
	if _, warned := _duplicateWarned.LoadOrStore(name, true); !warned {
		logger.Warn("metrics.prometheus.duplicate_family", slog.String("name", name))
	}
}
