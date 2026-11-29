"""export --ofx and verify validate their JSON input exactly like `validate X.json`."""

from __future__ import annotations

import json
from collections.abc import Callable
from pathlib import Path
from typing import Any

import pytest

from bankstmt.cli import main
from bankstmt.output import dumps
from tests.contract_synth import chase_statement, doc_of, write_accounts_toml

SECRET = "SECRET-7731"


def _valid() -> dict[str, Any]:
    out: dict[str, Any] = json.loads(dumps(doc_of(chase_statement("basic"))))
    return out


def _schema_invalid(doc: dict[str, Any]) -> str:
    doc["accounts"][0]["summary"]["ending_balance"] = SECRET
    return json.dumps(doc)


def _impossible_date(doc: dict[str, Any]) -> str:
    doc["accounts"][0]["transactions"][0]["date"] = "2026-02-30"
    doc["accounts"][0]["transactions"][0]["description"] = SECRET
    return json.dumps(doc)


def _malformed(doc: dict[str, Any]) -> str:
    return dumps(doc)[:-40] + SECRET + ' {"'


CASES: dict[str, tuple[Callable[[dict[str, Any]], str], int]] = {
    "schema_invalid": (_schema_invalid, 3),
    "impossible_date": (_impossible_date, 3),
    "malformed_text": (_malformed, 1),  # same as `validate X.json` for unparseable JSON
}


def _setup(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, case: str) -> tuple[Path, int]:
    doc = _valid()
    write_accounts_toml(tmp_path, doc)  # a missing bank_id is not what fails here
    monkeypatch.chdir(tmp_path)
    make, code = CASES[case]
    src = tmp_path / "in.json"
    src.write_text(make(doc), "utf-8")
    assert main(["validate", str(src)]) == code  # export/verify must agree with validate
    return src, code


def _clean(capsys: pytest.CaptureFixture[str]) -> None:
    cap = capsys.readouterr()
    assert "Traceback" not in cap.err
    assert SECRET not in cap.err and SECRET not in cap.out
    assert "2026-02-30" not in cap.err
    assert "verify: account" not in cap.out


@pytest.mark.parametrize("case", CASES)
def test_export_rejects_bad_json(
    case: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    src, code = _setup(tmp_path, monkeypatch, case)
    capsys.readouterr()
    out = tmp_path / "out.ofx"
    assert main(["export", "--ofx", str(src), "-o", str(out)]) == code
    _clean(capsys)
    assert not out.exists() and not (tmp_path / "local/out").exists()


@pytest.mark.parametrize("case", CASES)
def test_verify_rejects_bad_json(
    case: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    src, code = _setup(tmp_path, monkeypatch, case)
    oracle = tmp_path / "o.csv"
    oracle.write_text("Posting Date,Description,Amount\n", "utf-8")
    capsys.readouterr()
    assert main(["verify", str(src), "--oracle", str(oracle)]) == code
    _clean(capsys)


def test_valid_json_still_exports(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    doc = _valid()
    write_accounts_toml(tmp_path, doc)
    monkeypatch.chdir(tmp_path)
    src = tmp_path / "in.json"
    src.write_text(dumps(doc), "utf-8")
    assert main(["export", "--ofx", str(src), "-o", str(tmp_path / "o.ofx")]) == 0
