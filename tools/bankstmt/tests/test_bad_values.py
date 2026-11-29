"""Impossible dates / counts from parsed text raise ParseError (exit 3), never exit 1."""

from __future__ import annotations

import json
from datetime import date
from pathlib import Path

import pytest

import bankstmt.cli as cli
from bankstmt.cli import main
from bankstmt.exitcodes import EXIT_UNSUPPORTED
from bankstmt.fitid import id_description
from bankstmt.model import Transaction
from bankstmt.parsers.chase_business import parse_words
from bankstmt.words import Word
from tests.chase_synth import FIXTURES, to_pdf
from tests.synth import phrase, w
from tests.test_chase_business import (
    _err,
    amt,
    col_header,
    header,
    marker,
    tx,
)

NONLEAP = "February 15, 2027 through March 14, 2027"

_WARN = "warning: layout chase.business_checking is verified on fewer than 3 statements\n"


def _errs(err: str) -> str:
    """stderr minus the expected unverified-layout warning (spec section 8)."""
    return err.replace(_WARN, "")


def _section(rows: list[Word], period: str = NONLEAP) -> list[Word]:
    return (
        header(period)
        + marker("start", "other withdrawals", 300.0)
        + col_header(310.0)
        + rows
        + marker("end", "other withdrawals", 400.0)
    )


def test_posting_feb_29_non_leap_is_parse_error() -> None:
    e = _err(_section(tx("02/29", "A", "1.00", 322.0)))
    assert (e.section, e.line_index, e.reason) == ("other withdrawals", 1, "invalid date")


def _one(rows: list[Word], period: str = NONLEAP) -> Transaction:
    (t,) = parse_words(_section(rows, period)).accounts[0].transactions
    return t


def _doc_desc(t: Transaction) -> str:
    return id_description(t.description_lines, t.description_date is not None)


def test_description_date_feb_29_non_leap_stays_in_text() -> None:
    t = _one(tx("03/01", "02/29 A", "1.00", 322.0))
    assert t.description_date is None
    assert t.description_lines == ("02/29 A",)
    assert _doc_desc(t) == "02/29 A"


def test_description_date_feb_29_leap_year_moves() -> None:
    t = _one(tx("02/29", "02/29 A", "1.00", 322.0), "February 1, 2028 through February 29, 2028")
    assert t.description_date == date(2028, 2, 29)
    assert t.description_lines == ("02/29 A",)  # verbatim
    assert _doc_desc(t) == "A"


def test_description_date_feb_29_after_posting_no_fit() -> None:
    # Posted 2028-02-28; 02/29/2028 is after it, and 02/29/2027 does not exist.
    t = _one(tx("02/28", "02/29 A", "1.00", 322.0), "February 1, 2028 through February 29, 2028")
    assert t.description_date is None and _doc_desc(t) == "02/29 A"


def test_description_date_dec_to_jan_rollover() -> None:
    t = _one(tx("01/05", "12/30 A", "1.00", 322.0), "December 15, 2028 through January 14, 2029")
    assert t.description_date == date(2028, 12, 30)
    assert _doc_desc(t) == "A"


@pytest.mark.parametrize(("mmdd", "moved"), [("01/15", True), ("01/14", False)])
def test_description_date_60_day_bound(mmdd: str, moved: bool) -> None:
    # Posted 2027-03-16: 01/15 is exactly 60 days before, 01/14 is 61.
    t = _one(tx("03/16", f"{mmdd} A", "1.00", 322.0), "February 15, 2027 through March 16, 2027")
    assert (t.description_date is not None) is moved
    assert _doc_desc(t) == ("A" if moved else f"{mmdd} A")


def test_description_date_after_posting_same_year_rolls_back_only_within_60_days() -> None:
    # 03/20 is after the 03/01 posting; a year earlier is far beyond 60 days: no fit.
    t = _one(tx("03/01", "03/20 A", "1.00", 322.0))
    assert t.description_date is None and _doc_desc(t) == "03/20 A"


def test_lone_date_token_is_not_moved() -> None:
    t = _one(tx("03/01", "02/27", "1.00", 322.0))
    assert t.description_date is None and t.description_lines == ("02/27",)


def test_daily_balance_feb_29_non_leap_is_parse_error() -> None:
    words = header(NONLEAP) + marker("start", "daily ending balance", 300.0)
    words += [w("02/29", 36.0, 320.0), amt("1.00", 320.0)]
    words += marker("end", "daily ending balance", 340.0)
    e = _err(words)
    assert (e.section, e.line_index, e.reason) == ("daily ending balance", 0, "invalid date")


def test_summary_count_superscript_digit_is_parse_error() -> None:
    words = header() + marker("start", "summary", 275.0)
    words += phrase("CHECKING SUMMARY", 39.0, 287.0)
    words += phrase("Beginning Balance", 39.0, 299.0) + [w("\u00b2", 253, 299.0)]
    words += [amt("$1.00", 299.0)] + marker("end", "summary", 311.0)
    e = _err(words)
    assert (e.section, e.reason) == ("summary", "invalid count")


def test_cli_safety_net_unexpected_exception_exits_3(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    pdf = to_pdf(FIXTURES["basic"](), tmp_path / "b.pdf")

    def boom(_lines: object) -> None:
        raise RuntimeError("SECRET row text")

    monkeypatch.setattr(cli, "parse_lines", boom)
    assert main(["validate", str(pdf)]) == EXIT_UNSUPPORTED
    err = _errs(capsys.readouterr().err)
    assert err == "error: parse: internal error (RuntimeError)\n"


def test_validate_json_impossible_date_exits_3(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    pdf = to_pdf(FIXTURES["basic"](), tmp_path / "b.pdf")
    out = tmp_path / "b.json"
    assert main(["extract", str(pdf), "-o", str(out)]) == 0
    doc = json.loads(out.read_text("utf-8"))
    doc["accounts"][0]["transactions"][0]["date"] = "2027-02-29"
    out.write_text(json.dumps(doc), "utf-8")
    capsys.readouterr()
    assert main(["validate", str(out)]) == EXIT_UNSUPPORTED
    assert capsys.readouterr().err == "error: schema: invalid value (ValueError)\n"
