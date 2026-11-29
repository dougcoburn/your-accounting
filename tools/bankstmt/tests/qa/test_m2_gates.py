"""QA M2 gates: Chase consumer checking adversarial cases (synthetic only).

xfail(strict=True) = behaviour required by spec 193e0de (leading-date move for
all checking layouts, 60-day window, verbatim description_lines, business
warning) that 1eb81c4 does not implement yet.
"""

from __future__ import annotations

from datetime import date
from decimal import Decimal

import pytest

import tests.test_chase_business as biz
from bankstmt.output import build_document
from bankstmt.parsers import chase_business, chase_consumer
from bankstmt.parsers.chase_business import ParseError
from bankstmt.parsers.chase_consumer import parse_words
from bankstmt.reconcile import check_all
from bankstmt.verify import Oracle, OracleRow, compare
from bankstmt.words import Word
from tests.synth import phrase, w
from tests.test_chase_business import header, marker
from tests.test_chase_consumer import (
    balance_row,
    col_header,
    detail,
    doc,
    ignored,
    right,
    summary,
    tx,
)

SPEC = "spec 193e0de: not implemented at 1eb81c4"


def _err(words: list[Word]) -> ParseError:
    with pytest.raises(ParseError) as e:
        parse_words(words)
    return e.value


def _one_row(period: str, mmdd: str, desc: str, bal: str = "1,300.00") -> list[Word]:
    """Consumer doc whose detail has one credit row (summary/detail consistent)."""
    rows = [
        ("Beginning Balance", "$1,000.00"),
        ("Deposits and Additions", "300.00"),
        ("Ending Balance", "$1,300.00"),
    ]
    body = tx(mmdd, desc, "300.00", bal, 356.0)
    d = marker("start", "transaction detail", 320.0)
    d += phrase("TRANSACTION DETAIL", 39.0, 326.0) + col_header(332.0)
    d += balance_row("Beginning Balance", "$1,000.00", 344.0) + body
    d += balance_row("Ending Balance", "$1,300.00", 440.0)
    d += marker("end", "transaction detail", 450.0)
    return header(period) + summary(rows) + d + ignored()


def _t(words: list[Word]):  # type: ignore[no-untyped-def]
    return parse_words(words).accounts[0].transactions[0]


SEP = "September 1, 2026 through September 30, 2026"
OCT = "September 24, 2026 through October 23, 2026"
DECJAN = "December 15, 2025 through January 14, 2026"


# ------------------------------------------------------------- 7. adversarial parser
@pytest.mark.parametrize("name", ["transaction details", "transactiondetail", "post transaction"])
def test_detail_marker_lookalike_not_routed(name: str) -> None:
    words = header(SEP) + summary() + detail()
    words += marker("start", name, 470.0) + marker("end", name, 480.0)
    assert _err(words).section in ("sections", "transaction detail", name)


def test_detail_marker_prefix_plus_word_duplicate_exits_3() -> None:
    # "transaction detail <word>" is routed to detail by design (tiny-type tail);
    # a second one alongside the real one must be a duplicate -> 3.
    words = header(SEP) + summary() + detail()
    words += marker("start", "transaction detail extra", 600.0)
    words += marker("end", "transaction detail extra", 610.0)
    reasons = ("duplicate section", "column header not found", "section not closed")
    assert _err(words).reason in reasons


@pytest.mark.parametrize("title", ["TRANSACTION DETAILS", "TRANSACTION DETAIL CONTINUED SOON"])
def test_detail_title_lookalike_exits_3(title: str) -> None:
    d = detail()
    d = [x for x in d if x.text not in ("TRANSACTION", "DETAIL")]
    d += phrase(title, 39.0, 326.0)
    assert _err(header(SEP) + summary() + d + ignored()).section == "transaction detail"


@pytest.mark.parametrize("name", ["post transaction details", "dr", "dree", "drex"])
def test_ignored_heading_lookalike_exits_3(name: str) -> None:
    extra = marker("start", name, 600.0) + phrase("Prose only", 40.0, 606.0)
    extra += marker("end", name, 620.0)
    assert _err(doc() + extra).reason == "unknown section"


