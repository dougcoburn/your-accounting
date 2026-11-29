"""AFCU token helpers, synthetic values only."""

from __future__ import annotations

from datetime import date
from decimal import Decimal

import pytest

from bankstmt.parsers.afcu_tokens import header_label, parse_amount, parse_period, row_date


@pytest.mark.parametrize(
    ("text", "want"),
    [
        ("12.34", "12.34"),
        ("1,234.56", "1234.56"),
        ("1,234,567.89", "1234567.89"),
        ("12.34-", "-12.34"),
        ("1,234.56-", "-1234.56"),
        (".00", "0.00"),
        ("0.00-", "0.00"),
    ],
)
def test_amount_forms(text: str, want: str) -> None:
    assert parse_amount(text) == Decimal(want)


@pytest.mark.parametrize(
    "text",
    ["(12.34)", "12.34CR", "-12.34", "$12.34", "12.3", "1234,56.00", "12.345", "", "1,23.45"],
)
def test_rejected_amount_forms(text: str) -> None:
    assert parse_amount(text) is None


def test_period() -> None:
    assert parse_period("Statement Period: September 1, 2026 - September 30, 2026") == (
        date(2026, 9, 1),
        date(2026, 9, 30),
    )
    assert parse_period("Statement Period: December 15, 2026 - January 14, 2027") == (
        date(2026, 12, 15),
        date(2027, 1, 14),
    )


@pytest.mark.parametrize(
    "line",
    [
        "Statement Period: Sept 1, 2026 - September 30, 2026",
        "Statement Period: September 30, 2026 - September 1, 2026",
        "Statement Period: February 30, 2026 - March 1, 2026",
        "Statement Date: September 30, 2026",
    ],
)
def test_bad_period(line: str) -> None:
    assert parse_period(line) is None


def test_header_label() -> None:
    assert header_label("D_a_t_e_") == "Date"
    assert header_label("____A_m_o_u_n_t__") == "Amount"


def test_row_date_inclusive_and_rollover() -> None:
    s, e = date(2026, 12, 15), date(2027, 1, 14)
    assert row_date("12/15", s, e) == s
    assert row_date("01/14", s, e) == e
    assert row_date("12/14", s, e) is None
    assert row_date("01/15", s, e) is None
    assert row_date("02/29", date(2028, 2, 1), date(2028, 2, 29)) == date(2028, 2, 29)
    assert row_date("02/29", date(2027, 2, 1), date(2027, 2, 28)) is None
    assert row_date("2/9", s, e) is None
