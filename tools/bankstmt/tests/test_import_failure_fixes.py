"""Layout fixes found by importing a full year of statements (synthetic data only).

Each test copies the shape that failed (labels, positions, row forms) with invented
merchants, amounts and account numbers.
"""

from __future__ import annotations

import datetime as dt
from decimal import Decimal
from pathlib import Path
from typing import Any

import pytest
from reportlab.pdfgen import canvas

from bankstmt.cli import main
from bankstmt.detect import CHASE_CREDIT_CARD, NotAStatementError, detect_layout
from bankstmt.parsers import (
    afcu,
    amex_card,
    chase_card,
    citi_card,
    healthequity_hsa,
    mrcooper_mortgage,
    rocket_mortgage,
)
from bankstmt.parsers.chase_business import ParseError
from bankstmt.reconcile import check_all
from bankstmt.words import Line, group_lines
from tests import m5_synth
from tests.card_synth import AMOUNT_X, DESC_X, Card, placed
from tests.m5_synth import Fixture, lines, replace
from tests.synth import lines_of, phrase, w

D = Decimal


def _ok(stmt: Any) -> Any:
    assert check_all(stmt) == []
    return stmt


# ------------------------------------------------------------------ AFCU


def test_afcu_zero_amount_row_is_not_a_transaction() -> None:
    from tests.test_afcu_m3 import block, line

    b = block(
        line(0, post_date="03/02", effective_date="03/01", description="Fake", amount="5.00-",
             balance="95.00"),
        line(12, post_date="03/31", effective_date="03/31", description="FAKE CHARGE",
             amount="0.00", balance="95.00"),
    )  # fmt: skip
    txns = afcu._transactions(b, afcu.extract_rows(b))
    assert [t.amount for t in txns] == [D("5.00")]


@pytest.mark.parametrize(
    ("text", "flagged"),
    [
        ("Sample offer: rates as low as 4.49% APR for a limited time", False),
        ("Rates from .25% to 1.50% on sample balances", False),
        ("A sample fee of 25.00 applies to each transfer", True),
    ],
)
def test_afcu_rates_in_prose_are_not_amounts(text: str, flagged: bool) -> None:
    assert afcu.prose_has_amount(text) is flagged


# ------------------------------------------------------------------ Amex


def _amex(extra: list[list[tuple[str, float]]], after: str) -> Fixture:
    """Amex fixture with ``extra`` rows inserted after the page-2 row starting ``after``."""
    fx = m5_synth.amex()
    first = [r for r in fx if r[0] == 0]
    rows = [c for p, _, c in fx if p == 1]
    at = next(k for k, c in enumerate(rows) if c[0][0] == after)
    rows = rows[: at + 1] + extra + rows[at + 1 :]
    return first + [(1, 40.0 + 14.0 * k, c) for k, c in enumerate(rows)]


def test_amex_cardmember_summary_box_is_skipped() -> None:
    fx = _amex(
        [
            [("Summary", 40.0)],
            [("SAMPLE CARDMEMBER", 40.0), ("$20.50", 480.0)],
            [("OTHER CARDMEMBER", 40.0), ("$25.00", 480.0)],
        ],
        "New Charges",
    )
    (acct,) = _ok(amex_card.parse_lines(lines(fx))).accounts
    assert len(acct.transactions) == 3


def test_amex_fees_heading_with_pay_over_time_legend() -> None:
    fx = m5_synth.amex()
    page, top, _ = fx[-1]
    fx = fx[:-1] + [
        (page, top, [("\u29ebFees \u29eb - Pay Over Time and/or Cash Advance activity", 40.0)]),
        (page, top + 14.0, [("Total Fees for this Period", 40.0), ("$0.00", 480.0)]),
        (page, top + 28.0, fx[-1][2]),
    ]
    (acct,) = _ok(amex_card.parse_lines(lines(fx))).accounts
    assert "fees" in {s.name for s in acct.sections}


# ------------------------------------------------------------------ Chase cards