@pytest.mark.parametrize("name", ["post transaction detail", "dre"])
@pytest.mark.parametrize("token", ["5.00", "$1,234.56", "-0.01"])
def test_amount_in_each_ignored_block_exits_3(name: str, token: str) -> None:
    extra = marker("start", name, 600.0) + phrase(f"Fee is {token} monthly", 40.0, 606.0)
    extra += marker("end", name, 620.0)
    assert _err(doc() + extra).reason == "amount in ignored section"


def test_stray_line_in_detail_exits_3() -> None:
    body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", 356.0)
    body += [w("Note:", 36.0, 380.0)] + phrase("see reverse side", 60.0, 380.0)
    body += tx("09/10", "Card Purchase Store", "-50.25", "1,249.75", 400.0)
    assert _err(doc(detail=detail(body))).section == "transaction detail"


def test_non_amount_line_in_summary_exits_3() -> None:
    e = _err(doc(summary=summary(extra=phrase("Stray note", 39.0, 285.0))))
    assert e.section == "summary"


@pytest.mark.parametrize("bad", ["(50.25)", "50.25CR", "$-50.25", "-50.25-", "50.25DR", "-$50.25-"])
def test_bad_amount_forms_exit_3(bad: str) -> None:
    body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", 356.0)
    body += tx("09/10", "Card Purchase Store", bad, "1,249.75", 368.0)
    _err(doc(detail=detail(body)))


@pytest.mark.parametrize("bad", ["(1,249.75)", "1,249.75-CR", "1,249.75 CR"])
def test_bad_balance_forms_exit_3(bad: str) -> None:
    body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", 356.0)
    body += tx("09/10", "Card Purchase Store", "-50.25", bad, 368.0)
    _err(doc(detail=detail(body)))


def test_running_balance_missing_exits_3() -> None:
    body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", 356.0)
    body += [w("09/10", 36.0, 368.0), *phrase("Card Purchase Store", 80.0, 368.0)]
    body += [right("-50.25", 463.0, 368.0)]
    _err(doc(detail=detail(body)))


def test_amount_in_balance_column_only_exits_3() -> None:
    body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", 356.0)
    body += [w("09/10", 36.0, 368.0), *phrase("Card Purchase Store", 80.0, 368.0)]
    body += [right("1,249.75", 535.0, 368.0)]
    _err(doc(detail=detail(body)))


def test_negative_running_balance_overdraft_passes() -> None:
    rows = [
        ("Beginning Balance", "$100.00"),
        ("Electronic Withdrawals", "-150.00"),
        ("Ending Balance", "-$50.00"),
    ]
    d = marker("start", "transaction detail", 320.0)
    d += phrase("TRANSACTION DETAIL", 39.0, 326.0) + col_header(332.0)
    d += balance_row("Beginning Balance", "$100.00", 344.0)
    d += tx("09/10", "Card Purchase Store", "-150.00", "-50.00", 356.0)
    d += balance_row("Ending Balance", "-$50.00", 440.0)
    d += marker("end", "transaction detail", 450.0)
    st = parse_words(header(SEP) + summary(rows) + d + ignored())
    (t,) = st.accounts[0].transactions
    assert t.running_balance == Decimal("-50.00") and t.direction == "debit"
    assert check_all(st) == []


def test_detail_ending_conflicting_with_summary_exits_3() -> None:
    rows = [
        ("Beginning Balance", "$1,000.00"),
        ("Deposits and Additions", "300.00"),
        ("Electronic Withdrawals", "-50.25"),
        ("Ending Balance", "$1,249.76"),
    ]
    assert _err(doc(summary=summary(rows))).reason == "conflicting ending balance"


# -------------------------------------------------- 8. description_date (consumer now)
def test_desc_date_moved_basic() -> None:
    t = _t(_one_row(SEP, "09/10", "09/08 Card Purchase Store"))
    assert t.description_date == date(2026, 9, 8)
    assert (
        build_document(
            parse_words(_one_row(SEP, "09/10", "09/08 Card Purchase Store")),
            source_sha256="0" * 64,
            pages=1,
        )["accounts"][0]["transactions"][0]["description"]
        == "Card Purchase Store"
    )


