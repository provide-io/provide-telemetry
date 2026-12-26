# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""guard_attributes: values of any type, and guarding what is already guarded."""

from __future__ import annotations

from typing import Any, cast

from provide.telemetry.cardinality import OVERFLOW_VALUE, _seen, guard_attributes, register_cardinality_limit


def _guard(**attributes: Any) -> dict[str, Any]:
    return cast(dict[str, Any], guard_attributes(attributes))


def test_overflow_never_takes_one_of_the_values() -> None:
    register_cardinality_limit("vm", 1)
    register_cardinality_limit("host", 1)
    # The overflow value comes first: the key after it is still guarded.
    assert _guard(vm=OVERFLOW_VALUE, host="h1") == {"vm": OVERFLOW_VALUE, "host": "h1"}
    assert _guard(vm="a", host="h2") == {"vm": "a", "host": OVERFLOW_VALUE}
    once = _guard(vm="b", host="h1")
    assert once == {"vm": OVERFLOW_VALUE, "host": "h1"}
    assert _guard(**once) == once
    assert list(_seen["vm"]) == ["a"]


def test_a_value_is_counted_by_its_string_form_and_keeps_its_type() -> None:
    register_cardinality_limit("code", 1)
    assert _guard(code=200)["code"] == 200
    assert _guard(code="200")["code"] == "200"
    assert _guard(code=404)["code"] == OVERFLOW_VALUE
    register_cardinality_limit("tags", 1)
    assert _guard(tags=["a"])["tags"] == ["a"]  # unhashable, so only its string form can be counted
    assert _guard(tags=["b"])["tags"] == OVERFLOW_VALUE


def test_a_key_without_a_limit_is_untouched() -> None:
    class _NoString:
        def __str__(self) -> str:
            raise AssertionError("an unlimited value is never converted")

    register_cardinality_limit("code", 1)
    value = _NoString()
    assert _guard(other=value)["other"] is value
