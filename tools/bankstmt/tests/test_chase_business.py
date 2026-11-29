"""Chase business checking parser tests. Synthetic coordinate words only."""

from __future__ import annotations

import re
from datetime import date
from decimal import Decimal

import pytest

from bankstmt.model import Account, Period, Summary, section_name
from bankstmt.parsers.chase_business import (
    CHASE_BUSINESS_SUMMARY_KEYS,
    PRODUCT,
    ParseError,
    furniture_kind,
    infer_year,
    parse_amount,
    parse_words,
    section_key,
    split_marker,
)
from bankstmt.words import Word, group_lines
from tests.synth import phrase, w

DATE_X, DESC_X, AMT_X = 36.0, 86.0, 504.0


def amt(text: str, top: float, page: int = 0) -> Word:
    # Right-aligned at the AMOUNT header's right edge (x1 = 535).
    return w(text, 535.0 - 5.0 * len(text), top, page)


def header(
    period: str = "September 1, 2026 through September 30, 2026", page: int = 0
) -> list[Word]:
    words = phrase(period, 350.0, 47.0, page)
    words += [w("Account", 362.0, 60.0, page), w("Number:", 400.0, 60.0, page)]
    words.append(w("000987654321", 436.0, 69.0, page))
    return words


def marker(kind: str, name: str, top: float, page: int = 0) -> list[Word]:
    first, *rest = name.split()
    out = [w(f"*{kind}*{first}", 31.0, top, page, width=4.0)]
    x = 37.0
    for tok in rest:
        out.append(w(tok, x, top, page, width=2.0))
        x += 2.0
    return out


def col_header(top: float, page: int = 0, desc_x: float = DESC_X) -> list[Word]:
    return [
        w("DATE", DATE_X, top, page),
        w("DESCRIPTION", desc_x, top, page),
        w("AMOUNT", AMT_X, top, page),
    ]


def tx(mmdd: str, desc: str, amount: str, top: float, page: int = 0) -> list[Word]:
    return [w(mmdd, DATE_X, top, page), *phrase(desc, DESC_X, top, page), amt(amount, top, page)]


def summary(top: float = 275.0) -> list[Word]:
    words = marker("start", "summary", top)
    words += phrase("Beginning Balance", 39.0, top + 12) + [amt("$1,000.00", top + 12)]
    words += phrase("Deposits and Additions", 39.0, top + 24) + [
        w("2", 253, top + 24),
        amt("300.00", top + 24),
    ]
    words += phrase("Electronic Withdrawals", 39.0, top + 36) + [
        w("1", 253, top + 36),
        amt("-50.25", top + 36),
    ]
    words += phrase("Ending Balance", 39.0, top + 48) + [
        w("3", 253, top + 48),
        amt("$1,249.75", top + 48),
    ]
    return words + marker("end", "summary", top + 60)


def deposits(top: float = 400.0) -> list[Word]:
    words = marker("start", "deposits and additions", top)
    words += phrase("DEPOSITS AND ADDITIONS", 36.0, top + 20)
    words += col_header(top + 36)
    words += tx("09/02", "Remote Online Deposit", "100.00", top + 48)
    words += phrase("wrapped line one", DESC_X, top + 57)
    words += phrase("wrapped line two", DESC_X, top + 66)
    words += tx("09/15", "Book Transfer Credit", "200.00", top + 78)
    words += phrase("Total Deposits and Additions", 36.0, top + 92) + [amt("$300.00", top + 92)]
    return words + marker("end", "deposits and additions", top + 96)


