// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"errors"
	"log/slog"
	"testing"
	"time"
)

// _stubBackend satisfies Backend and nothing more — it deliberately has no
// ForceFlush, standing in for a third-party backend written before
// FlushableBackend existed.
type _stubBackend struct{}

func (b *_stubBackend) Setup(*TelemetryConfig, BackendSetupState) error { return nil }
func (b *_stubBackend) Shutdown(context.Context) error                  { return nil }
func (b *_stubBackend) ResetForTests()                                  {}
func (b *_stubBackend) Providers() SignalStatus                         { return SignalStatus{} }
func (b *_stubBackend) Tracer(string) Tracer                            { return nil }
func (b *_stubBackend) TraceContext(context.Context) (string, string, bool) {
	return "", "", false
}
func (b *_stubBackend) LoggerHandler(string) slog.Handler { return nil }
func (b *_stubBackend) Meter(string) any                  { return nil }
func (b *_stubBackend) NewCounter(string, InstrumentOptions) (Counter, bool) {
	return nil, false
}
func (b *_stubBackend) NewGauge(string, InstrumentOptions) (Gauge, bool) { return nil, false }
func (b *_stubBackend) NewHistogram(string, InstrumentOptions) (Histogram, bool) {
	return nil, false
}

// _flushRecordingBackend records ForceFlush calls and can fail on demand.
type _flushRecordingBackend struct {
	_stubBackend
	flushes int
	err     error
}

func (b *_flushRecordingBackend) ForceFlush(context.Context) error {
	b.flushes++
	return b.err
}

func registerFlushBackend(t *testing.T, b Backend) {
	t.Helper()
	RegisterBackend("test-flush", b)
	t.Cleanup(func() { UnregisterBackend("test-flush") })
}

func setupDone() bool {
	_setupMu.Lock()
	defer _setupMu.Unlock()
	return _setupDone
}

func TestFlushTelemetry_IsANoopBeforeSetup(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	backend := &_flushRecordingBackend{}
	registerFlushBackend(t, backend)

	if err := FlushTelemetry(context.Background()); err != nil {
		t.Fatalf("flush before setup returned %v, want nil", err)
	}
	if backend.flushes != 0 {
		t.Errorf("flushed %d times before setup, want 0", backend.flushes)
	}
}

func TestFlushTelemetry_DrainsTheBackendAndLeavesItInstalled(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	backend := &_flushRecordingBackend{}
	registerFlushBackend(t, backend)
	if _, err := SetupTelemetry(); err != nil {
		t.Fatalf("setup failed: %v", err)
	}

	if err := FlushTelemetry(context.Background()); err != nil {
		t.Fatalf("flush returned %v, want nil", err)
	}
	// Still installed: a second flush must reach the same backend.
	if err := FlushTelemetry(context.Background()); err != nil {
		t.Fatalf("second flush returned %v, want nil", err)
	}
	if backend.flushes != 2 {
		t.Errorf("flushed %d times, want 2", backend.flushes)
	}
	if !setupDone() {
		t.Error("flush tore telemetry down; it must leave it usable")
	}
}

func TestFlushTelemetry_SurfacesBackendError(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	want := errors.New("exporter down")
	registerFlushBackend(t, &_flushRecordingBackend{err: want})
	if _, err := SetupTelemetry(); err != nil {
		t.Fatalf("setup failed: %v", err)
	}

	if err := FlushTelemetry(context.Background()); !errors.Is(err, want) {
		t.Fatalf("flush returned %v, want %v", err, want)
	}
}

// Unlike ShutdownTelemetry, a caller flushing to be sure its records are out
// must learn when they are not — and the godoc promises the expired deadline
// arrives as context.DeadlineExceeded itself, which invites
// `err == context.DeadlineExceeded`. Asserted by identity rather than
// errors.Is, since identity is the stronger claim and the one documented.
//
// Scope: this covers the facade layers only — _flushBackend and FlushTelemetry
// — because the stub backend is registered directly on the facade and go/otel
// is never in the path. go/otel's own join is covered by
// TestJoinFlushErrors_ReturnsALoneErrorUnwrapped.
func TestFlushTelemetry_ReturnsAnExpiredDeadlineByIdentity(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	registerFlushBackend(t, &_flushRecordingBackend{err: context.DeadlineExceeded})
	if _, err := SetupTelemetry(); err != nil {
		t.Fatalf("setup failed: %v", err)
	}

	if err := FlushTelemetry(context.Background()); err != context.DeadlineExceeded { //nolint:errorlint // identity is the contract under test
		t.Fatalf("flush returned %#v, want the context.DeadlineExceeded value itself", err)
	}
}