@pytest.mark.parametrize(
    "desc", ["1099 Payment", "12345 Ref", "Payment 09/08", "13/45 Ref", "00/10 Ref", "09/08Payment"]
)
def test_non_leading_or_invalid_date_untouched(desc: str) -> None:
    t = _t(_one_row(SEP, "09/10", desc))
    assert t.description_date is None
    assert t.description_lines == (desc,)


def test_desc_date_year_rollover() -> None:
    t = _t(_one_row(DECJAN, "01/03", "12/30 Card Purchase Store"))
    assert t.date == date(2026, 1, 3) and t.description_date == date(2025, 12, 30)


def test_posting_dates_each_side_of_year_boundary() -> None:
    rows = [
        ("Beginning Balance", "$1,000.00"),
        ("Deposits and Additions", "300.00"),
        ("Ending Balance", "$1,300.00"),
    ]
    d = marker("start", "transaction detail", 320.0)
    d += phrase("TRANSACTION DETAIL", 39.0, 326.0) + col_header(332.0)
    d += balance_row("Beginning Balance", "$1,000.00", 344.0)
    d += tx("12/20", "Deposit", "100.00", "1,100.00", 356.0)
    d += tx("01/05", "Deposit", "200.00", "1,300.00", 368.0)
    d += balance_row("Ending Balance", "$1,300.00", 440.0)
    d += marker("end", "transaction detail", 450.0)
    st = parse_words(header(DECJAN) + summary(rows) + d + ignored())
    assert [t.date for t in st.accounts[0].transactions] == [date(2025, 12, 20), date(2026, 1, 5)]
    assert check_all(st) == []


def test_desc_date_exactly_60_days_moved() -> None:
    t = _t(_one_row(SEP, "09/30", "08/01 Card Purchase Store"))
    assert (t.date - date(2026, 8, 1)).days == 60
    assert t.description_date == date(2026, 8, 1)


def test_desc_date_61_days_stays_in_text() -> None:
    t = _t(_one_row(SEP, "09/30", "07/31 Card Purchase Store"))
    assert t.description_date is None
    assert t.description_lines == ("07/31 Card Purchase Store",)


def test_desc_date_after_posting_stays_in_text() -> None:
    t = _t(_one_row(OCT, "10/02", "10/05 Card Purchase Store"))
    assert t.description_date is None  # never 2025-10-05 (362 days earlier)
    assert t.description_lines == ("10/05 Card Purchase Store",)


def test_desc_date_after_posting_never_future() -> None:
    t = _t(_one_row(OCT, "10/02", "10/05 Card Purchase Store"))
    assert t.description_date is None or t.description_date <= t.date


def test_desc_leap_day_moved() -> None:
    t = _t(_one_row("March 1, 2028 through March 31, 2028", "03/05", "02/29 Card Store"))
    assert t.description_date == date(2028, 2, 29)


def test_desc_leap_day_non_leap_never_crashes() -> None:
    words = _one_row("March 1, 2027 through March 31, 2027", "03/05", "02/29 Card Store")
    try:
        t = _t(words)
    except ParseError:
        return  # exit 3 is acceptable
    assert t.description_date is None and t.description_lines == ("02/29 Card Store",)


def test_description_lines_verbatim_after_move() -> None:
    t = _t(_one_row(SEP, "09/10", "09/08 Card Purchase Store"))
    assert t.description_lines == ("09/08 Card Purchase Store",)


def _doc_of(words: list[Word]) -> dict:  # type: ignore[type-arg]
    return build_document(parse_words(words), source_sha256="0" * 64, pages=1)


def test_transaction_id_deterministic_and_excludes_moved_date() -> None:
    a = _doc_of(_one_row(SEP, "09/10", "09/08 Card Purchase Store"))
    b = _doc_of(_one_row(SEP, "09/10", "09/08 Card Purchase Store"))
    c = _doc_of(_one_row(SEP, "09/10", "09/07 Card Purchase Store"))
    ta, tb, tc = (d["accounts"][0]["transactions"][0]["transaction_id"] for d in (a, b, c))
    assert ta == tb
    assert ta == tc  # description (and so the id) excludes the moved date


