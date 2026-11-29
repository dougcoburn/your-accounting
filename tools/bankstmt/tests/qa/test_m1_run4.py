"""QA M1 run 4: adversarial header period / account-number rules (synthetic only)."""

from __future__ import annotations

import json
import subprocess
import sys
from datetime import date
from decimal import Decimal
from pathlib import Path

import pytest

import tests.chase_synth as cs
from bankstmt.parsers.chase_business import ParseError, parse_words
from bankstmt.words import Word
from tests.synth import phrase, w
from tests.test_chase_business import _one_section, header, tx

SEP = (date(2026, 9, 1), date(2026, 9, 30))


def _rows() -> list[Word]:
    return tx("09/02", "A", "1.00", 322.0)


def _period(st: object) -> tuple[date, date]:
    p = st.statement_period  # type: ignore[attr-defined]
    return p.start, p.end


def _err(words: list[Word]) -> ParseError:
    with pytest.raises(ParseError) as e:
        parse_words(words)
    assert e.value.section == "header"
    return e.value


# (a) same period on many pages/lines -> pass
def test_same_period_repeated_on_pages_and_lines() -> None:
    words = _one_section(_rows())
    for p in (1, 2, 3):
        words += header(page=p)
    words += phrase("September 1, 2026 through September 30, 2026", 40.0, 30.0)
    assert _period(parse_words(words)) == SEP


def test_multipage_synthetic_pdf_words_pass() -> None:
    stmt = cs.FIXTURES["page_break"]()
    st = parse_words(cs.to_words(stmt, lines_per_page=12))
    assert _period(st) == (cs.acct_of(stmt).period.start, cs.acct_of(stmt).period.end)


# (b) different exact standalone period elsewhere -> 3
@pytest.mark.parametrize("page", [0, 1])
def test_different_standalone_period_exits_3(page: int) -> None:
    other = phrase("September 1, 2026 through September 29, 2026", 40.0, 500.0, page)
    _err(_one_section(_rows()) + other)


# (c) reversed, (c2) impossible date
@pytest.mark.parametrize(
    "period",
    ["September 30, 2026 through September 1, 2026", "February 30, 2026 through March 1, 2026"],
)
def test_invalid_period_exits_3(period: str) -> None:
    words = header(period) + []
    words = [x for x in words] + _one_section(_rows())[len(header()) :]
    _err(words)


# (d) missing
def test_missing_period_exits_3() -> None:
    words = [x for x in _one_section(_rows()) if x.top != 47.0]
    assert "period not found" in str(_err(words))


# (e) leading/trailing text -> not taken; nothing else -> 3
@pytest.mark.parametrize(
    "text",
    [
        "Statement September 1, 2026 through September 30, 2026",
        "September 1, 2026 through September 30, 2026 (est)",
        "Sept 1, 2026 through September 30, 2026",
    ],
)
def test_period_with_extra_text_only_exits_3(text: str) -> None:
    words = [x for x in _one_section(_rows()) if x.top != 47.0]
    words += phrase(text, 350.0, 47.0)
    assert "period not found" in str(_err(words))


# (f) year boundary, (g) leap day: end-to-end through PDF + CLI, check dates
def _cli_dates(stmt: object, tmp: Path) -> tuple[dict[str, object], int]:
    pdf = cs.to_pdf(stmt, tmp / "s.pdf")  # type: ignore[arg-type]
    out = tmp / "s.json"
    r = subprocess.run(
        [str(Path(sys.executable).parent / "bankstmt"), "extract", str(pdf), "-o", str(out)],
        capture_output=True,
        check=False,
    )
    return (json.loads(out.read_text()) if r.returncode == 0 else {}), r.returncode


def _tx_dates(doc: dict[str, object]) -> list[str]:
    accts = doc["accounts"]
    assert isinstance(accts, list)
    return sorted(t["date"] for a in accts for t in a["transactions"])


def test_year_boundary_dates(tmp_path: Path) -> None:
    stmt = cs.FIXTURES["dec_jan"]()
    doc, rc = _cli_dates(stmt, tmp_path)
    assert rc == 0
    want = sorted(t.date.isoformat() for t in cs.acct_of(stmt).transactions)
    assert _tx_dates(doc) == want
    assert any(d.startswith("2025-12") for d in want) and any(d.startswith("2026-01") for d in want)


def test_leap_day(tmp_path: Path) -> None:
    rows = {
        cs.DEP: [cs.tx(date(2028, 2, 29), "10.00", "Deposit")],
        cs.ELEC: [cs.tx(date(2028, 3, 1), "5.00", "Online Payment To Test Vendor LLC")],
    }
    stmt = cs.build(date(2028, 2, 15), date(2028, 3, 14), Decimal("100.00"), rows)
    doc, rc = _cli_dates(stmt, tmp_path)
    assert rc == 0
    assert _tx_dates(doc) == ["2028-02-29", "2028-03-01"]


def test_feb_29_in_non_leap_period_exits_3() -> None:
    words = header("February 15, 2027 through March 14, 2027")
    words += _one_section(tx("02/29", "A", "1.00", 322.0))[len(header()) :]
    with pytest.raises(ParseError):
        parse_words(words)


# (h) account number repeated identically -> pass; conflicting -> 3
def test_account_number_repeated_identically() -> None:
    words = _one_section(_rows()) + header(page=1) + header(page=2)
    (a,) = parse_words(words).accounts
    assert a.account.number_last4 == "4321"


def test_account_number_conflict_exits_3() -> None:
    words = _one_section(_rows()) + [
        w("Account", 362.0, 60.0, 1),
        w("Number:", 400.0, 60.0, 1),
        w("000987655555", 436.0, 69.0, 1),
    ]
    assert "conflicting account number" in str(_err(words))