def _card_lines(card: Card, extra: list[tuple[str, float, float, int]] = ()) -> list[Line]:  # type: ignore[assignment]
    words = []
    for text, x0, top, page in [*placed(card), *extra]:
        if text.startswith(("$", "-", "+")) or text[:1].isdigit() and " " not in text:
            words.append(w(text, x0, top, page))
        else:
            words += phrase(text, x0, top, page)
    return group_lines(words)


def _drop(ls: list[Line], *starts: str) -> list[Line]:
    return [ln for ln in ls if not ln.text.startswith(starts)]


def test_chase_card_month_without_activity_block() -> None:
    card = Card()
    card.summary = [(k, "$0.00") for k, _ in card.summary]
    card.summary[0] = ("Previous Balance", "$12.00")
    card.summary[-1] = ("New Balance", "$12.00")
    card.activity = []
    ls = _card_lines(card)
    assert detect_layout(ls) == CHASE_CREDIT_CARD
    (acct,) = _ok(chase_card.parse_lines(ls)).accounts
    assert acct.transactions == ()


def test_chase_card_missing_activity_with_movement_fails() -> None:
    card = Card()
    card.activity = []
    with pytest.raises(ParseError):
        chase_card.parse_lines(_card_lines(card))


def test_chase_card_credit_balance_without_due_terms() -> None:
    card = Card()
    card.summary = [
        ("Previous Balance", "-$5.00"),
        ("Payment, Credits", "$0.00"),
        ("Purchases", "$0.00"),
        ("Cash Advances", "$0.00"),
        ("Balance Transfers", "$0.00"),
        ("Fees Charged", "$0.00"),
        ("Interest Charged", "$0.00"),
        ("New Balance", "-$5.00"),
    ]
    card.activity = []
    ls = _drop(_card_lines(card), "Payment Due Date", "Minimum Payment Due")
    (acct,) = _ok(chase_card.parse_lines(ls)).accounts
    assert acct.summary.ending_balance == D("-5.00")


def test_chase_card_summary_heading_sharing_its_line() -> None:
    extra = [
        ("SAMPLE NOTICE TEXT", 300.0, 390.0, 0),  # same line as ACCOUNT SUMMARY
        ("MORE NOTICE", 300.0, 408.0, 0),  # right-column-only line inside the box
    ]
    (acct,) = _ok(chase_card.parse_lines(_card_lines(Card(), extra))).accounts
    assert len(acct.transactions) == 3


def test_chase_business_card_rows_under_card_subtotals() -> None:
    card = Card()
    card.summary.insert(-1, ("Revolving Credit Amount", "$0.00"))
    card.activity = [
        [
            ("row", "11/20", "FAKE PAYMENT THANK YOU", "-100.00"),
            ("row", "11/16", "FAKE STORE ONE", "50.00"),
            ("cont", "SAMPLE HOLDER"),
            ("row", "12/01", "FAKE STORE TWO", "5.50"),
            ("cont", "OTHER HOLDER"),
        ]
    ]
    ls = _card_lines(card)
    # one subtotal per card, printed at the cardholder name's x
    tops = sorted({ln.top for ln in ls if ln.text in ("SAMPLE HOLDER", "OTHER HOLDER")})
    sub = []
    for k, top in enumerate(tops):
        sub += phrase(f"TRANSACTIONS THIS CYCLE (CARD 000{k}) $1.00", DESC_X, top + 6.0, 2)
    sub[-1] = w("$1.00", AMOUNT_X + 10.0, tops[-1] + 6.0, 2)
    ls = group_lines([wd for ln in ls for wd in ln.words] + sub)
    (acct,) = _ok(chase_card.parse_lines(ls)).accounts
    assert [s.name for s in acct.sections] == ["payments_and_other_credits", "purchase"]
    assert [t.description_lines for t in acct.transactions] == [
        ("FAKE PAYMENT THANK YOU",),
        ("FAKE STORE ONE",),
        ("FAKE STORE TWO",),
    ]