# ------------------------------------------------------- 193e0de: business layout too
def _biz_t(mmdd: str, desc: str, period: str = SEP):  # type: ignore[no-untyped-def]
    words = header(period) + biz._one_section(biz.tx(mmdd, desc, "-1.00", 322.0))[len(header()) :]
    st = chase_business.parse_words(words)
    return st.accounts[0].transactions[0], st


def test_business_desc_date_moved_out_of_description() -> None:
    t, st = _biz_t("09/10", "09/08 Card Purchase Store")
    d = build_document(st, source_sha256="0" * 64, pages=1)
    assert t.description_date == date(2026, 9, 8)
    assert d["accounts"][0]["transactions"][0]["description"] == "Card Purchase Store"


def test_business_desc_date_61_days_stays() -> None:
    t, _ = _biz_t("09/30", "07/31 Card Purchase Store")
    assert t.description_date is None


def test_business_desc_non_date_untouched() -> None:
    t, _ = _biz_t("09/10", "1099 Payment")
    assert t.description_date is None and t.description_lines == ("1099 Payment",)


def test_business_layout_is_unverified() -> None:
    # spec section 8 registry is src/bankstmt/verified.py (cli._UNVERIFIED_LAYOUTS removed)
    from bankstmt.verified import is_verified

    assert not is_verified(chase_business.LAYOUT_ID)


def test_consumer_summary_keys_own_constant() -> None:
    assert (
        chase_consumer.CHASE_CONSUMER_SUMMARY_KEYS is not chase_business.CHASE_BUSINESS_SUMMARY_KEYS
    )


# ------------------------------------------------ 9. same-day duplicate transactions
def _dups() -> list[Word]:
    rows = [
        ("Beginning Balance", "$1,000.00"),
        ("Electronic Withdrawals", "-20.00"),
        ("Ending Balance", "$980.00"),
    ]
    d = marker("start", "transaction detail", 320.0)
    d += phrase("TRANSACTION DETAIL", 39.0, 326.0) + col_header(332.0)
    d += balance_row("Beginning Balance", "$1,000.00", 344.0)
    d += tx("09/10", "Coffee Shop", "-10.00", "990.00", 356.0)
    d += tx("09/10", "Coffee Shop", "-10.00", "980.00", 368.0)
    d += balance_row("Ending Balance", "$980.00", 440.0)
    d += marker("end", "transaction detail", 450.0)
    return header(SEP) + summary(rows) + d + ignored()


def test_same_day_duplicates_distinct_ids_and_oracle_pairs_each_once() -> None:
    d = _doc_of(_dups())
    a = d["accounts"][0]
    ids = [t["transaction_id"] for t in a["transactions"]]
    assert len(set(ids)) == 2
    two = Oracle((OracleRow(date(2026, 9, 10), Decimal("-10.00"), "COFFEE SHOP"),) * 2, ("4321",))
    assert compare(a, two) == []
    one = Oracle((two.rows[0],), ("4321",))
    assert compare(a, one) != []
    three = Oracle(two.rows * 1 + (two.rows[0],), ("4321",))
    assert compare(a, three) != []


def test_oracle_out_of_window_rows_ignored() -> None:
    a = _doc_of(_dups())["accounts"][0]
    out = OracleRow(date(2026, 8, 31), Decimal("-10.00"), "Coffee Shop")
    rows = (OracleRow(date(2026, 9, 10), Decimal("-10.00"), "Coffee Shop"),) * 2 + (out,)
    assert compare(a, Oracle(rows, ("4321",))) == []
    assert compare(a, Oracle(rows, ("9999",))) != []


def test_marker_digits_stripped_routes_to_ignored_but_amount_still_exits_3() -> None:
    # M3 note: marker names drop non-letters ("dre2" -> "dre"); safe only because
    # any amount in an ignored block is a ParseError.
    extra = marker("start", "dre2", 600.0) + phrase("Fee 5.00", 40.0, 606.0)
    extra += marker("end", "dre2", 620.0)
    assert _err(doc() + extra).reason == "amount in ignored section"
