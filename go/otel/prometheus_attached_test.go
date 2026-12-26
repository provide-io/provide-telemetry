// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package otel

import (
	"context"
	"errors"
	"log/slog"
	"maps"
	"net/http"
	"regexp"
	"slices"
	"strings"
	"testing"

	"github.com/prometheus/client_golang/prometheus"
	dto "github.com/prometheus/client_model/go"
	telemetry "github.com/provide-io/provide-telemetry/go"
	"go.opentelemetry.io/otel/metric/noop"
	sdkmetric "go.opentelemetry.io/otel/sdk/metric"
	"go.opentelemetry.io/otel/sdk/metric/metricdata"
)

func _hostRegistry(value float64, names ...string) *prometheus.Registry {
	registry := prometheus.NewRegistry()
	for _, name := range names {
		g := prometheus.NewGauge(prometheus.GaugeOpts{Name: name, Help: "host"})
		g.Set(value)
		registry.MustRegister(g)
	}
	return registry
}

func _families(body string) []string {
	var names []string
	for _, m := range regexp.MustCompile(`(?m)^# TYPE (\S+)`).FindAllStringSubmatch(body, -1) {
		names = append(names, m[1])
	}
	return names
}

func TestAttachedRegistry_IsServedAfterTheSDKsOwnSeries(t *testing.T) {
	_promReset(t)
	t.Setenv("OTEL_METRICS_EXPORTER", "prometheus")
	_promSetup(t)
	telemetry.NewGauge("app.level").Set(context.Background(), 1)
	first, second := _hostRegistry(2, "host_first"), _hostRegistry(3, "a_second")
	AttachPrometheusRegistry(first)
	AttachPrometheusRegistry(second)
	AttachPrometheusRegistry(first) // no-op

	body := _scrape(http.MethodGet).Body.String()
	names := _families(body)
	if !slices.Equal(names[len(names)-2:], []string{"host_first", "a_second"}) || !slices.Contains(names, "app_level") {
		t.Fatalf("families %v", names)
	}
	if !strings.Contains(body, "host_first 2\n") {
		t.Error("the host's value is missing")
	}
	for range 2 { // detaching again is a no-op
		DetachPrometheusRegistry(first)
		names = _families(_scrape(http.MethodGet).Body.String())
		if slices.Contains(names, "host_first") || !slices.Contains(names, "a_second") {
			t.Errorf("after detaching the first: %v", names)
		}
	}
}

func TestAttachedRegistry_IsServedWhenTheSDKHasNothing(t *testing.T) {
	_promReset(t)
	host := _hostRegistry(1, "host_up")
	AttachPrometheusRegistry(host)
	rec := _scrape(http.MethodGet)
	if rec.Code != http.StatusOK || !slices.Equal(_families(rec.Body.String()), []string{"host_up"}) {
		t.Fatalf("before setup: %d %q", rec.Code, rec.Body.String())
	}
	if body, _, err := RenderPrometheus(); err != nil || !strings.Contains(string(body), "host_up 1") {
		t.Errorf("RenderPrometheus: %q, %v", body, err)
	}
	DetachPrometheusRegistry(host)
	_want503(t, "not set up")
}

func _captureLogs(t *testing.T) *strings.Builder {
	t.Helper()
	var out strings.Builder
	_promSetup(t, telemetry.WithLogOutput(&out))
	return &out
}

func TestAttachedRegistry_ADuplicateFamilyIsLeftOutWithOneWarning(t *testing.T) {
	_promReset(t)
	t.Setenv("OTEL_METRICS_EXPORTER", "prometheus")
	logs := _captureLogs(t)
	telemetry.NewGauge("app.level").Set(context.Background(), 1)
	AttachPrometheusRegistry(_hostRegistry(9, "app_level", "host_a"))
	AttachPrometheusRegistry(_hostRegistry(8, "host_a", "host_b"))
	for range 2 {
		body := _scrape(http.MethodGet).Body.String()
		names := _families(body)
		if !slices.Equal(names[len(names)-2:], []string{"host_a", "host_b"}) || strings.Contains(body, "app_level 9") {
			t.Fatalf("scrape:\n%s", body)
		}
		if !strings.Contains(body, "host_a 9\n") {
			t.Error("the registry attached first must win")
		}
	}
	for _, name := range []string{"name=app_level", "name=host_a"} {
		if n := strings.Count(logs.String(), name); n != 1 {
			t.Errorf("%d warnings with %s, want 1:\n%s", n, name, logs)
		}
	}
}

type _brokenRegistry struct {
	prometheus.Gatherer
	err error
}

func (f *_brokenRegistry) Gather() ([]*dto.MetricFamily, error) {
	families, _ := f.Gatherer.Gather()
	return families, f.err
}