def test_chase_business_card_heading_after_unsectioned_rows_fails() -> None:
    card = Card()
    card.activity = [
        [
            ("row", "11/20", "FAKE PAYMENT THANK YOU", "-100.00"),
            ("heading", "PURCHASE"),
            ("row", "11/16", "FAKE STORE ONE", "50.00"),
            ("row", "12/01", "FAKE STORE TWO", "5.50"),
        ]
    ]
    with pytest.raises(ParseError):
        chase_card.parse_lines(_card_lines(card))


# ------------------------------------------------------------------ Citi


def _citi(fx: Fixture | None = None) -> Any:
    return citi_card.parse_lines(lines(fx if fx is not None else m5_synth.citi()))


def test_citi_labelled_billing_period_on_one_line() -> None:
    fx = replace(m5_synth.citi(), "Billing Period:", "Billing Period: 09/06/25-10/07/25")
    fx = [(p, t, c) for p, t, c in fx if c != [("09/06/25-10/07/25", 40.0)]]
    stmt = _ok(_citi(fx))
    assert stmt.statement_period.start == dt.date(2025, 9, 6)


def test_citi_in_this_billing_period_totals_and_zero_fee_row() -> None:
    fx = m5_synth.citi()
    i = next(k for k, (_, _, c) in enumerate(fx) if c == [("Fees Charged", 50.0)])
    page, top, _ = fx[i]
    fx = fx[: i + 1] + [
        (page, top + 3.0, [("Date Description Amount", 50.0)]),
        (page, top + 6.0, [("10/07", 50.0), ("SAMPLE ANNUAL FEE", 120.0), ("$0.00", 340.0)]),
        (page, top + 9.0, [("Total fees charged in this billing period", 50.0), ("$0.00", 340.0)]),
        *[r for r in fx[i + 1 :] if r[2] not in ([("$0.00", 340.0)],
                                                  [("TOTAL FEES CHARGED FOR THIS PERIOD", 50.0)])],
    ]  # fmt: skip
    (acct,) = _ok(_citi(fx)).accounts
    assert len(acct.transactions) == 4  # the 0.00 fee row moves no money


def test_citi_month_without_activity() -> None:
    fx = m5_synth.citi()
    fx = [r for r in fx if r[0] == 0]
    for label in ("$500.00", "-$500.00", "-$10.00", "+$80.00", "$70.00", "$70.00"):
        fx = replace(fx, label, "$0.00")
    assert detect_layout(lines(fx)) == citi_card.LAYOUT_ID
    (acct,) = _ok(_citi(fx)).accounts
    assert acct.transactions == ()


def test_citi_missing_table_with_movement_fails() -> None:
    with pytest.raises(ParseError):
        _citi([r for r in m5_synth.citi() if r[0] == 0])


# ------------------------------------------------------------------ HealthEquity


def test_healthequity_interest_row_without_description() -> None:
    fx = replace(m5_synth.healthequity(), "Interest", "")
    fx = [(p, t, [(x, y) for x, y in c if x]) for p, t, c in fx]
    (acct,) = _ok(healthequity_hsa.parse_lines(lines(fx))).accounts
    assert acct.transactions[-1].description_lines == ("Interest",)


# ------------------------------------------------------------------ Mr. Cooper / Rocket


def _cooper_rows(rows: list[list[tuple[str, float]]]) -> Fixture:
    fx = m5_synth.mrcooper()
    head = next(k for k, (_, _, c) in enumerate(fx) if c and c[0][0] == "DATE")
    page, top, _ = fx[head]
    body = [(page, top + 14.0 * (k + 1), r) for k, r in enumerate(rows)]
    tail = [(page, top + 14.0 * (len(rows) + 1), [("IMPORTANT MESSAGES", 40.0)])]
    return fx[: head + 1] + body + tail


PAYMENT = [
    ("09/15/2025", 40.0),
    ("PAYMENT", 100.0),
    ("1,500.00", 250.0),
    ("250.00", 320.0),
    ("900.00", 390.0),
    ("350.00", 460.0),
]


