#!/usr/bin/env bash
# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#
# Mutate one Go surface and fail unless a test failed for every mutant.
#
# Usage: run_gremlins_gate.sh <surface> [extra gremlins args...]
# Surfaces: root piicore fingerprintcore schemacore levelcore otel
#
# The surfaces live here so that CI, the Makefile and a local run mutate the
# same files with the same settings.
#
# gremlins v0.6.0 cannot be trusted to gate on its own:
#   * --threshold-efficacy and --threshold-mcover do not fail the run; it exits
#     0 even at an impossible 101%.
#   * It takes any exit status 1 from `go` as a killed mutant, so a `go test`
#     that cannot start scores 100%. gremlins_go_shim.sh tells the two apart.
#   * --test-cpu=1 reaches `go` as the single argument "-cpu 1", which `go`
#     rejects. Never pass it.
#   * It copies the module elsewhere, where GOWORK, a relative `replace` and
#     relative fixture paths stop resolving. Both scripts put those right, and
#     the unmutated copy must pass its tests before anything is mutated.

set -uo pipefail

surface="${1:?surface required: root piicore fingerprintcore schemacore levelcore otel}"
shift

scripts_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
repo_root="$(cd "${scripts_dir}/.." && pwd -P)"
module="github.com/provide-io/provide-telemetry/go"

module_dir="${repo_root}/go"
test_scope="."
args=()
case "${surface}" in
  root)
    # sampling_cmp.go and resilience_cmp.go hold comparisons whose mutants are
    # equivalent; mutation_constants.go holds initializers, which Go coverage
    # does not record. logger_console_windows.go is //go:build windows, so it
    # never compiles here; the windows-2025 leg of ci-go.yml covers it on a real
    # console.
    args+=(
      "--coverpkg=${module}"
      "--exclude-files=^(sampling_cmp|resilience_cmp|mutation_constants|logger_console_windows)\.go$"
      "--exclude-files=/"
    )
    ;;
  piicore | fingerprintcore | schemacore | levelcore)
    # Almost everything that tests these packages lives in the root package, so
    # coverage is attributed across packages and --integration runs the whole
    # module's tests. Without it gremlins runs only the mutated package's own.
    test_scope="./..."
    args+=(
      "--integration"
      "--coverpkg=${module},${module}/internal/${surface}"
      "--exclude-files=(_generated|mutation_constants)\.go$"
      "--exclude-files=^[^/]+\.go$"
      "--exclude-files=^(cmd|examples|scripts|otel)/"
    )
    for other in piicore fingerprintcore schemacore levelcore; do
      [ "${other}" = "${surface}" ] || args+=("--exclude-files=^internal/${other}/")
    done
    ;;
  otel)
    # The probes under cmd/ need a live backend; ci-go's collector gate and
    # ci-contracts' prometheus-push job run them.
    module_dir="${repo_root}/go/otel"
    args+=("--exclude-files=^mutation_constants\.go$" "--exclude-files=^(cmd|examples)/")
    ;;
  *)
    echo "unknown surface: ${surface}" >&2
    exit 2
    ;;
esac

work="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "${work}"' EXIT
log="${work}/gremlins.log"

mkdir "${work}/bin" "${work}/tmp" "${work}/mod" "${work}/cache"
cp "${scripts_dir}/gremlins_go_shim.sh" "${work}/bin/go"
chmod +x "${work}/bin/go"
GREMLINS_REAL_GO="$(command -v go)"
export GREMLINS_REAL_GO
export GREMLINS_REPO_ROOT="${repo_root}"
export GREMLINS_TMP="${work}/tmp"
export TMPDIR="${GREMLINS_TMP}"
export GOWORK=off
export GOCACHE="${work}/cache"
export PATH="${work}/bin:${PATH}"
cd "${module_dir}" || exit 1

if [ "${surface}" = "otel" ]; then
  # `replace => ../` points nowhere from a copy; an absolute path does not.
  sed -E "s#=> \.\./?\$#=> ${repo_root}/go#" go.mod >"${work}/mod/go.mod"
  cp go.sum "${work}/mod/go.sum"
  export GOFLAGS="${GOFLAGS:+${GOFLAGS} }-modfile=${work}/mod/go.mod"
fi

# Compile the dependencies once, into the cache that every mutant starts from.
go test -vet=off -run='^$' "${test_scope}" >/dev/null 2>&1 || true # the next step reports a failure

# The same tests, from the same kind of copy, through the same shim, with nothing
# mutated. If they fail, every mutant would look killed.
baseline="${GREMLINS_TMP}/baseline/wd-0"
mkdir -p "${baseline}"
cp -R . "${baseline}"
if ! (cd "${baseline}" && go test -count=1 -failfast "${test_scope}"); then
  echo "FAIL: the unmutated tests do not pass in a copy of the module, so no verdict would mean anything."
  exit 1
fi
rm -rf "${GREMLINS_TMP}/baseline"
echo "baseline: the unmutated tests pass in a copy of the module"

# A mutant gets 100 times the coverage run's duration. Being judged slowly is
# fine; being cut off is not, because a timed-out mutant fails the gate.
gremlins unleash --timeout-coefficient=100 "${args[@]}" "$@" . 2>&1 | tee "${log}"
status="${PIPESTATUS[0]}"

if [ "${status}" -ne 0 ]; then
  echo "FAIL: gremlins exited ${status}"
  exit "${status}"
fi

# "Killed: 498, Lived: 0, Not covered: 2"
summary="$(grep -E '^Killed: [0-9]+, Lived: [0-9]+, Not covered: [0-9]+' "${log}" | tail -1)"
if [ -z "${summary}" ]; then
  echo "FAIL: gremlins printed no result summary; refusing to report a pass."
  exit 1
fi

read -r killed lived not_covered <<<"$(
  sed -E 's/Killed: ([0-9]+), Lived: ([0-9]+), Not covered: ([0-9]+).*/\1 \2 \3/' <<<"${summary}"
)"

# Timed out and not-viable mutants are reported on the following line. A timeout
# is an untested mutant, so it fails the gate for the same reason a survivor
# does; not-viable mutants do not compile and are legitimately untestable.
timed_out="$(grep -oE '^Timed out: [0-9]+' "${log}" | tail -1 | grep -oE '[0-9]+' || echo 0)"
not_viable="$(grep -oE 'Not viable: [0-9]+' "${log}" | tail -1 | grep -oE '[0-9]+' || echo 0)"

echo "gremlins gate (${surface}): killed=${killed} lived=${lived} not_covered=${not_covered} timed_out=${timed_out} not_viable=${not_viable}"

rc=0
if [ -s "${GREMLINS_TMP}/undecided.log" ]; then
  echo "FAIL: some test runs never got as far as a test. The first of them:"
  head -40 "${GREMLINS_TMP}/undecided.log"
  rc=1
fi
if [ "${killed}" -eq 0 ]; then
  echo "FAIL: no mutant was killed, so nothing was tested."
  rc=1
fi
if [ "${lived}" -ne 0 ]; then
  echo "FAIL: ${lived} mutant(s) survived."
  grep -E '^\s*LIVED' "${log}" || true
  rc=1
fi
if [ "${not_covered}" -ne 0 ]; then
  echo "FAIL: ${not_covered} mutant(s) not covered by any test."
  grep -E '^\s*NOT COVERED' "${log}" || true
  rc=1
fi
if [ "${timed_out}" -ne 0 ]; then
  echo "FAIL: ${timed_out} mutant(s) timed out and were never decided."
  grep -E '^\s*TIMED OUT' "${log}" || true
  rc=1
fi

exit "${rc}"