def withdrawals_two_pages() -> list[Word]:
    words = marker("start", "electronic withdrawal", 600.0)
    words += phrase("ELECTRONIC WITHDRAWALS", 33.0, 620.0)
    words += col_header(636.0, desc_x=71.0)
    words += [w("09/29", DATE_X, 650.0), w("09/28", 70.0, 650.0)]
    words += phrase("Online Payment To Vendor", 96.0, 650.0) + [amt("50.25", 650.0)]
    # page footer far below the last row
    words += phrase("Page 1 of 2", 465.0, 763.0)
    # page 2: repeated page header, repeated section title + column header
    words += header(page=1)
    words += phrase("ELECTRONIC WITHDRAWALS (continued)", 33.0, 110.0, 1)
    words += col_header(127.0, 1, desc_x=71.0)
    words += [w("09/30", DATE_X, 139.0, 1), w("09/30", 70.0, 139.0, 1)]
    words += phrase("Card Payment", 96.0, 139.0, 1) + [amt("1,000.00", 139.0, 1)]
    words += phrase("ref 12345", 70.0, 149.0, 1)
    words += phrase("Total Electronic Withdrawals", 35.0, 187.0, 1) + [amt("$1,050.25", 187.0, 1)]
    words += marker("end", "electronic withdrawal", 191.0, 1)
    # daily balances; last row printed at nearly the marker's baseline
    words += marker("start", "daily ending balance", 195.0, 1)
    words += phrase("DAILY ENDING BALANCE", 33.0, 216.0, 1)
    words += [w("DATE", 33.0, 232.0, 1), w("AMOUNT", 273.0, 232.0, 1)]
    words += [w("09/02", 33.6, 245.0, 1), w("1,100.00", 259.0, 245.0, 1)]
    words += marker("end", "daily ending balance", 282.7, 1)
    words += [w("09/30", 33.6, 282.1, 1), w("-1.00", 264.0, 282.1, 1)]
    return words


def statement_words() -> list[Word]:
    return header() + summary() + deposits() + withdrawals_two_pages()


def test_full_statement() -> None:
    (st,) = parse_words(statement_words()).accounts
    assert st.account == Account(
        product="Chase Business Checking",
        kind="deposit",
        account_key="4321",
        number_last4="4321",
    )
    assert st.period == Period(date(2026, 9, 1), date(2026, 9, 30))
    assert st.summary.beginning_balance == Decimal("1000.00")
    assert st.summary.ending_balance == Decimal("1249.75")
    assert [(s.title, s.count, s.direction) for s in st.summary.lines][0] == (
        "Deposits and Additions",
        2,
        "credit",
    )
    assert all(s.amount >= 0 for s in st.summary.lines)
    dep, wd = st.sections
    assert dep.direction == "credit" and dep.title == "DEPOSITS AND ADDITIONS"
    assert [(t.name, t.printed_total, t.count) for t in st.summary.sections] == [
        ("deposits_and_additions", Decimal("300.00"), 2),
        ("electronic_withdrawals", Decimal("1050.25"), 2),
    ]
    dep_rows, wd_rows = st.rows(dep), st.rows(wd)
    assert st.transactions == dep_rows + wd_rows
    assert {r.direction for r in dep_rows} == {"credit"}
    assert {r.direction for r in wd_rows} == {"debit"}
    assert {r.section for r in wd_rows} == {"electronic_withdrawals"}
    assert dep.name == "deposits_and_additions"
    assert [s.name for s in st.summary.lines] == [dep.name, wd.name]
    assert st.summary.ending_count == 3
    assert [r.amount for r in dep_rows] == [Decimal("100.00"), Decimal("200.00")]
    assert dep_rows[0].description_lines == (
        "Remote Online Deposit",
        "wrapped line one",
        "wrapped line two",
    )
    assert dep_rows[0].date == date(2026, 9, 2)
    assert dep_rows[0].description_date is None
    assert wd.direction == "debit" and wd.title == "ELECTRONIC WITHDRAWALS"
    assert [r.date for r in wd_rows] == [date(2026, 9, 29), date(2026, 9, 30)]
    assert [r.description_date for r in wd_rows] == [date(2026, 9, 28), date(2026, 9, 30)]
    # page footer and repeated page-2 header are not in any description
    assert wd_rows[0].description_lines == ("09/28 Online Payment To Vendor",)
    assert wd_rows[1].description_lines == ("09/30 Card Payment", "ref 12345")
    assert wd_rows[1].amount == Decimal("1000.00")
    assert [(d.date, d.balance) for d in st.daily_balances or ()] == [
        (date(2026, 9, 2), Decimal("1100.00")),
        (date(2026, 9, 30), Decimal("-1.00")),
    ]


