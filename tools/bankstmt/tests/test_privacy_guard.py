"""Guard tests. Fake card numbers are assembled at runtime so no literal
Luhn-valid run ever appears in this source file."""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path
from types import ModuleType

import pytest


def _load() -> ModuleType:
    path = Path(__file__).resolve().parents[1] / "scripts" / "privacy_guard.py"
    spec = importlib.util.spec_from_file_location("privacy_guard", path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules["privacy_guard"] = mod
    spec.loader.exec_module(mod)
    return mod


guard = _load()

VISA_TEST = "4" + "1" * 15  # well-known test number, built at runtime
AMEX_TEST = "3782" + "822463" + "10005"


def test_luhn() -> None:
    assert guard.luhn_ok(VISA_TEST)
    assert guard.luhn_ok(AMEX_TEST)
    assert not guard.luhn_ok(VISA_TEST[:-1] + "2")


@pytest.mark.parametrize(
    "line",
    [
        f"card {VISA_TEST} here",
        "x " + "-".join(VISA_TEST[i : i + 4] for i in range(0, 16, 4)),
        " ".join(VISA_TEST[i : i + 4] for i in range(0, 16, 4)),
        AMEX_TEST,
    ],
)
def test_card_like_detected(line: str) -> None:
    assert guard.line_problems(line)


@pytest.mark.parametrize(
    "line",
    [
        VISA_TEST[:-1] + "2",  # fails Luhn
        "123456789012",  # too short
        "date 2026-10-30 amount 1,234.56",
        "",
    ],
)
def test_clean_lines(line: str) -> None:
    assert guard.line_problems(line) == []


def test_account_label() -> None:
    word = "Acc" + "ount"
    assert guard.line_problems(f"{word} Number: 1234")
    assert guard.line_problems(f"{word.lower()}   ending in ...5678")
    assert guard.line_problems(f"{word.upper()} NUMBER 99")
    assert not guard.line_problems(f"{word} Number column")


@pytest.mark.parametrize(
    "path",
    [
        "dummy.pdf",
        "x/Y.PDF",
        "samples/a.txt",
        "samples/afcu/x.json",
        "local/out/a.json",
        "reference/s.py",
        "export.csv",
        "src/a.ofx",
    ],
)
def test_blocked_paths(path: str) -> None:
    assert guard.path_problems(path)


@pytest.mark.parametrize(
    "path", ["src/bankstmt/cli.py", "tests/fixtures/a.csv", "tests/fixtures/x/b.ofx"]
)
def test_allowed_paths(path: str) -> None:
    assert guard.path_problems(path) == []


def test_findings_hide_text() -> None:
    out = list(guard.scan_lines("f.txt", [(7, f"secret {VISA_TEST}")]))
    assert out and all("f.txt:7" in o and VISA_TEST not in o for o in out)


def test_hex_hash_not_flagged() -> None:
    assert guard.line_problems("sha256:ab" + VISA_TEST + "cd") == []
    assert guard.line_problems("/packages/" + VISA_TEST + "f0/x.whl") == []
