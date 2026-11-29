"""QA M2 re-run (1a3faa7): business warning end-to-end, FITID re-pin, parser_version.

Synthetic data only (tests.chase_synth); PDFs are written to tmp_path.
"""

from __future__ import annotations

import json
from dataclasses import replace
from datetime import date
from decimal import Decimal
from pathlib import Path

import pytest

import tests.chase_synth as s
from bankstmt import cli
from bankstmt.output import build_document
from bankstmt.parsers import chase_business
from tests.contract_synth import write_accounts_toml

# parser_version strings are code constants, not sample data.
M1_TAG_PARSER_VERSION = "0.1.0"  # git show m1-chase-business:src/bankstmt/__init__.py
M2_PARSER_VERSION = "0.2.0"

# FITIDs of fixture_dated() rows, in order. Rows 0 and 3 had a leading MM/DD moved
# into description_date, so their ids were re-pinned (spec 193e0de/7d43d98);
# every other row keeps its m1 id.
M1_IDS = (
    "41e91ede5eb3c78a0ed2df9ba07b897e",
    "7f152fdeeb6ccfac6f4590aa889da1f7",
    "41d9de6560a6a6bcc05353c2a1fe26b3",
    "108fbeadbbec22d4c6f2e463f93daeb9",
    "2bfc504d30625676ef2a6cbcb24c673a",
    "3f3679c818c30df3525cc58c7dcd994a",
)
M2_IDS = (
    "8f5e4ff11cbeb5c47014019bbf8265cb",
    "7f152fdeeb6ccfac6f4590aa889da1f7",
    "41d9de6560a6a6bcc05353c2a1fe26b3",
    "8fc752316a6c6b06e619d64c38e111ee",
    "2bfc504d30625676ef2a6cbcb24c673a",
    "3f3679c818c30df3525cc58c7dcd994a",
)
MOVED_ROWS = {0, 3}
WARNING = "warning: layout chase.business_checking is verified on fewer than"


def fixture_dated() -> s.Statement:
    """fixture_basic with description prefixes: moved (03/01, 03/04), 62 days
    earlier -> stays (12/30), non-leading (Card 03/19), none."""
    rows = s._base_rows()
    pre = {s.DEP: ["03/01 ", "", "12/30 "], s.ELEC: ["03/04 ", "Card 03/19 "], s.FEES: [""]}
    out = {
        k: [
            replace(t, description_lines=(p + t.description_lines[0], *t.description_lines[1:]))
            for t, p in zip(v, pre[k], strict=True)
        ]
        for k, v in rows.items()
    }
    return s.build(date(2026, 3, 1), date(2026, 3, 31), Decimal("5000.00"), out)


def _doc(stmt: s.Statement) -> dict:  # type: ignore[type-arg]
    parsed = chase_business.parse_words(s.to_words(stmt))
    return build_document(parsed, source_sha256="0" * 64, pages=1)


def _ids(doc: dict) -> tuple[str, ...]:  # type: ignore[type-arg]
    return tuple(t["transaction_id"] for a in doc["accounts"] for t in a["transactions"])


def test_parser_version_bumped_since_m1_tag() -> None:
    doc = _doc(s.fixture_basic())
    # M4 ships 0.3.0; the M2 bump still holds (versions only grow).
    version = tuple(int(x) for x in doc["parser_version"].split("."))
    assert doc["parser_version"] != M1_TAG_PARSER_VERSION
    assert version >= tuple(int(x) for x in M2_PARSER_VERSION.split("."))


def test_business_fitid_repin_only_moved_rows() -> None:
    doc = _doc(fixture_dated())
    assert _ids(doc) == M2_IDS
    txs = doc["accounts"][0]["transactions"]
    changed = {i for i, (a, b) in enumerate(zip(M1_IDS, M2_IDS, strict=True)) if a != b}
    assert changed == MOVED_ROWS
    assert {i for i, t in enumerate(txs) if t.get("description_date")} == MOVED_ROWS
    # a moved date does not affect the id: same as the undated fixture_basic row
    assert txs[0]["transaction_id"] == _ids(_doc(s.fixture_basic()))[0]
    assert txs[2]["description"].startswith("12/30 ")  # > 60 days: stays in text


def test_business_fitid_deterministic() -> None:
    assert _ids(_doc(fixture_dated())) == _ids(_doc(fixture_dated()))


def test_business_pdf_warning_stderr_only(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    pdf = s.to_pdf(fixture_dated(), tmp_path / "b.pdf")
    out, ofx = tmp_path / "b.json", tmp_path / "b.ofx"
    assert cli.main(["extract", str(pdf), "-o", str(out)]) == 0
    err = capsys.readouterr().err
    assert err.count(WARNING) == 1
    doc = json.loads(out.read_text())
    assert _ids(doc) == M2_IDS
    write_accounts_toml(tmp_path, doc)
    monkeypatch.chdir(tmp_path)
    assert cli.main(["export", "--ofx", str(out), "-o", str(ofx)]) == 0
    for blob in (out.read_bytes(), ofx.read_bytes()):
        assert b"warning" not in blob.lower()
        assert b"verified on fewer" not in blob