def test_year_boundary_period() -> None:
    period = "December 15, 2026 through January 14, 2027"
    words = header(period) + marker("start", "deposits and additions", 300.0)
    words += col_header(310.0)
    words += [
        w("12/31", DATE_X, 322.0),
        w("12/30", DESC_X, 322.0),
        w("Payee", DESC_X + 30.0, 322.0),
        amt("1.00", 322.0),
    ]
    words += [
        w("01/02", DATE_X, 334.0),
        w("12/31", DESC_X, 334.0),
        w("Payee", DESC_X + 30.0, 334.0),
        amt("2.00", 334.0),
    ]
    words += marker("end", "deposits and additions", 340.0)
    (acct,) = parse_words(words).accounts
    (sec,) = acct.sections
    assert [r.date for r in acct.transactions] == [date(2026, 12, 31), date(2027, 1, 2)]
    assert [r.description_date for r in acct.transactions] == [
        date(2026, 12, 30),
        date(2026, 12, 31),
    ]
    assert acct.summary.sections[0].printed_total is None
    assert acct.summary.sections[0].count == 2


def test_dec_jan_rows_get_start_and_end_years() -> None:
    """Dec->Jan period: 12/xx -> start year, 01/xx -> end year, desc date rolls back."""
    period = "December 15, 2026 through January 14, 2027"
    words = header(period) + marker("start", "electronic withdrawal", 300.0)
    words += col_header(310.0, desc_x=71.0)
    words += [
        w("12/20", DATE_X, 322.0),
        w("12/19", 71.0, 322.0),
        w("Payee", 71.0 + 30.0, 322.0),
        amt("3.00", 322.0),
    ]
    words += [
        w("01/05", DATE_X, 334.0),
        w("01/04", 71.0, 334.0),
        w("Payee", 71.0 + 30.0, 334.0),
        amt("4.00", 334.0),
    ]
    # posted in January, transaction dated in December (crosses the year boundary)
    words += [
        w("01/02", DATE_X, 346.0),
        w("12/30", 71.0, 346.0),
        w("Payee", 71.0 + 30.0, 346.0),
        amt("5.00", 346.0),
    ]
    words += marker("end", "electronic withdrawal", 352.0)
    (acct,) = parse_words(words).accounts
    assert acct.period == Period(date(2026, 12, 15), date(2027, 1, 14))
    assert [(r.date, r.description_date) for r in acct.transactions] == [
        (date(2026, 12, 20), date(2026, 12, 19)),
        (date(2027, 1, 5), date(2027, 1, 4)),
        (date(2027, 1, 2), date(2026, 12, 30)),
    ]
    assert {r.direction for r in acct.transactions} == {"debit"}
    assert [r.amount for r in acct.transactions] == [
        Decimal("3.00"),
        Decimal("4.00"),
        Decimal("5.00"),
    ]


def test_description_date_before_period_rolls_back_a_year() -> None:
    period = "January 1, 2027 through January 31, 2027"
    words = header(period) + marker("start", "fees", 300.0) + col_header(310.0)
    words += [
        w("01/03", DATE_X, 322.0),
        w("12/30", DESC_X, 322.0),
        w("Payee", DESC_X + 30.0, 322.0),
        amt("5.00", 322.0),
    ]
    words += marker("end", "fees", 330.0)
    (acct,) = parse_words(words).accounts
    assert acct.transactions[0].description_date == date(2026, 12, 30)


def test_account_number_on_same_line() -> None:
    words = phrase("June 1, 2026 through June 30, 2026", 350.0, 47.0)
    words += [w("Account", 40.0, 60.0), w("Number:", 80.0, 60.0), w("5550001234", 130.0, 60.0)]
    (acct,) = parse_words(words).accounts
    assert acct.account.number_last4 == "1234" and acct.account.account_key == "1234"


def _err(words: list[Word]) -> ParseError:
    with pytest.raises(ParseError) as exc:
        parse_words(words)
    return exc.value


