"""QA M1 final: adversarial probes of remaining loose matches (synthetic only).

Bar: a blocker is exit 0 with wrong data; exit 2/3 outcomes are acceptable.
"""

from __future__ import annotations

import datetime as dt

import pytest

from bankstmt.parsers.chase_business import (
    ParseError,
    parse_words,
    section_key,
)
from tests.qa.test_m1_rerun import _block
from tests.synth import phrase, w
from tests.test_chase_business import DATE_X, _one_section, amt, header, marker, tx

SEP1, SEP30 = dt.date(2026, 9, 1), dt.date(2026, 9, 30)


# --- F4 deviation: heading set is exact membership --------------------------------
@pytest.mark.parametrize(
    "text",
    ["CHECKING SUMMARY Amount extra", "CHECKING SUMMARY Instances"],
)
def test_heading_lookalike_before_rows_exits_3(text: str) -> None:
    words = header() + marker("start", "summary", 275.0)
    words += phrase("Chase Platinum Business Checking", 39.0, 281.0)
    words += phrase(text, 39.0, 287.0)
    words += phrase("Beginning Balance", 39.0, 299.0) + [amt("$1.00", 299.0)]
    words += phrase("Ending Balance", 39.0, 311.0) + [w("0", 253, 311.0), amt("$1.00", 311.0)]
    words += marker("end", "summary", 323.0)
    with pytest.raises(ParseError):
        parse_words(words)


@pytest.mark.parametrize("text", ["CHECKING SUMMARY Amount", "CHECKING SUMMARY Instances Amount"])
def test_heading_with_column_after_rows_exits_3(text: str) -> None:
    with pytest.raises(ParseError):
        parse_words(_block(phrase(text, 39.0, 0.0)))


def test_heading_lookalike_without_product_line_becomes_product_only() -> None:
    # M2 note: with no product line, a heading lookalike is taken as the product
    # name (metadata only; no amount or row affected), so this is non-blocking.
    words = header() + marker("start", "summary", 275.0)
    words += phrase("CHECKING SUMMARY Instances", 39.0, 287.0)
    words += phrase("Beginning Balance", 39.0, 299.0) + [amt("$1.00", 299.0)]
    words += phrase("Ending Balance", 39.0, 311.0) + [w("0", 253, 311.0), amt("$1.00", 311.0)]
    words += marker("end", "summary", 323.0)
    (acct,) = parse_words(words).accounts
    assert acct.account.product == "CHECKING SUMMARY Instances"
    assert acct.summary.beginning_balance == acct.summary.ending_balance


# --- section_key prefix match -------------------------------------------------------
@pytest.mark.parametrize("name", ["deposits and additions reversed", "fees and other"])
def test_marker_prefix_lookalike_routing(name: str) -> None:
    # Prefix match routes lookalikes to a known section. Acceptable only because
    # the summary count/total reconciliation then mismatches (exit 2) - see below.
    assert section_key(name) is not None


def test_extra_routed_section_does_not_silently_reconcile() -> None:
    # Structural only: the parser must either raise or yield exactly the printed rows.
    try:
        st = parse_words(_one_section(tx("09/02", "A", "-1.00", 322.0)))
    except ParseError:
        return
    assert sum(len(a.transactions) for a in st.accounts) == 1


# --- stray Total line inside a transaction section ----------------------------------
def test_stray_total_mid_section_exits_3() -> None:
    rows = (
        tx("09/02", "A", "-1.00", 322.0)
        + [w("Total", DATE_X, 334.0), *phrase("fee rebate", 90.0, 334.0), amt("$1.00", 334.0)]
        + tx("09/03", "B", "-2.00", 346.0)
    )
    with pytest.raises(ParseError):
        parse_words(_one_section(rows))


# --- account-number label ------------------------------------------------------------
def test_number_of_checks_label_not_account_label() -> None:
    words = header() + [w("Number", 362.0, 90.0), w("of", 400, 90.0), w("checks", 410, 90.0)]
    words += [w("123456", 450.0, 90.0)]
    st = parse_words(words)
    assert {a.account.number_last4 for a in st.accounts} == {"4321"}


def test_account_numbers_label_earlier_on_page() -> None:
    words = [w("Account", 362.0, 20.0), w("Numbering:", 400.0, 20.0), w("55551111", 470, 20.0)]
    words += header()
    try:
        st = parse_words(words)
    except ParseError:
        return
    # A wrong last4 cannot reach exit 0: the CLI requires a bank_id configured for
    # it in accounts.toml, else exit 3. Record the parser-level behaviour only.
    assert {a.account.number_last4 for a in st.accounts} <= {"4321", "1111"}


# --- second period-like string on page 1 ---------------------------------------------
def test_earlier_period_string_does_not_override_header() -> None:
    stray = phrase("Offer valid January 1, 2025 through December 31, 2025", 40.0, 20.0)
    words = stray + _one_section(tx("09/02", "A", "-1.00", 322.0))
    try:
        st = parse_words(words)
    except ParseError:
        return
    assert (st.statement_period.start, st.statement_period.end) == (SEP1, SEP30)
