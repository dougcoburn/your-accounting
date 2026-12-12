"""M5 institution layouts: parse, detect, reconcile and emit (synthetic data only)."""

from __future__ import annotations

import json
from decimal import Decimal
from pathlib import Path
from typing import Any

import pytest

from bankstmt.cli import main
from bankstmt.detect import detect_layout
from bankstmt.output import build_document, dumps
from bankstmt.parsers import registry
from bankstmt.parsers.chase_business import ParseError
from bankstmt.reconcile import ReconciliationError, check_all
from tests.m5_synth import FIXTURES, Fixture, lines, replace

D = Decimal

# layout -> [(account_key, kind, beginning, ending, row count)]
EXPECTED: dict[str, list[tuple[str, str, str, str, int]]] = {
    "elan.credit_card": [("1111", "card", "100.00", "55.25", 3)],
    "citi.credit_card": [("2222", "card", "500.00", "70.00", 4)],
    "amex.credit_card": [("3333", "card", "300.00", "45.50", 3)],
    "healthequity.hsa": [("4444", "deposit", "1000.00", "1050.10", 3)],
    "paypal.account": [("paypal", "deposit", "0.00", "0.00", 4)],
    "morgan_stanley.client_statement": [("2233", "deposit", "1000.00", "1100.00", 2)],
    "fidelity.investment_report": [
        ("3456", "deposit", "2000.00", "2300.00", 2),
        ("4321", "deposit", "0.00", "0.00", 0),
    ],
    "phh.mortgage": [
        ("7777", "loan", "200300.00", "200000.00", 1),
        ("7777-escrow", "deposit", "1350.00", "1500.00", 2),
    ],
    "mrcooper.mortgage": [
        ("8888", "loan", "150250.00", "150000.00", 1),
        ("8888-escrow", "deposit", "1650.00", "2000.00", 1),
    ],
    "mrcooper.rocket": [
        ("7777", "loan", "150250.00", "150000.00", 1),
        ("7777-escrow", "deposit", "1750.00", "2000.00", 2),
    ],
    "kasteel.owner_statement": [("kasteel-owner", "deposit", "1000.00", "1100.00", 2)],
}

# One tampered printed amount per layout that must not reconcile.
TAMPER: dict[str, tuple[str, str]] = {
    "elan.credit_card": ("25.00", "26.00"),
    "citi.credit_card": ("$45.00", "$46.00"),
    "amex.credit_card": ("$20.50", "$21.50"),
    "healthequity.hsa": ("200.00", "210.00"),
    "paypal.account": ("20.00", "21.00"),
    "morgan_stanley.client_statement": ("300.00", "310.00"),
    "fidelity.investment_report": ("500.00", "510.00"),
    "mrcooper.mortgage": ("250.00", "260.00"),
    "mrcooper.rocket": ("$250.00", "$260.00"),
    "kasteel.owner_statement": ("900.00", "910.00"),
}


def _parse(layout: str, fx: Fixture | None = None) -> Any:
    return registry.BY_LAYOUT[layout].parse_lines(
        lines(fx if fx is not None else FIXTURES[layout]())
    )


def test_every_registered_layout_has_a_fixture() -> None:
    assert set(FIXTURES) == set(registry.BY_LAYOUT)


@pytest.mark.parametrize("layout", sorted(FIXTURES))
def test_detected_uniquely(layout: str) -> None:
    assert detect_layout(lines(FIXTURES[layout]())) == layout


@pytest.mark.parametrize("layout", sorted(FIXTURES))
def test_parse_and_reconcile(layout: str) -> None:
    stmt = _parse(layout)
    assert stmt.layout == layout
    got = [
        (
            a.account.account_key,
            a.account.kind,
            a.summary.beginning_balance,
            a.summary.ending_balance,
            len(a.transactions),
        )
        for a in stmt.accounts
    ]
    want = [(k, kind, D(b), D(e), n) for k, kind, b, e, n in EXPECTED[layout]]
    assert got == want
    assert check_all(stmt) == []