def _one_section(rows: list[Word]) -> list[Word]:
    return (
        header()
        + marker("start", "other withdrawals", 300.0)
        + col_header(310.0)
        + rows
        + marker("end", "other withdrawals", 400.0)
    )


def test_error_row_without_amount() -> None:
    e = _err(_one_section([w("09/02", DATE_X, 322.0), *phrase("Secret Payee", DESC_X, 322.0)]))
    assert (e.section, e.line_index) == ("other withdrawals", 1)
    assert "Secret" not in str(e)
    assert str(e) == "other withdrawals: line 1: transaction row without amount"


def test_error_amount_without_date() -> None:
    e = _err(_one_section([*phrase("Stray", DESC_X, 322.0), amt("9.99", 322.0)]))
    assert e.reason == "amount without transaction date" and "9.99" not in str(e)


def test_error_date_outside_period() -> None:
    e = _err(_one_section(tx("10/05", "Late", "1.00", 322.0)))
    assert e.reason == "posting date outside statement period"


def test_error_total_without_amount() -> None:
    e = _err(_one_section(phrase("Total Other Withdrawals", DATE_X, 322.0)))
    assert e.reason == "total line without amount"


def test_error_missing_column_header() -> None:
    words = header() + marker("start", "fees", 300.0) + marker("end", "fees", 320.0)
    assert _err(words).reason == "column header not found"


@pytest.mark.parametrize(
    ("words_fn", "reason"),
    [
        (lambda: header() + marker("start", "fees", 300.0), "section not closed"),
        (lambda: header() + marker("end", "fees", 300.0), "section end without start"),
        (
            lambda: header() + marker("start", "fees", 300.0) + marker("start", "summary", 320.0),
            "nested section start",
        ),
        (lambda: phrase("no period here", 40.0, 40.0), "statement period not found"),
        (
            lambda: phrase("May 1, 2026 through May 31, 2026", 40.0, 40.0),
            "account number label not found",
        ),
        (
            lambda: (
                phrase("May 1, 2026 through May 31, 2026", 40.0, 40.0)
                + [w("Account", 40.0, 60.0), w("Number:", 80.0, 60.0)]
            ),
            "account number not found near label",
        ),
    ],
)
def test_structural_errors(words_fn: object, reason: str) -> None:
    assert callable(words_fn)
    assert _err(words_fn()).reason == reason


def test_error_daily_date_without_amount() -> None:
    words = header() + marker("start", "daily ending balance", 300.0)
    words += [w("09/02", 33.0, 312.0), w("n/a", 260.0, 312.0)]
    words += marker("end", "daily ending balance", 330.0)
    e = _err(words)
    assert (e.section, e.line_index, e.reason) == (
        "daily ending balance",
        0,
        "daily balance date without amount",
    )


def test_unknown_sections_ignored_and_truncated_marker_names() -> None:
    words = header() + marker("start", "post summary message", 300.0)
    words += phrase("free text 12/01 9.99", 35.0, 312.0)
    words += marker("end", "pos", 320.0)
    (acct,) = parse_words(words).accounts
    assert acct.sections == () and acct.transactions == ()
    assert section_key("daily ending") == "daily ending balance"
    assert section_key("electronic") == "electronic withdrawal"
    assert section_key("summary") == "summary"
    assert section_key("post summary") is None


def test_split_marker_keeps_merged_row() -> None:
    (line,) = group_lines(marker("end", "daily ending balance", 50.6) + [w("09/30", 33.6, 50.0)])
    mk, content = split_marker(line)
    assert mk == ("end", "daily ending balance")
    assert content is not None and [x.text for x in content.words] == ["09/30"]


def test_helpers() -> None:
    assert parse_amount("$1,234.56") == Decimal("1234.56")
    assert parse_amount("-12.00") == Decimal("-12.00")
    assert parse_amount("12.00-") == Decimal("-12.00")
    assert parse_amount("12.0") is None and parse_amount("abc") is None
    assert infer_year(1, 5, date(2026, 12, 20), date(2027, 1, 19)) == date(2027, 1, 5)
    assert infer_year(12, 25, date(2026, 12, 20), date(2027, 1, 19)) == date(2026, 12, 25)


