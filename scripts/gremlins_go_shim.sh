#!/usr/bin/env bash
# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#
# Stands in for `go` while gremlins runs, so that "killed" means a test failed.
#
# gremlins copies the module to a temporary directory, mutates one operator and
# runs `go test`. It reads exit status 1 as "killed", but `go` exits 1 for
# everything: a bad argument, a module it cannot resolve, a missing file. For
# months every mutant in CI was "killed" by a `go test` that never started.
#
# This shim runs the real `go` and reports to gremlins:
#   0  the tests passed                          -> gremlins: lived
#   1  the output shows a test failing           -> gremlins: killed
#   2  the compiler rejected the mutant          -> gremlins: not viable
#   3  anything else, with the output recorded   -> gremlins: lived, and
#      run_gremlins_gate.sh fails the job and prints what was recorded
#
# run_gremlins_gate.sh sets the GREMLINS_* variables and puts this first on PATH.

set -uo pipefail

: "${GREMLINS_REAL_GO:?set by run_gremlins_gate.sh}"
: "${GREMLINS_REPO_ROOT:?set by run_gremlins_gate.sh}"
: "${GREMLINS_TMP:?set by run_gremlins_gate.sh}"

# Only a test run inside one of the temporary copies is a verdict on a mutant.
# The coverage run and `go mod download` happen in the checkout.
case "${PWD}/" in
  "${GREMLINS_TMP}"/*/*/) ;;
  *) exec "${GREMLINS_REAL_GO}" "$@" ;;
esac
if [ "${1:-}" != "test" ]; then
  exec "${GREMLINS_REAL_GO}" "$@"
fi
shift

# Tests read fixtures from the repository's spec/ by relative path: ../spec from
# go/, ../../spec from go/otel. Put it where both look, inside the temporary tree.
# -n: when another worker has made the link already, fail rather than follow it
# and put a link inside the repository's own spec/.
for parent in "${PWD}/.." "${PWD}/../.."; do
  ln -sn "${GREMLINS_REPO_ROOT}/spec" "${parent}/spec" 2>/dev/null || true
done

# Each run leaves some 13 MB in the build cache, 9 GB over the root surface, so
# it gets a copy of the warm cache to throw away. Hard links make that cheap;
# not every cp has them.
cache="$(mktemp -d "${GREMLINS_TMP}/cache.XXXXXX")"
trap 'rm -rf "${cache}"' EXIT
if [ -d "${GOCACHE:-}" ]; then
  cp -al "${GOCACHE}/." "${cache}" 2>/dev/null || cp -R "${GOCACHE}/." "${cache}"
fi
export GOCACHE="${cache}"

output="$(mktemp "${GREMLINS_TMP}/output.XXXXXX")"
# -vet=off: a mutant that only vet objects to is still for the tests to catch.
"${GREMLINS_REAL_GO}" test -vet=off "$@" >"${output}" 2>&1
status=$?

if [ "${status}" -eq 0 ]; then
  rm -f "${output}"
  exit 0
fi
cat "${output}" # gremlins discards it; the gate's own unmutated run shows it
# A full disk or the kernel's out-of-memory killer fails builds and tests alike,
# and says nothing about the mutant.
if ! grep -qE 'no space left on device|signal: killed' "${output}"; then
  # A failing test, a panic or a crash all end in "FAIL<tab>package<tab>1.234s".
  # A package that never ran ends in "[build failed]" or "[setup failed]".
  if grep -qE $'^FAIL\t[^\t]+\t[0-9.]+s$' "${output}"; then
    rm -f "${output}"
    exit 1
  fi
  # "[build failed]" also covers a toolchain that broke down. Only a position in
  # the source, "./a.go:12:5: ...", shows that the compiler refused the code.
  if grep -qE '^FAIL.*\[build failed\]$' "${output}" && grep -qE '\.go:[0-9]+:[0-9]+: ' "${output}"; then
    rm -f "${output}"
    exit 2
  fi
fi
{
  echo "--- go test $* (in ${PWD}, exit ${status})"
  cat "${output}"
} >>"${GREMLINS_TMP}/undecided.log"
rm -f "${output}"
exit 3
