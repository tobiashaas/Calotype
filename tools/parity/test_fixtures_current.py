"""The committed parity fixtures still describe today's Python pipeline.

A change to the edit serializer, compose, calibration, series, straighten maths or plan_edit
that moves a result makes this fail: regenerate with ``uv run python tools/parity/generate.py``,
look at the diff and commit it with the change — the Rust port follows the fixtures.
"""

from __future__ import annotations

import json
import math
import sys
from pathlib import Path

import pytest

HERE = Path(__file__).parent
sys.path.insert(0, str(HERE))

import generate  # noqa: E402

TOLERANCE = 1e-6


def _close(a, b, path="$"):
    if isinstance(a, dict) and isinstance(b, dict):
        assert sorted(a) == sorted(b), f"{path}: keys {sorted(a)} != {sorted(b)}"
        for k in a:
            _close(a[k], b[k], f"{path}.{k}")
    elif isinstance(a, list) and isinstance(b, list):
        assert len(a) == len(b), f"{path}: length {len(a)} != {len(b)}"
        for i, (x, y) in enumerate(zip(a, b)):
            _close(x, y, f"{path}[{i}]")
    elif isinstance(a, (int, float)) and isinstance(b, (int, float)) and not isinstance(a, bool):
        assert math.isclose(a, b, rel_tol=TOLERANCE, abs_tol=TOLERANCE), f"{path}: {a} != {b}"
    else:
        assert a == b, f"{path}: {a!r} != {b!r}"


@pytest.mark.parametrize("name", generate.DETERMINISTIC)
def test_fixture_is_current(tmp_path, name):
    generator = "sliders" if name == "edits" else name
    generate.main(tmp_path, only=(generator,))
    fresh = json.loads((tmp_path / f"{name}.json").read_text(encoding="utf-8"))
    committed = json.loads((HERE / "fixtures" / f"{name}.json").read_text(encoding="utf-8"))
    _close(fresh, committed)
