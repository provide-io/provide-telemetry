# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""The Go mutation gate counts a mutant as killed only when a test failed.

gremlins reads any exit status 1 from ``go`` as a kill, so the gate reported 100%
while no test had started. These tests drive the two scripts with a stand-in
``go`` and ``gremlins``; the real ones run in ci-mutation.yml.
"""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path

import pytest

pytestmark = [
    pytest.mark.tooling,
    pytest.mark.skipif(sys.platform == "win32", reason="bash scripts for the Linux mutation runner"),
]

REPO_ROOT = Path(__file__).resolve().parents[2]
GATE = REPO_ROOT / "scripts" / "run_gremlins_gate.sh"
SHIM = REPO_ROOT / "scripts" / "gremlins_go_shim.sh"


def _script(path: Path, body: str) -> None:
    path.write_text(f"#!/usr/bin/env bash\n{body}\n", encoding="utf-8")
    path.chmod(0o755)


def _env(tmp_path: Path) -> dict[str, str]:
    return {
        **os.environ,
        "GREMLINS_REAL_GO": str(tmp_path / "go"),
        "GREMLINS_REPO_ROOT": str(REPO_ROOT),
        "GREMLINS_TMP": str(tmp_path / "tmp"),
    }


def _run_shim(tmp_path: Path, output: str, status: int, *args: str) -> tuple[int, Path]:
    """Run the shim in a gremlins-like copy, over a ``go`` that prints *output*."""
    work = tmp_path / "tmp"
    copy = work / "gremlins-1" / "wd-1"
    copy.mkdir(parents=True)
    (tmp_path / "output").write_text(output, encoding="utf-8")
    _script(tmp_path / "go", f'cat "{tmp_path}/output"; exit {status}')
    result = subprocess.run(["bash", str(SHIM), *(args or ("test", "."))], cwd=copy, env=_env(tmp_path), check=False)
    return result.returncode, work


@pytest.mark.parametrize(
    ("output", "status", "expected"),
    [
        pytest.param("ok  \texample.com/m\t0.1s\n", 0, 0, id="tests-pass"),
        pytest.param("--- FAIL: TestX (0.00s)\nFAIL\nFAIL\texample.com/m\t0.123s\nFAIL\n", 1, 1, id="test-fails"),
        pytest.param("panic: boom\nFAIL\texample.com/m\t0.123s\nFAIL\n", 1, 1, id="test-panics"),
        pytest.param("./a.go:1:1: bad\nFAIL\texample.com/m [build failed]\nFAIL\n", 1, 2, id="does-not-compile"),
        pytest.param("link: write: input/output error\nFAIL\texample.com/m [build failed]\n", 1, 3, id="linker-breaks"),
        pytest.param(
            "a.go:1:1: write $WORK/b002: no space left on device\nFAIL\texample.com/m [build failed]\n",
            1,
            3,
            id="disk-full-while-building",
        ),
        pytest.param(
            "--- FAIL: TestX (0.00s)\n    no space left on device\nFAIL\nFAIL\texample.com/m\t0.123s\n",
            1,
            3,
            id="disk-full-while-testing",
        ),
        pytest.param("signal: killed\nFAIL\texample.com/m\t0.123s\nFAIL\n", 1, 3, id="out-of-memory"),
        pytest.param("FAIL\texample.com/m [setup failed]\nFAIL\n", 1, 3, id="module-does-not-resolve"),
        pytest.param('invalid value " 1" for flag -cpu: invalid value\n', 1, 3, id="bad-argument"),
        pytest.param("", 1, 3, id="no-output"),
    ],
)
def test_shim_reports_a_kill_only_for_a_failing_test(tmp_path: Path, output: str, status: int, expected: int) -> None:
    code, work = _run_shim(tmp_path, output, status)

    assert code == expected
    undecided = work / "undecided.log"
    assert undecided.exists() == (expected == 3)
    if expected == 3:
        assert output in undecided.read_text(encoding="utf-8")


def test_shim_puts_the_spec_where_the_tests_look(tmp_path: Path) -> None:
    _, work = _run_shim(tmp_path, "", 0)

    for parent in (work, work / "gremlins-1"):
        assert (parent / "spec" / "telemetry-api.yaml").is_file()

    # A second worker finds the links there and must not write through them.
    subprocess.run(["bash", str(SHIM), "test", "."], cwd=work / "gremlins-1" / "wd-1", env=_env(tmp_path), check=True)
    assert not (REPO_ROOT / "spec" / "spec").is_symlink()


def test_shim_gives_each_run_a_cache_it_throws_away(tmp_path: Path) -> None:
    warm = tmp_path / "warm"
    warm.mkdir()
    (warm / "dependency").write_text("compiled", encoding="utf-8")
    copy = tmp_path / "tmp" / "gremlins-1" / "wd-1"
    copy.mkdir(parents=True)
    _script(tmp_path / "go", 'cat "$GOCACHE/dependency"; echo mutant >"$GOCACHE/mutant"')
    env = {**_env(tmp_path), "GOCACHE": str(warm)}

    # Exit status 0 means the stand-in found the warm entry in the run's own cache.
    subprocess.run(["bash", str(SHIM), "test", "."], cwd=copy, env=env, check=True)

    assert [path.name for path in warm.iterdir()] == ["dependency"]
    assert list((tmp_path / "tmp").glob("cache.*")) == []


def test_shim_passes_other_commands_through(tmp_path: Path) -> None:
    code, work = _run_shim(tmp_path, "", 1, "mod", "download")

    assert code == 1
    assert not (work / "undecided.log").exists()


def _run_gate(tmp_path: Path, summary: str, *, go: str = "exit 0", run_mutant: bool = False) -> tuple[int, str]:
    """Run the gate with a stand-in gremlins that prints *summary*."""
    tools = tmp_path / "tools"
    tools.mkdir()
    _script(tools / "go", go)
    mutant = (
        'mkdir -p "$TMPDIR/gremlins-1/wd-1"; (cd "$TMPDIR/gremlins-1/wd-1" && go test -mutant .)' if run_mutant else ""
    )
    _script(tools / "gremlins", f"{mutant}\nprintf '%s\\n' '{summary}'\nexit 0")
    env = {**os.environ, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}"}
    result = subprocess.run(
        ["bash", str(GATE), "schemacore"], cwd=tmp_path, env=env, check=False, capture_output=True, text=True
    )
    return result.returncode, result.stdout + result.stderr


CLEAN = "Killed: 8, Lived: 0, Not covered: 0\nTimed out: 0, Not viable: 0, Skipped: 0"


def test_gate_passes_when_every_mutant_was_killed(tmp_path: Path) -> None:
    code, output = _run_gate(tmp_path, CLEAN)
    assert code == 0, output


@pytest.mark.parametrize(
    ("summary", "message"),
    [
        pytest.param(CLEAN.replace("Lived: 0", "Lived: 1"), "survived", id="survivor"),
        pytest.param(CLEAN.replace("Not covered: 0", "Not covered: 1"), "not covered", id="uncovered"),
        pytest.param(CLEAN.replace("Timed out: 0", "Timed out: 1"), "timed out", id="timeout"),
        pytest.param(CLEAN.replace("Killed: 8", "Killed: 0"), "no mutant was killed", id="nothing-killed"),
        pytest.param("crashed", "no result summary", id="no-summary"),
    ],
)
def test_gate_fails_on(tmp_path: Path, summary: str, message: str) -> None:
    code, output = _run_gate(tmp_path, summary)
    assert code == 1
    assert message in output


def test_gate_fails_when_the_unmutated_tests_fail(tmp_path: Path) -> None:
    code, output = _run_gate(tmp_path, CLEAN, go="echo no such file; exit 1")
    assert code == 1
    assert "unmutated tests do not pass" in output
    assert "no such file" in output


def test_gate_fails_when_a_mutants_test_run_never_started(tmp_path: Path) -> None:
    go = 'case "$*" in *-mutant*) echo "bad flag"; exit 1 ;; esac'
    code, output = _run_gate(tmp_path, CLEAN, go=go, run_mutant=True)
    assert code == 1
    assert "never got as far as a test" in output
    assert "bad flag" in output


def test_gate_refuses_an_unknown_surface(tmp_path: Path) -> None:
    result = subprocess.run(["bash", str(GATE), "nope"], cwd=tmp_path, check=False, capture_output=True, text=True)
    assert result.returncode == 2
    assert "unknown surface" in result.stderr
