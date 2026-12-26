// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package otel

import (
	"context"
	"fmt"
	"os"
	"reflect"
	"strings"
	"testing"

	"github.com/prometheus/client_golang/prometheus"
	"gopkg.in/yaml.v3"

	telemetry "github.com/provide-io/provide-telemetry/go"
)

type _boundariesCase struct {
	ID         string    `yaml:"id"`
	Boundaries []float64 `yaml:"boundaries"`
	Records    []float64 `yaml:"records"`
	Expected   [][]any   `yaml:"expected_buckets"`
}

// TestHistogramBoundaries_FixtureCases serves every histogram_boundaries case.
func TestHistogramBoundaries_FixtureCases(t *testing.T) {
	raw, err := os.ReadFile("../../spec/prometheus_fixtures.yaml")
	if err != nil {
		t.Fatal(err)
	}
	var fixtures struct {
		Cases []_boundariesCase `yaml:"histogram_boundaries"`
	}
	if err := yaml.Unmarshal(raw, &fixtures); err != nil {
		t.Fatal(err)
	}
	if len(fixtures.Cases) != 5 {
		t.Fatalf("%d cases, want 5", len(fixtures.Cases))
	}
	for _, c := range fixtures.Cases {
		t.Run(c.ID, func(t *testing.T) {
			_promReset(t)
			t.Setenv("OTEL_METRICS_EXPORTER", "prometheus")
			_promSetup(t)
			h := telemetry.NewHistogram("app.sizes", telemetry.WithBoundaries(c.Boundaries...))
			for _, v := range c.Records {
				h.Record(context.Background(), v)
			}
			var got []string
			for _, line := range strings.Split(_scrape("GET").Body.String(), "\n") {
				if strings.HasPrefix(line, "app_sizes_bucket") {
					_, rest, _ := strings.Cut(line, `le="`)
					le, count, _ := strings.Cut(rest, `"} `)
					got = append(got, le+" "+count)
				}
			}
			var want []string
			for _, pair := range c.Expected {
				want = append(want, fmt.Sprintf("%v %v", pair...))
			}
			if want == nil { // the default buckets
				got, want = got[:2], []string{"0 0", "5 1"}
			}
			if !reflect.DeepEqual(got, want) {
				t.Errorf("buckets = %q, want %q", got, want)
			}
		})
	}
}

// TestRegisterHealthMetrics_HostRegistry checks that a host's registry gathers
// the health collector's series under its prefix, read afresh each time.
func TestRegisterHealthMetrics_HostRegistry(t *testing.T) {
	_promReset(t)
	host := prometheus.NewRegistry()
	if err := RegisterHealthMetrics(host, "myapp_"); err != nil {
		t.Fatal(err)
	}
	if err := RegisterHealthMetrics(host, ""); err != nil {
		t.Fatalf("another prefix: %v", err)
	}
	if err := RegisterHealthMetrics(host, "myapp_"); err == nil {
		t.Fatal("a duplicate registration succeeded")
	}
	telemetry.NewCounter("c").Add(context.Background(), 1)

	own := prometheus.NewRegistry()
	own.MustRegister(_newHealthCollector(telemetry.GetHealthSnapshot))
	want := map[string]float64{}
	for key, value := range _samplesFrom(t, own) {
		want[key], want["myapp_"+key] = value, value
	}
	got := _samplesFrom(t, host)
	if !reflect.DeepEqual(got, want) {
		t.Errorf("host registry = %v\nwant %v", got, want)
	}
	if v := got["myapp_provide_telemetry_emitted_total{signal=metrics}"]; v != 1 {
		t.Errorf("emitted = %v, want the count after registration", v)
	}
}
