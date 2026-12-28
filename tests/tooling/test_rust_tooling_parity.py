# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

from __future__ import annotations

import tomllib
from pathlib import Path

import pytest

pytestmark = pytest.mark.tooling

_REPO_ROOT = Path(__file__).parent.parent.parent


def test_rust_cargo_toml_enables_parameterized_test_support() -> None:
    cargo_toml = (_REPO_ROOT / "rust" / "Cargo.toml").read_text(encoding="utf-8")

    assert "[dev-dependencies]" in cargo_toml
    assert 'rstest = "' in cargo_toml


def test_ci_mutation_workflow_includes_rust_job() -> None:
    workflow = (_REPO_ROOT / ".github" / "workflows" / "ci-mutation.yml").read_text(encoding="utf-8")

    assert "rust-mutation:" in workflow
    assert "cargo-mutants" in workflow
    assert "cargo-nextest" in workflow
    assert "--all-features" in workflow
    assert "--test-tool nextest" in workflow
    assert '--shard "${{ matrix.shard }}"' in workflow
    assert '"1/8"' in workflow
    assert '"8/8"' in workflow
    assert "fail-fast: false" in workflow
    assert "working-directory: rust" in workflow


def test_ci_mutation_workflow_routes_jobs_by_language_changes() -> None:
    workflow = (_REPO_ROOT / ".github" / "workflows" / "ci-mutation.yml").read_text(encoding="utf-8")

    assert "Detect changed implementation surfaces" in workflow
    assert "git diff --name-only" in workflow
    assert "git rev-parse HEAD" in workflow
    assert "python-mutation" in workflow
    assert "typescript-mutation" in workflow
    assert "rust-mutation" in workflow
    assert 'echo "python=${python}"' in workflow
    assert 'echo "typescript=${typescript}"' in workflow
    assert 'echo "rust=${rust}"' in workflow
    assert 'echo "go=${go}"' in workflow
    assert "needs.changes.outputs.python" in workflow
    assert "needs.changes.outputs.typescript" in workflow
    assert "if: needs.changes.outputs.rust == 'true'" in workflow
    assert "continue-on-error: true" not in workflow
    assert "tests/tooling/test_rust_*.py) ;;" in workflow


def test_mutation_policy_changes_trigger_their_language_gate() -> None:
    workflow = (_REPO_ROOT / ".github" / "workflows" / "ci-mutation.yml").read_text(encoding="utf-8")

    for policy_path in (
        # Python's mutation roots live in [tool.mutmut] here — this is what
        # scripts/run_mutation_gate.py actually reads.
        "pyproject.toml",
        "rust/.cargo/mutants.toml",
        "typescript/stryker.config.mjs",
        "typescript/stryker.otel.config.mjs",
    ):
        assert workflow.count(policy_path) >= 3, (
            f"{policy_path} must appear in push paths, pull-request paths, and change routing"
        )


def test_platform_and_feature_mutation_exclusions_keep_their_justification() -> None:
    """An exclusion outlives the reason for it unless the two are asserted together.

    cargo-mutants parses the AST and does not honour cfg gates, so on the Linux
    runner it generates mutants for a `#[cfg(windows)]` body that never compiles
    there — every one surviving by construction rather than through a gap in the
    tests. The exclusion is legitimate and the reason is not obvious, which is
    the combination that rots.

    The plain-HTTP TLS stub is similarly absent with all features enabled.
    Both exclusions must name existing files and document why the gate cannot
    exercise them.
    """
    config = (_REPO_ROOT / "rust" / ".cargo" / "mutants.toml").read_text(encoding="utf-8")

    assert set(tomllib.loads(config)["exclude_globs"]) == {
        "src/logger/windows_console.rs",
        "src/otel/tls_plain.rs",
    }
    assert "--features otel-plain-http" in config
    assert (_REPO_ROOT / "rust" / "src" / "otel" / "tls_plain.rs").is_file()
    assert "cfg gates" in config, "the exclusion must say why cargo-mutants cannot judge that file"
    assert "no automated test exercises the interop" in config, (
        "the exclusion must admit what it is giving up, not merely take it"
    )
    assert (_REPO_ROOT / "rust" / "src" / "logger" / "windows_console.rs").is_file(), (
        "the exclusion names a file that does not exist"
    )