@pytest.mark.parametrize("layout", sorted(TAMPER))
def test_tampered_amount_fails(layout: str) -> None:
    old, new = TAMPER[layout]
    fx = replace(FIXTURES[layout](), old, new)
    try:
        stmt = _parse(layout, fx)
    except (ReconciliationError, ParseError):
        return
    assert check_all(stmt) != []


def test_phh_tampered_row_breaks_the_opening_chain() -> None:
    # Mortgage openings are derived from the rows, so a changed row cannot fail the
    # roll-forward on its own; it moves the derived opening away from last month's
    # printed closing (the cross-statement check).
    stmt = _parse("phh.mortgage", replace(FIXTURES["phh.mortgage"](), "300.00", "310.00"))
    assert stmt.accounts[0].summary.beginning_balance == D("200310.00")
    assert ("beginning_balance", "derived") in (stmt.accounts[0].terms or ())


def test_card_rows_keep_details() -> None:
    (acct,) = _parse("elan.credit_card").accounts
    pay, mart, _ = acct.transactions
    assert (pay.direction, pay.amount) == ("credit", D("100.00"))
    assert mart.description_lines == ("EXAMPLE MART SPRINGFIELD", "ORDER 42")
    assert mart.transaction_date is not None and mart.transaction_date.day == 13
    (citi,) = _parse("citi.credit_card").accounts
    fx_row = citi.transactions[-1]
    assert fx_row.amount == D("35.00") and fx_row.description_lines[0] == "FOREIGN CAFE"


def test_paypal_funding_and_wrapped_date() -> None:
    (acct,) = _parse("paypal.account").accounts
    assert [(t.date.day, t.direction, t.amount) for t in acct.transactions] == [
        (5, "debit", D("20.00")),
        (5, "credit", D("20.00")),
        (9, "credit", D("14.50")),
        (10, "debit", D("14.50")),
    ]
    assert acct.terms == (("balances_printed", "no"),)


def test_paypal_fee_mismatch_is_an_error() -> None:
    fx = replace(FIXTURES["paypal.account"](), "14.50", "14.00")
    with pytest.raises(ParseError):
        _parse("paypal.account", fx)


def test_investment_terms_carry_total_value() -> None:
    ms = _parse("morgan_stanley.client_statement").accounts[0]
    assert dict(ms.terms or ()) == {
        "total_beginning_value": "5000.00",
        "total_ending_value": "5100.00",
    }
    fid = _parse("fidelity.investment_report").accounts
    assert [a.account.product for a in fid] == ["Fidelity individual account", "Fidelity Roth IRA"]
    assert dict(fid[0].terms or ())["total_ending_value"] == "10350.00"


def test_fidelity_value_equation_is_checked() -> None:
    fx = replace(FIXTURES["fidelity.investment_report"](), "50.00", "60.00")
    with pytest.raises(ReconciliationError):
        _parse("fidelity.investment_report", fx)


def test_kasteel_columns_set_direction() -> None:
    (acct,) = _parse("kasteel.owner_statement").accounts
    assert [(t.direction, t.amount) for t in acct.transactions] == [
        ("debit", D("800.00")),
        ("credit", D("900.00")),
    ]
    assert acct.account.number_last4 is None


def test_year_end_marker_is_not_tied_to_one_year() -> None:
    fx = replace(
        FIXTURES["elan.credit_card"](), "2025 Totals Year-to-Date", "2026 Totals Year-to-Date"
    )
    assert check_all(_parse("elan.credit_card", fx)) == []


@pytest.mark.parametrize("layout", sorted(FIXTURES))
def test_json_round_trip_validates(layout: str, tmp_path: Path) -> None:
    doc = build_document(_parse(layout), source_sha256="0" * 64, pages=2)
    path = tmp_path / "doc.json"
    path.write_text(dumps(doc))
    assert main(["validate", str(path)]) == 0
    assert json.loads(path.read_text())["layout"] == layout