func TestFlushTelemetry_AppliesBoundedDeadlineWhenCtxHasNone(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	t.Setenv("PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS", "0.05")
	seen := make(chan bool, 1)
	registerFlushBackend(t, &_deadlineProbeBackend{seen: seen})
	if _, err := SetupTelemetry(); err != nil {
		t.Fatalf("setup failed: %v", err)
	}

	if err := FlushTelemetry(context.Background()); err != nil {
		t.Fatalf("flush returned %v, want nil", err)
	}
	if hadDeadline := <-seen; !hadDeadline {
		t.Error("flush passed a context with no deadline; the library bound must be applied")
	}
}

func TestFlushTelemetry_HonoursCallerDeadline(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	t.Setenv("PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS", "30")
	seen := make(chan time.Duration, 1)
	registerFlushBackend(t, &_deadlineDurationBackend{seen: seen})
	if _, err := SetupTelemetry(); err != nil {
		t.Fatalf("setup failed: %v", err)
	}

	ctx, cancel := context.WithTimeout(context.Background(), 40*time.Millisecond)
	defer cancel()
	if err := FlushTelemetry(ctx); err != nil {
		t.Fatalf("flush returned %v, want nil", err)
	}
	if remaining := <-seen; remaining > time.Second {
		t.Errorf("caller deadline was overwritten: %v remaining, want the caller's ~40ms", remaining)
	}
}

func TestFlushTelemetry_IsANoopForABackendThatCannotFlush(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	registerFlushBackend(t, &_stubBackend{})
	if _, err := SetupTelemetry(); err != nil {
		t.Fatalf("setup failed: %v", err)
	}

	if err := FlushTelemetry(context.Background()); err != nil {
		t.Fatalf("flush returned %v, want nil for a backend without ForceFlush", err)
	}
}

func TestFlushTelemetry_IsANoopWithNoBackendRegistered(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	if _, err := SetupTelemetry(); err != nil {
		t.Fatalf("setup failed: %v", err)
	}
	if err := FlushTelemetry(context.Background()); err != nil {
		t.Fatalf("flush returned %v, want nil with no backend", err)
	}
}

// ── deadline probes ───────────────────────────────────────────────────

type _deadlineProbeBackend struct {
	_stubBackend
	seen chan bool
}

func (b *_deadlineProbeBackend) ForceFlush(ctx context.Context) error {
	_, ok := ctx.Deadline()
	b.seen <- ok
	return nil
}

type _deadlineDurationBackend struct {
	_stubBackend
	seen chan time.Duration
}

func (b *_deadlineDurationBackend) ForceFlush(ctx context.Context) error {
	deadline, ok := ctx.Deadline()
	if !ok {
		b.seen <- time.Hour
		return nil
	}
	b.seen <- time.Until(deadline)
	return nil
}

// _flushContextBackend keeps the context each flush was given.
type _flushContextBackend struct {
	_stubBackend
	contexts []context.Context
	live     []bool
}

func (b *_flushContextBackend) keep(ctx context.Context) {
	b.contexts = append(b.contexts, ctx)
	b.live = append(b.live, ctx.Err() == nil)
}

func (b *_flushContextBackend) ForceFlush(ctx context.Context) error {
	b.keep(ctx)
	return nil
}

func (b *_flushContextBackend) ForceFlushBySignal(ctx context.Context) map[string]error {
	b.keep(ctx)
	return map[string]error{}
}

func TestFlush_DeadlineComesFromTheConfig(t *testing.T) {
	for timeout, bounded := range map[string]bool{"0": false, "30": true} {
		resetSetupState(t)
		t.Cleanup(func() { resetSetupState(t) })
		t.Setenv("PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS", timeout)
		backend := &_flushContextBackend{}
		registerFlushBackend(t, backend)
		if _, err := SetupTelemetry(); err != nil {
			t.Fatal(err)
		}
		if err := FlushTelemetry(context.Background()); err != nil {
			t.Fatal(err)
		}
		if _, ok := FlushTelemetryBySignal(context.Background()); !ok {
			t.Fatal("the backend answers per signal")
		}
		for i, ctx := range backend.contexts {
			deadline, has := ctx.Deadline()
			if has != bounded || !backend.live[i] {
				t.Errorf("timeout %s, flush %d: deadline = %v, live = %v", timeout, i, has, backend.live[i])
			}
			if left := time.Until(deadline); bounded && (left < 20*time.Second || left > 30*time.Second) {
				t.Errorf("timeout %s, flush %d: %v left, want about 30s", timeout, i, left)
			}
		}
		if len(backend.contexts) != 2 {
			t.Errorf("timeout %s: %d flushes, want 2", timeout, len(backend.contexts))
		}
	}
}