def test_product_read_from_summary_block() -> None:
    words = header() + marker("start", "summary", 275.0)
    words += phrase("Example Business Plus Checking", 203.0, 285.0)
    words += phrase("CHECKING SUMMARY", 40.0, 296.0)
    words += phrase("Beginning Balance", 39.0, 321.0) + [amt("$1.00", 321.0)]
    words += marker("end", "summary", 330.0)
    (acct,) = parse_words(words).accounts
    assert acct.account.product == "Example Business Plus Checking"


def test_product_falls_back_to_layout_name() -> None:
    (acct,) = parse_words(statement_words()).accounts
    assert acct.account.product == PRODUCT == "Chase Business Checking"


def test_unknown_summary_row_is_an_error() -> None:
    words = header() + marker("start", "summary", 275.0)
    words += phrase("Beginning Balance", 39.0, 287.0) + [amt("$1.00", 287.0)]
    words += phrase("Mystery Credits", 39.0, 299.0) + [w("1", 253, 299.0), amt("2.00", 299.0)]
    words += marker("end", "summary", 310.0)
    e = _err(words)
    assert (e.section, e.line_index, e.reason) == ("summary", 1, "unknown summary row")
    assert "Mystery" not in str(e)


def test_summary_keys_vocabulary() -> None:
    assert len(set(CHASE_BUSINESS_SUMMARY_KEYS)) == len(CHASE_BUSINESS_SUMMARY_KEYS)
    for key in CHASE_BUSINESS_SUMMARY_KEYS:
        assert re.fullmatch(r"[a-z]+(_[a-z]+)*", key)
    assert section_name("ATM & Debit Card Withdrawals") in CHASE_BUSINESS_SUMMARY_KEYS


@pytest.mark.parametrize(
    ("furniture", "kind"),
    [
        (lambda t: phrase("Page 2 of 3", 465.0, t), "page_number"),
        (
            lambda t: phrase("September 1, 2026 through September 30, 2026", 350.0, t),
            "statement_period",
        ),
        (lambda t: [w("Account", 362.0, t), w("Number:", 400.0, t)], "account_label"),
        (lambda t: [w("000987654321", 436.0, t)], "account_number"),
        (lambda t: phrase("JPMorgan Chase Bank, N.A.", 58.0, t), "bank_name"),
        (lambda t: phrase("OTHER WITHDRAWALS (continued)", 33.0, t), "continued_heading"),
    ],
)
def test_allowlisted_page_furniture_is_skipped(furniture: object, kind: str) -> None:
    assert callable(furniture)
    rows = tx("09/02", "First", "1.00", 322.0)
    rows += furniture(360.0)
    rows += tx("09/03", "Second", "2.00", 380.0)
    (acct,) = parse_words(_one_section(rows)).accounts
    assert [t.description_lines for t in acct.transactions] == [("First",), ("Second",)]
    (line,) = [ln for ln in group_lines(furniture(360.0))]
    assert furniture_kind(line, ("Other Withdrawals",)) == kind


def test_stray_line_in_section_is_an_error() -> None:
    rows = tx("09/02", "First", "1.00", 322.0)
    rows += phrase("Secret stray note", 36.0, 360.0)
    e = _err(_one_section(rows))
    assert (e.section, e.line_index) == ("other withdrawals", 2)
    assert e.reason == "unexpected line in transaction section"
    assert "Secret" not in str(e)


def test_stray_line_before_header_and_after_total_are_errors() -> None:
    before = header() + marker("start", "fees", 300.0)
    before += phrase("FEES", 36.0, 305.0) + phrase("stray text", 36.0, 308.0)
    before += col_header(320.0) + marker("end", "fees", 330.0)
    assert _err(before).reason == "unexpected line before column header"
    after = _one_section(
        phrase("Total Other Withdrawals", DATE_X, 322.0)
        + [amt("$0.00", 322.0)]
        + phrase("stray text", 36.0, 340.0)
    )
    assert _err(after).reason == "unexpected line after total"