def test_mrcooper_reversal_and_disbursement_signs() -> None:
    reversal = [("09/02/2025", 40.0), ("Reversal-Payment", 100.0), *PAYMENT[2:]]
    payment = [("09/01/2025", 40.0), ("Payment", 100.0), *PAYMENT[2:]]
    tax = [("09/20/2025", 40.0), ("County Tax Disbursed", 100.0), ("100.00", 250.0),
           ("100.00", 460.0)]  # fmt: skip
    stmt = _ok(
        mrcooper_mortgage.parse_lines(lines(_cooper_rows([PAYMENT, reversal, payment, tax])))
    )
    loan, escrow = stmt.accounts
    assert [t.direction for t in loan.transactions] == ["credit", "debit", "credit"]
    assert [t.direction for t in escrow.transactions] == ["credit", "debit", "credit", "debit"]
    # derived opening: closing 2,000 - (350 - 350 + 350 - 100)
    assert escrow.summary.beginning_balance == D("1750.00")
    # the backdated re-application widens the period to its date
    assert stmt.statement_period.start == dt.date(2025, 9, 1)


def test_mrcooper_row_far_outside_window_names_the_window() -> None:
    old = [("06/01/2025", 40.0), *PAYMENT[1:]]
    with pytest.raises(ParseError) as exc:
        mrcooper_mortgage.parse_lines(lines(_cooper_rows([old])))
    assert "2025-09-03..2025-10-02" in str(exc.value)


def test_rocket_is_not_detected_as_mrcooper_and_vice_versa() -> None:
    assert detect_layout(lines(m5_synth.rocket())) == rocket_mortgage.LAYOUT_ID
    assert detect_layout(lines(m5_synth.mrcooper())) == mrcooper_mortgage.LAYOUT_ID
    stmt = rocket_mortgage.parse_lines(lines(m5_synth.rocket()))
    assert stmt.bank == "mrcooper"  # same loan: mappings carry over


# ------------------------------------------------------------------ not a statement


YEAR_END = (
    "Year End Cash Flow",
    "Kasteel Property Management, LLC",
    "Date Range: 01/01/2030 to 12/31/2030",
    "Account Name Fiscal Year To Date",
    "Rent Income 1.00",
)
INSURANCE_BILL = (
    "United Services Automobile Association INSURANCE BILL",
    "Statement Date: 03/16/2030",
    "Billing Details",
    "02/13/30 Balance on Last Statement 1.00",
)


@pytest.mark.parametrize(
    ("texts", "report"),
    [(YEAR_END, "kasteel.year_end_cash_flow"), (INSURANCE_BILL, "usaa.insurance_bill")],
)
def test_known_reports_are_not_statements(texts: tuple[str, ...], report: str) -> None:
    with pytest.raises(NotAStatementError) as exc:
        detect_layout(lines_of(*texts))
    assert exc.value.report == report
    assert str(exc.value) == f"not a statement: {report}"


def _pdf(path: Path, texts: tuple[str, ...]) -> Path:
    c = canvas.Canvas(str(path), invariant=1)
    for i, t in enumerate(texts):
        c.drawString(72, 720 - 14 * i, t)
    c.showPage()
    c.save()
    return path


def test_cli_not_a_statement_and_printed_dates(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    assert main(["extract", str(_pdf(tmp_path / "y.pdf", YEAR_END))]) == 3
    err = capsys.readouterr().err
    assert "error: not a statement: kasteel.year_end_cash_flow" in err
    assert "note: printed dates 2030-01-01..2030-12-31" in err
    assert "Rent" not in err


def test_cli_unknown_layout_prints_dates_only(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    pdf = _pdf(tmp_path / "u.pdf", ("Sample Other Bank", "Statement 04/02/2031", "Sample 9.99"))
    assert main(["extract", str(pdf)]) == 3
    err = capsys.readouterr().err
    assert "no known layout matched" in err
    assert "note: printed dates 2031-04-02..2031-04-02" in err
    assert "Sample" not in err and "9.99" not in err
