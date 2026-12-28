# Concurrency Model

This document is the cross-language reference for how `provide-telemetry`
keeps state consistent under concurrent access. For the higher-level runtime
architecture, see [`architecture.md`](architecture.md); for the
initialisation sequence, see [`internals.md`](internals.md).

## Shared invariants

The five runtimes (Python, TypeScript, Go, Rust, C#) agree on three invariants:

1. **Context is async-local everywhere; never stored in a process-global
   after setup.** Trace IDs, session IDs, request IDs, baggage, and
   propagation state live in async-local containers (`contextvars`,
   `AsyncLocalStorage`, Go `context.Context` values, Rust guards over
   task-local / thread-local snapshots, .NET `AsyncLocal<T>`).
   Process-global storage is used only for policy (sampling, backpressure,
   consent, cardinality) and setup/lifecycle flags.
2. **Setup is idempotent and serialised.** Each runtime guards its
   `setup_telemetry` / `setupTelemetry` / `SetupTelemetry` coordinator with
   a mutex so concurrent calls collapse to a single installation.
3. **Provider-changing reconfiguration cannot be hot-swapped once the
   upstream OpenTelemetry provider is installed.** All five runtimes
   communicate this by requiring a process restart for provider swaps;
   policy (sampling rate, queue depth, exporter timeouts) is always
   hot-reloadable. Go, Rust, TypeScript, and C# gate the refusal on
   liveness: with no provider actually installed, nothing has baked the
   old value in, so the change is applied rather than rejected.

## Python

### Locks

- `src/provide/telemetry/_lifecycle.py` — the lifecycle coordinator's
  `operations` lock (a `threading.RLock`) guards `setup_telemetry()`,
  `shutdown_telemetry()` and every reconfiguration in `runtime.py`. It
  publishes immutable `LifecycleGeneration`s (active config + `setup_done`),
  so the first `setup_telemetry()` caller performs work and every later
  caller is a no-op until `shutdown_telemetry()` publishes `setup_done=False`.
- `src/provide/telemetry/logger/core.py` — `_lock` + `_configured` sentinel
  serialise logger configuration. `configure_logging(..., force=True)` is
  the only way to re-run the pipeline under the lock.
- `src/provide/telemetry/tracing/provider.py` — `_provider_lock` guards
  provider install and baseline capture. `_setup_generation` is a monotonic
  counter used to detect a race between "build provider outside the lock"
  and "shutdown happened mid-build"; the loser discards its provider.
- `src/provide/telemetry/metrics/provider.py` — mirror of the tracing
  provider lock, using `_meter_lock` and its own `_setup_generation`.
- `src/provide/telemetry/runtime.py` — reconfigure calls hold
  `coordinator.operations`. Readers of the active config take one
  reference to the current published generation rather than reading
  separate globals, which prevents torn reads under free-threaded CPython
  (3.13+ `--disable-gil`).
- `src/provide/telemetry/sampling.py`, `backpressure.py`, `pii.py`,
  `cardinality.py`, `consent.py`, `resilience.py`, `health.py`,
  `receipts.py`, `classification.py` — each subsystem owns a private
  `threading.Lock` (`pii.py`: an `RLock`) guarding
  its policy dicts and counters. Holding two subsystem locks at once is
  forbidden; when a caller needs data from multiple subsystems, it takes
  one lock at a time and copies out primitive values before calling into
  the next.

### Context

Per-request state lives in `contextvars.ContextVar` instances:

- `src/provide/telemetry/logger/context.py` — `request_id`, `session_id`,
  and the user-injected logger context dict.
- `src/provide/telemetry/tracing/context.py` — `trace_id`, `span_id`.
- `src/provide/telemetry/propagation.py` — a stack of propagation snapshots
  so that nested `bind_propagation_context` calls restore the exact outer
  state on unwind.

`contextvars` are task-local under `asyncio`, so concurrent coroutines
observe isolated views of the same logical field. The ASGI middleware
(`src/provide/telemetry/asgi/middleware.py`) uses `save_context()` /
`reset_context()` to snapshot and restore the logger context across every
request without requiring the application itself to clean up.

### Hot-reload semantics

`update_runtime_config()` (and `reload_runtime_from_env()`) snapshot the
incoming config, acquire `coordinator.operations`, publish a new
generation, and push policy values to the subsystem locks
(`_runtime_policies.py`). Logging pipeline changes force
a re-run of `configure_logging`, which is itself lock-protected. The
tracer / meter providers are *not* recreated in-place — only their policy
envelope is updated — because OpenTelemetry's process-global providers
cannot be safely swapped after spans are in flight.

## TypeScript

- `typescript/src/config.ts` — module-singleton pattern with an init sentinel.
  `setupTelemetry()` and `setupTelemetryAsync()` live here; a promise-valued
  handle lets concurrent async setup calls await the same installation.
- Request-scoped state uses Node's `AsyncLocalStorage`. The runtime
  convention is the same as Python's `contextvars`: each request's bindings
  are isolated from every concurrent request and restored automatically
  when the async frame unwinds.
- **Propagation init is async.** Callers who rely on `AsyncLocalStorage`
  being populated inside ESM environments must `await awaitPropagationInit()`
  before making the first call that reads context (post-P1 fix). Failing
  to await would observe a transient empty store while the ESM dynamic
  import resolves the OTel propagation backend.
- Policy modules (sampling, backpressure, cardinality, consent) are plain
  module singletons protected by the single-threaded event loop; there is
  no explicit mutex.

## Go

- Each subsystem owns a package-level `sync.RWMutex`: `cardinality`,
  `consent`, `backpressure`, `sampling`, `resilience`, and `backend`.
  `RLock()` is used for policy reads on the hot path; `Lock()` is reserved
  for policy updates and reset. The top-level setup coordinator holds a
  plain `sync.Mutex` (`_setupMu`) across setup/shutdown transitions.
- **Lock order: setup → subsystems.** The setup coordinator acquires its
  own lock first, then delegates to subsystem calls that each take their
  own lock internally and release it before returning. State is never
  shared across locks held simultaneously — every cross-subsystem value
  is passed as a primitive copy.
- **Hot-path state is atomic, not mutex-guarded.** Anything read once per span
  or per metric call does not take a lock: the per-signal enablement gates
  (`_signalGate`, stored inverted so the zero value reads as enabled), the
  package tracer binding (`atomic.Pointer[Tracer]`, reached through
  `GetTracer` and replaced through `SetDefaultTracer`), and the backend
  instrumentation-scope name. These were all written under `_setupMu` during
  setup and read without it afterwards; a two-word interface value read while
  it is being written can tear into a stale itab paired with a new data
  pointer, so the binding is atomic rather than exported and assignable.
- **The optional OTel backend owns a second lock.** `go/otel` guards its
  installed-provider globals with its own `RWMutex`, because providers are now
  resolved per span rather than only during setup. It is never held across a
  provider drain: `Shutdown` detaches the providers under the write lock and
  drains them outside it, so a concurrent `FlushTelemetry` cannot block on a
  mutex that its context deadline has no power over.
- **Drains run concurrently, one deadline each.** Both `ForceFlush` and
  `Shutdown` fan the three signals out over goroutines. Run in sequence they
  share the caller's single deadline, and a stalled traces exporter consumes it
  entirely — metrics and logs then return `DeadlineExceeded` without exporting.
- Per-request context flows through Go's standard `context.Context`. There
  is no ambient goroutine-local storage; every function that needs trace
  or session state receives a `context.Context` parameter. Go ships no
  HTTP middleware — the caller extracts inbound context with
  `ExtractW3CContext` / `BindPropagationContext` at request start and lets
  the `context.Context` fall out of scope at request end. Only Python has a
  pre-built request-lifecycle wrapper; see the capability matrix.
- Cardinality and consent subsystems use a two-phase prune pattern
  (snapshot candidates under the lock, release, delete survivors under
  the lock again) so they never hold the mutex across expensive
  allocations.

## Rust

- Lazy-initialised globals use `OnceLock<Mutex<T>>`. The `_lock::lock()`
  helper (`rust/src/_lock.rs`) centralises the "poisoned-mutex" recovery
  pattern: if a prior panic poisoned the lock, the helper extracts the
  inner value via `PoisonError::into_inner()` so the telemetry layer
  continues to function in degraded mode rather than aborting the host
  process (post-P0 fix).
- Host-provider adoption is a pair of `AtomicBool`s (`adopt_global_providers`),
  not a detected fact — see the Capability Matrix for why Rust asserts rather
  than detects. They are read on the emit path and written by the host, so
  atomics rather than the `OnceLock<Mutex<T>>` pattern above.
- Context propagation is guard-based: `bind_context()`, `bind_session_context()`,
  `set_trace_context()`, and `bind_propagation_context()` all return RAII
  guards that restore the previous snapshot on `Drop`. This gives the same
  nesting and task-isolation semantics as Python's contextvars without
  requiring a process-global mutable context.
- A snapshot is stored per tokio task when there is a task id, and per thread
  otherwise. A new task or a blocking thread starts empty: nothing is
  inherited. `capture_context()` copies the current snapshot;
  `CapturedContext::scope(future)` swaps it in for each poll of the future and
  back out afterwards, and `CapturedContext::run(closure)` does the same around
  one call. Bindings made inside stay inside. This does not depend on tokio and
  also separates futures joined inside one task, which otherwise share that
  task's snapshot.
- The per-task snapshots are in one table behind one mutex, so every context
  read and bind in an unscoped task takes that lock. While a scope is entered
  its snapshot is in the polling thread's slot instead, and reads and binds
  take no lock: a poll does not change threads, so the thread's slot is exact.
  `benches/async_service.rs` measures both.
- `trace_async` uses the same per-poll swap, so a span's ids are current only
  while its own future is being polled. Guards still restore the previous
  snapshot on `Drop` and must be dropped in reverse order of creation; holding
  a guard across an `.await` is safe inside a scope and inside a spawned task.
- Policy state (sampling, cardinality, backpressure, resilience,
  classification) lives behind `OnceLock<Mutex<T>>`; the mutex is held only
  long enough to clone out the relevant frozen struct or increment a
  counter.
- When the `otel` cargo feature is enabled, the Rust crate still defers to
  OpenTelemetry's process-global provider, so provider-changing
  reconfiguration requires a process restart — just like the other
  runtimes.

## C#

- Lifecycle state is a single immutable `LifecycleGeneration` record published
  under one `lock (Gate)` in `csharp/src/Provide.Telemetry/Setup.cs`. Status
  reads take one reference to one generation, so `GetRuntimeStatus()` can never
  report a config from one lifecycle alongside provider flags from another.
- Draining happens outside the lifecycle lock. `ShutdownTelemetry()` swaps the
  generation to `null` under the gate and then calls `backend.Shutdown(deadline)`
  unlocked, so a collector timeout does not block concurrent
  `GetRuntimeStatus()` calls for its duration. `OpenTelemetryBackend` applies the
  same rule internally: providers are detached under `_gate`, disposed outside it.
- The drain deadline is absolute and computed once per call, then shared by every
  signal, so a ten-second `ShutdownTelemetry()` with three installed providers
  costs ten seconds, not thirty. `ProviderDrains.Run` starts all drains together
  and abandons — rather than cancels — any that outlive the deadline.
- Context propagation uses `AsyncLocal<T>` (`Context.cs`) for bound fields, trace
  context, propagation context, and session ID. `PushContext()` and
  `PushTraceContext()` return `IDisposable` scopes that restore the predecessor
  value on dispose, giving the same nesting semantics as Rust's RAII guards;
  `BindContext()` / `SetTraceContext()` remain available for the flat case.
- Host-provider adoption is three `Volatile` ints in `TelemetryBackendRegistry`,
  written by the host via `MarkHostProviders(...)` and read on the status path —
  asserted, not detected, for the reason given in the Capability Matrix. The
  marks deliberately survive our own provider teardown.
- Policy state (sampling, backpressure, cardinality, resilience, classification)
  each lives behind its own `static readonly object Gate`, held only long enough
  to copy out or mutate the relevant struct. Health counters use `Interlocked`
  and an `AtomicDouble` compare-exchange loop instead, because they are written
  on the emit path.

## Cross-cutting notes

- No runtime uses unbounded queues. Backpressure caps are configurable but
  enforced under the owning subsystem's lock, so the "full queue" decision
  is always consistent with the ticket count.
- Shutdown drains the three signal providers concurrently against one
  deadline in every runtime (Python `run_drains_together`, Go goroutines,
  Rust scoped threads, TypeScript `Promise.allSettled`, C#
  `ProviderDrains.Run`), so drain ordering is not observable and the
  wall-clock cost is one budget rather than a multiple of it. Runtime
  policy resets run after the drains, even when a drain raised.
- Tests that reset module-level singletons use `importlib.reload` (Python),
  Vitest module-reset hooks (`vi.resetModules()`, TypeScript), fresh `TestMain` helpers (Go),
  `#[cfg(test)]` resetters (Rust), and `Testing.ResetForTests()` inside the
  `[CollectionDefinition("Telemetry", DisableParallelization = true)]` xUnit
  collection (C#). Never touch the locks directly; use the documented
  `_reset_*_for_tests` helpers.

For the initialisation ordering and the processor-chain order, see
[`internals.md`](internals.md) — this document intentionally does not
duplicate that content.