def test_digits_line_left_of_midline_is_not_furniture() -> None:
    rows = tx("09/02", "First", "1.00", 322.0) + [w("123456789", 40.0, 380.0)]
    assert _err(_one_section(rows)).reason == "unexpected line in transaction section"


def _summary_rows(*rows: tuple[str, str, str]) -> list[Word]:
    """header + a summary block of (label, count, amount) rows; count may be ""."""
    words = header() + marker("start", "summary", 275.0)
    for i, (label, count, amount) in enumerate(rows):
        top = 287.0 + 12 * i
        words += phrase(label, 39.0, top) + ([w(count, 253, top)] if count else [])
        words += [amt(amount, top)]
    return words + marker("end", "summary", 287.0 + 12 * len(rows))


def _summary_of(*rows: tuple[str, str, str]) -> Summary:
    (acct,) = parse_words(_summary_rows(*rows)).accounts
    return acct.summary


def test_deposit_row_with_minus_is_an_error() -> None:
    e = _err(
        _summary_rows(("Beginning Balance", "", "$1.00"), ("Deposits and Additions", "1", "-5.00"))
    )
    assert (e.section, e.line_index) == ("summary", 1)
    assert e.reason == "credit summary row printed negative"


@pytest.mark.parametrize(
    "label",
    [
        "Checks Paid",
        "ATM & Debit Card Withdrawals",
        "Electronic Withdrawals",
        "Other Withdrawals",
        "Fees",
    ],
)
def test_withdrawal_row_without_minus_is_an_error(label: str) -> None:
    e = _err(_summary_rows(("Beginning Balance", "", "$1.00"), (label, "1", "5.00")))
    assert (e.section, e.line_index) == ("summary", 1)
    assert e.reason == "debit summary row printed without minus"


@pytest.mark.parametrize("printed", ["0.00", "$0.00", "-0.00"])
def test_zero_withdrawal_accepted(printed: str) -> None:
    (line,) = _summary_of(("Fees", "0", printed)).lines
    assert (line.name, line.amount, line.direction) == ("fees", Decimal("0.00"), "debit")


def test_deposit_minus_zero_accepted_as_zero() -> None:
    (line,) = _summary_of(("Deposits and Additions", "0", "-0.00")).lines
    assert (line.amount, line.direction) == (Decimal("0.00"), "credit")


def test_withdrawal_stored_absolute_with_debit_direction() -> None:
    (line,) = _summary_of(("Electronic Withdrawals", "2", "-12.34")).lines
    assert (line.amount, line.direction) == (Decimal("12.34"), "debit")


def test_negative_balances_keep_sign() -> None:
    s = _summary_of(
        ("Beginning Balance", "", "-$10.00"),
        ("Ending Balance", "0", "-$10.00"),
        ("Lowest Daily Balance", "", "-$25.00"),
    )
    assert s.beginning_balance == s.ending_balance == Decimal("-10.00")
    assert s.lowest_daily_balance == Decimal("-25.00")


def test_summary_row_with_unaccepted_amount_is_an_error() -> None:
    e = _err(_summary_rows(("Beginning Balance", "", "$1.00"), ("Fees", "1", "(15.00)")))
    assert (e.section, e.line_index, e.reason) == ("summary", 1, "unexpected line in summary")


def test_summary_stray_line_after_heading_is_an_error() -> None:
    words = header() + marker("start", "summary", 275.0)
    words += phrase("Example Checking", 203.0, 280.0) + phrase("CHECKING SUMMARY", 40.0, 292.0)
    words += phrase("INSTANCES AMOUNT", 219.0, 304.0)
    words += phrase("Beginning Balance", 39.0, 316.0) + [amt("$1.00", 316.0)]
    words += phrase("note", 39.0, 328.0) + marker("end", "summary", 340.0)
    e = _err(words)
    assert (e.section, e.line_index, e.reason) == ("summary", 4, "unexpected line in summary")


def test_double_minus_amount_rejected() -> None:
    assert parse_amount("-12.00-") is None