func TestAttachedRegistry_AGatherErrorIsLoggedOncePerRegistry(t *testing.T) {
	_promReset(t)
	logs := _captureLogs(t)
	AttachPrometheusRegistry(&_brokenRegistry{_hostRegistry(1, "host_one"), errors.New("first broke")})
	AttachPrometheusRegistry(&_brokenRegistry{_hostRegistry(1, "host_two"), errors.New("second broke")})
	for range 2 {
		rec := _scrape(http.MethodGet)
		if got := _families(rec.Body.String()); rec.Code != http.StatusOK || !slices.Equal(got, []string{"host_one", "host_two"}) {
			t.Fatalf("%d %v", rec.Code, got)
		}
	}
	for _, text := range []string{"first broke", "second broke"} {
		if n := strings.Count(logs.String(), text); n != 1 {
			t.Errorf("%d warnings with %q, want 1", n, text)
		}
	}
}

// prometheus.Gatherers is a slice, and comparing two interfaces that hold one panics.
func TestAttachedRegistry_AnIncomparableGathererIsServedButNotRecognised(t *testing.T) {
	_promReset(t)
	host := prometheus.Gatherers{_hostRegistry(1, "host_up")}
	AttachPrometheusRegistry(host)
	DetachPrometheusRegistry(host)
	AttachPrometheusRegistry(_hostRegistry(1, "host_other"))
	if got := _families(_scrape(http.MethodGet).Body.String()); !slices.Equal(got, []string{"host_up", "host_other"}) {
		t.Errorf("families %v", got)
	}
}

func TestMergedGatherer_ReportsTheSDKsOwnGatherErrors(t *testing.T) {
	broken := errors.New("reader broke")
	families, err := _mergedGatherer{&_brokenRegistry{_hostRegistry(1, "kept"), broken}, _hostRegistry(1, "also")}.Gather()
	if !errors.Is(err, broken) || len(families) != 2 {
		t.Errorf("%d families, %v", len(families), err)
	}
}

func TestRuntimeSeries_AreServedOnlyWhenAskedFor(t *testing.T) {
	for _, on := range []string{"", "true"} {
		_promReset(t)
		t.Setenv("OTEL_METRICS_EXPORTER", "prometheus")
		t.Setenv("PROVIDE_METRICS_PROMETHEUS_RUNTIME", on)
		_promSetup(t)
		names := _families(_scrape(http.MethodGet).Body.String())
		for _, want := range []string{"go_goroutines", "process_cpu_seconds_total"} {
			if slices.Contains(names, want) != (on == "true") {
				t.Errorf("RUNTIME=%q: %s served = %v", on, want, on != "true")
			}
		}
	}
}

// exact_names: with NoTranslation a name moved over from client_golang keeps its series.
func TestExactNames_AreServedAsWritten(t *testing.T) {
	_promReset(t)
	t.Setenv("OTEL_METRICS_EXPORTER", "prometheus")
	t.Setenv("PROVIDE_METRICS_PROMETHEUS_TRANSLATION", "NoTranslation")
	_promSetup(t)
	ctx := context.Background()
	telemetry.NewCounter("jobs_done", telemetry.WithUnit("1")).Add(ctx, 1)
	telemetry.NewGauge("disk__free", telemetry.WithUnit("By")).Set(ctx, 1)
	telemetry.NewGauge("load_share", telemetry.WithUnit("1")).Set(ctx, 1)
	telemetry.NewHistogram("wait_time", telemetry.WithUnit("s")).Record(ctx, 1)
	body := _scrape(http.MethodGet).Body.String()
	for _, want := range []string{
		"# TYPE jobs_done counter", "\njobs_done 1", "# TYPE disk__free gauge", "# TYPE load_share gauge",
		"# TYPE wait_time histogram", "\nwait_time_count 1",
	} {
		if !strings.Contains(body, want) {
			t.Errorf("missing %q in\n%s", want, body)
		}
	}
}

func TestObservableGroup_OneCallPerCollectionReportsEveryInstrument(t *testing.T) {
	reader := _manualProvider(t)
	calls := 0
	group := telemetry.NewObservableGroup([]telemetry.ObservableSpec{
		{Name: "vm.count", Kind: telemetry.ObservableKindGauge, Description: "VMs", Unit: "{vm}"},
		{Name: "vm.starts", Kind: telemetry.ObservableKindCounter},
		{Name: "vm.delta", Kind: telemetry.ObservableKindUpDownCounter},
	}, func(context.Context) map[string][]telemetry.Observation {
		calls++
		n := float64(calls)
		report := map[string][]telemetry.Observation{"vm.count": {{Value: n, Attrs: []slog.Attr{slog.String("host", "h")}}}}
		if calls == 1 {
			report["vm.starts"] = []telemetry.Observation{{Value: n}}
			report["vm.delta"] = []telemetry.Observation{{Value: -n}}
		}
		return report
	})
	got := _collect(t, reader)
	if calls != 1 || len(got) != 3 {
		t.Fatalf("%d calls for %v", calls, slices.Collect(maps.Keys(got)))
	}
	count := got["vm.count"]
	point := count.Data.(metricdata.Gauge[float64]).DataPoints[0]
	host, _ := point.Attributes.Value("host")
	if count.Description != "VMs" || count.Unit != "{vm}" || point.Value != 1 || host.AsString() != "h" {
		t.Errorf("vm.count = %+v", count)
	}
	if !got["vm.starts"].Data.(metricdata.Sum[float64]).IsMonotonic || got["vm.delta"].Data.(metricdata.Sum[float64]).IsMonotonic {
		t.Error("kinds were mixed up")
	}
	if got = _collect(t, reader); calls != 2 || len(got["vm.count"].Data.(metricdata.Gauge[float64]).DataPoints) != 1 {
		t.Fatalf("second collection: %d calls, %v", calls, got)
	}
	if starts, ok := got["vm.starts"].Data.(metricdata.Sum[float64]); ok && len(starts.DataPoints) != 0 {
		t.Error("a series no longer reported must disappear")
	}
	group.Unregister()
	_collect(t, reader)
	if calls != 2 {
		t.Error("the callback ran after Unregister")
	}
}

func TestObservableGroup_Refusals(t *testing.T) {
	specs := []telemetry.ObservableSpec{{Name: "g", Kind: telemetry.ObservableKindGauge}}
	if _, ok := _registerObservableGroup(_refusingMeter{}, specs, nil); ok {
		t.Error("a RegisterCallback failure must refuse")
	}
	_promReset(t)
	if _, ok := (&_backend{}).NewObservableGroup(specs, nil); ok {
		t.Error("without a provider a group must refuse")
	}
	mp := sdkmetric.NewMeterProvider()
	if _, ok := _registerObservableGroup(mp.Meter("m"), []telemetry.ObservableSpec{{Name: "not valid"}}, nil); ok {
		t.Error("an invalid instrument name must refuse the group")
	}
	if _, ok := _registerObservableGroup(noop.Meter{}, specs, nil); !ok {
		t.Error("a valid group must register")
	}
}

func TestFloatCounter_RecordsFractions(t *testing.T) {
	reader := _manualProvider(t)
	counter := telemetry.NewFloatCounter("cpu.time", telemetry.WithUnit("s"), telemetry.WithDescription("busy"))
	counter.Add(context.Background(), 0.25, slog.String("core", "0"))
	counter.Add(context.Background(), 0.5, slog.String("core", "0"))
	got := _collect(t, reader)["cpu.time"]
	sum := got.Data.(metricdata.Sum[float64])
	core, _ := sum.DataPoints[0].Attributes.Value("core")
	if sum.DataPoints[0].Value != 0.75 || !sum.IsMonotonic || core.AsString() != "0" || got.Unit != "s" || got.Description != "busy" {
		t.Errorf("cpu.time = %+v", got)
	}
	if _, ok := (&_backend{}).NewFloatCounter("not valid", telemetry.InstrumentOptions{}); ok {
		t.Error("an invalid name must refuse")
	}
	_promReset(t)
	if _, ok := (&_backend{}).NewFloatCounter("ok", telemetry.InstrumentOptions{}); ok {
		t.Error("without a provider a float counter must refuse")
	}
}

func TestWarnDuplicate_WithoutALoggerStaysQuiet(t *testing.T) {
	_promReset(t)
	_warnDuplicate("early")
	if _, warned := _duplicateWarned.Load("early"); warned {
		t.Error("an unlogged warning must not count as given")
	}
}

// attribute_limits: values the limits turn into one series add up, except a gauge's.
func TestObservables_OverflowedCountsAddUp(t *testing.T) {
	reader := _manualProvider(t)
	const key = "limited_vm" // a limit outlives the test, so no other test uses this key
	telemetry.SetCardinalityLimit(key, telemetry.CardinalityLimit{MaxValues: 1, TTLSeconds: 60})
	report := func(context.Context) []telemetry.Observation {
		return []telemetry.Observation{
			{Value: 1, Attrs: []slog.Attr{slog.String(key, "a")}},
			{Value: 2, Attrs: []slog.Attr{slog.String(key, "b")}},
			{Value: 5, Attrs: []slog.Attr{slog.String(key, "c")}},
		}
	}
	telemetry.NewObservableCounter("counter", report)
	telemetry.NewObservableUpDownCounter("updown", report)
	telemetry.NewObservableGauge("gauge", report)
	telemetry.NewObservableGroup([]telemetry.ObservableSpec{{Name: "grouped", Kind: telemetry.ObservableKindCounter}},
		func(ctx context.Context) map[string][]telemetry.Observation {
			return map[string][]telemetry.Observation{"grouped": report(ctx)}
		})
	for range 2 {
		got := _collect(t, reader)
		for name, want := range map[string]float64{"counter": 7, "updown": 7, "grouped": 7, "gauge": 5} {
			var points []metricdata.DataPoint[float64]
			switch data := got[name].Data.(type) {
			case metricdata.Sum[float64]:
				points = data.DataPoints
			case metricdata.Gauge[float64]:
				points = data.DataPoints
			}
			overflow := -1.0
			for _, p := range points {
				if vm, _ := p.Attributes.Value(key); vm.AsString() == "__overflow__" {
					overflow = p.Value
				}
			}
			if len(points) != 2 || overflow != want {
				t.Errorf("%s: %d series, overflow %v, want 2 and %v", name, len(points), overflow, want)
			}
		}
	}
}
