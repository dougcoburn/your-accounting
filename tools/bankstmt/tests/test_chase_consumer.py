"""Chase Total Checking (consumer) parser and reconciler, synthetic data only."""

from __future__ import annotations

from datetime import date
from decimal import Decimal

import pytest

import bankstmt.cli as cli
from bankstmt.output import build_document, load_statement
from bankstmt.parsers.chase_business import ParseError
from bankstmt.parsers.chase_consumer import LAYOUT_ID, parse_words
from bankstmt.reconcile import (
    LOWEST_BALANCE,
    RUNNING_BALANCE,
    SUMMARY_MISSING,
    SUMMARY_TOTAL,
    TRANSACTION_SUM,
    check_all,
)
from bankstmt.schema import schema_errors
from bankstmt.words import Word, group_lines
from tests.synth import phrase, w
from tests.test_chase_business import header, marker

PERIOD = "September 1, 2026 through September 30, 2026"
DETAIL = "transaction detail"


def right(text: str, x1: float, top: float, page: int = 0) -> Word:
    return w(text, x1 - 5.0 * len(text), top, page)


def summary(
    rows: list[tuple[str, str]] | None = None, top: float = 200.0, extra: list[Word] | None = None
) -> list[Word]:
    rows = rows or [
        ("Beginning Balance", "$1,000.00"),
        ("Deposits and Additions", "300.00"),
        ("Electronic Withdrawals", "-50.25"),
        ("Ending Balance", "$1,249.75"),
    ]
    out = marker("start", "summary", top)
    out += phrase("Chase Total Checking", 203.0, top + 6)
    out += phrase("CHECKING SUMMARY", 39.0, top + 12)
    out += [right("AMOUNT", 377.0, top + 18)]
    for i, (label, value) in enumerate(rows):
        out += phrase(label, 39.0, top + 30 + 12 * i) + [right(value, 377.0, top + 30 + 12 * i)]
    out += extra or []
    return out + marker("end", "summary", top + 90)


def col_header(top: float, page: int = 0) -> list[Word]:
    return [
        w("DATE", 38.0, top, page),
        w("DESCRIPTION", 80.0, top, page),
        right("AMOUNT", 463.0, top, page),
        right("BALANCE", 535.0, top, page),
    ]


def balance_row(label: str, value: str, top: float, page: int = 0) -> list[Word]:
    return phrase(label, 87.0, top, page) + [right(value, 535.0, top, page)]


def tx(mmdd: str, desc: str, amount: str, balance: str, top: float, page: int = 0) -> list[Word]:
    return [
        w(mmdd, 36.0, top, page),
        *phrase(desc, 80.0, top, page),
        right(amount, 463.0, top, page),
        right(balance, 535.0, top, page),
    ]


def detail(body: list[Word] | None = None, top: float = 320.0) -> list[Word]:
    if body is None:
        body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", top + 36) + tx(
            "09/10", "09/08 Card Purchase Store", "-50.25", "1,249.75", top + 48
        )
    out = marker("start", DETAIL, top)
    out += phrase("TRANSACTION DETAIL", 39.0, top + 6)
    out += col_header(top + 12)
    out += balance_row("Beginning Balance", "$1,000.00", top + 24)
    out += body
    out += balance_row("Ending Balance", "$1,249.75", top + 120)
    return out + marker("end", DETAIL, top + 130)


def ignored(lines: list[str] | None = None, top: float = 470.0) -> list[Word]:
    out = marker("start", "post transaction detail", top)
    for i, t in enumerate(lines or ["Thank you for banking with us"]):
        out += phrase(t, 40.0, top + 6 + 12 * i)
    return out + marker("end", "post transaction detail", top + 60)


def doc(**kw: list[Word]) -> list[Word]:
    return (
        kw.get("header", header(PERIOD))
        + kw.get("summary", summary())
        + kw.get("detail", detail())
        + kw.get("ignored", ignored())
    )


def _err(words: list[Word]) -> ParseError:
    with pytest.raises(ParseError) as exc:
        parse_words(words)
    return exc.value


# --------------------------------------------------------------------------- happy path


def test_parses_rows_with_direction_from_sign_and_running_balance() -> None:
    stmt = parse_words(doc())
    assert stmt.layout == LAYOUT_ID
    assert stmt.ignored_sections == ("post transaction detail",)
    acct = stmt.accounts[0]
    assert acct.account.product == "Chase Total Checking"
    assert acct.account.number_last4 == "4321"
    t0, t1 = acct.transactions
    assert (t0.direction, t0.amount, t0.running_balance) == (
        "credit",
        Decimal("300.00"),
        Decimal("1300.00"),
    )
    assert (t1.direction, t1.amount) == ("debit", Decimal("50.25"))
    # The description date moves to description_date; the text starts with the payee.
    # description_lines stay verbatim; the JSON description drops the moved date.
    assert t1.description_lines == ("09/08 Card Purchase Store",)
    assert t1.description_date == date(2026, 9, 8)
    d = build_document(stmt, source_sha256="0" * 64, pages=1)
    assert d["accounts"][0]["transactions"][1]["description"] == "Card Purchase Store"
    assert {x.name for x in acct.summary.lines} == {
        "deposits_and_additions",
        "electronic_withdrawals",
    }
    assert all(x.count is None for x in acct.summary.lines)
    (sec,) = acct.summary.sections
    assert (sec.name, sec.count, sec.printed_total) == ("transaction_detail", 2, None)
    assert check_all(stmt) == []


def test_json_round_trip_is_schema_valid_and_reconciles() -> None:
    stmt = parse_words(doc())
    d = build_document(stmt, source_sha256="0" * 64, pages=1)
    assert schema_errors(d) == []
    assert check_all(load_statement(d)) == []


def test_negative_zero_amount_is_zero() -> None:
    body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", 356.0)
    body += tx("09/04", "Adjustment", "-0.00", "1,300.00", 362.0)
    body += tx("09/10", "Card Purchase Store", "-50.25", "1,249.75", 368.0)
    t = parse_words(doc(detail=detail(body))).accounts[0].transactions[1]
    assert t.amount == Decimal("0.00") and not t.amount.is_signed()


def test_wrapped_description_line_is_joined() -> None:
    body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", 356.0)
    body += phrase("PPD ID 12", 80.0, 366.0)
    body += tx("09/10", "Card Purchase Store", "-50.25", "1,249.75", 380.0)
    t = parse_words(doc(detail=detail(body))).accounts[0].transactions[0]
    assert t.description_lines == ("Payroll Acme Co", "PPD ID 12")


def test_exact_continued_heading_is_furniture() -> None:
    body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", 356.0)
    body += phrase("TRANSACTION DETAIL (continued)", 39.0, 380.0)
    body += tx("09/10", "Card Purchase Store", "-50.25", "1,249.75", 400.0)
    assert len(parse_words(doc(detail=detail(body))).accounts[0].transactions) == 2


# --------------------------------------------------------------------------- parse errors


def test_unknown_line_in_detail_reports_section_and_index_only() -> None:
    body = tx("09/03", "Payroll Acme Co", "300.00", "1,300.00", 356.0)
    body += phrase("Something Else", 39.0, 380.0)
    e = _err(doc(detail=detail(body)))
    assert (e.section, e.line_index, e.reason) == (
        DETAIL,
        4,
        "unexpected line in transaction section",
    )
    assert "Something" not in str(e)


def test_continued_heading_must_be_exact_title() -> None:
    body = phrase("OTHER DETAIL (continued)", 39.0, 380.0)
    assert _err(doc(detail=detail(body))).reason == "unexpected line in transaction section"


def test_unknown_section_marker_is_parse_error() -> None:
    extra = marker("start", "mystery block", 600.0) + phrase("text", 40.0, 606.0)
    extra += marker("end", "mystery block", 612.0)
    e = _err(doc() + extra)
    assert (e.section, e.reason) == ("sections", "unknown section")


def test_amount_in_ignored_section_is_parse_error() -> None:
    e = _err(doc(ignored=ignored(["Fee is 5.00 per month"])))
    assert (e.section, e.line_index, e.reason) == (
        "post transaction detail",
        0,
        "amount in ignored section",
    )


def test_detail_beginning_conflicting_with_summary() -> None:
    rows = [
        ("Beginning Balance", "$999.00"),
        ("Deposits and Additions", "300.00"),
        ("Electronic Withdrawals", "-50.25"),
        ("Ending Balance", "$1,249.75"),
    ]
    assert _err(doc(summary=summary(rows))).reason == "conflicting beginning balance"


def test_unknown_summary_key_is_parse_error() -> None:
    extra = phrase("Bonus Interest", 39.0, 280.0) + [right("1.00", 377.0, 280.0)]
    assert _err(doc(summary=summary(extra=extra))).reason == "unknown summary row"


def test_summary_sign_mismatch_is_parse_error() -> None:
    rows = [
        ("Beginning Balance", "$1,000.00"),
        ("Deposits and Additions", "300.00"),
        ("Electronic Withdrawals", "50.25"),
        ("Ending Balance", "$1,249.75"),
    ]
    assert _err(doc(summary=summary(rows))).reason == "debit summary row printed without minus"


def test_duplicate_summary_key_is_parse_error() -> None:
    extra = phrase("Deposits and Additions", 39.0, 280.0) + [right("1.00", 377.0, 280.0)]
    assert _err(doc(summary=summary(extra=extra))).reason == "duplicate summary row"


def test_impossible_posting_date_is_parse_error() -> None:
    period = "February 1, 2027 through February 28, 2027"
    body = tx("02/29", "Payroll", "300.00", "1,300.00", 356.0)
    e = _err(doc(header=header(period), detail=detail(body)))
    assert e.reason == "invalid date"


def test_unfit_description_date_stays_in_text() -> None:
    period = "February 1, 2027 through February 28, 2027"
    body = tx("02/27", "02/29 Card", "300.00", "1,300.00", 356.0)
    t = parse_words(doc(header=header(period), detail=detail(body))).accounts[0].transactions[0]
    assert t.description_date is None and t.description_lines == ("02/29 Card",)


def test_row_missing_balance_column_is_parse_error() -> None:
    body = [w("09/03", 36.0, 356.0), *phrase("Payroll", 80.0, 356.0), right("300.00", 463.0, 356.0)]
    assert _err(doc(detail=detail(body))).reason == "transaction row without amount and balance"


def test_conflicting_period_header_is_parse_error() -> None:
    words = doc() + header("October 1, 2026 through October 31, 2026", page=1)
    assert _err(words).reason == "conflicting statement period"


def test_missing_detail_balance_rows_is_parse_error() -> None:
    words = marker("start", DETAIL, 320.0) + col_header(332.0) + marker("end", DETAIL, 400.0)
    e = _err(doc(detail=words))
    assert e.reason == "beginning or ending balance row not found"


# --------------------------------------------------------------------------- reconcile


def _checks(words: list[Word]) -> set[tuple[str, int]]:
    return {(f.check, f.index) for f in check_all(parse_words(words))}


def test_running_balance_break_fails() -> None:
    body = tx("09/03", "Payroll", "300.00", "1,301.00", 356.0)
    body += tx("09/10", "Card", "-50.25", "1,249.75", 368.0)
    assert (RUNNING_BALANCE, 0) in _checks(doc(detail=detail(body)))


def test_summary_total_mismatch_fails() -> None:
    body = tx("09/03", "Payroll", "200.00", "1,200.00", 356.0)
    body += tx("09/04", "Refund", "100.00", "1,300.00", 362.0)
    body += tx("09/10", "Card", "-25.25", "1,274.75", 368.0)
    body += tx("09/11", "Card", "-25.00", "1,249.75", 374.0)
    assert _checks(doc(detail=detail(body))) == set()
    rows = [
        ("Beginning Balance", "$1,000.00"),
        ("Deposits and Additions", "310.00"),
        ("Electronic Withdrawals", "-60.25"),
        ("Ending Balance", "$1,249.75"),
    ]
    got = _checks(doc(summary=summary(rows), detail=detail(body)))
    assert {(SUMMARY_TOTAL, 0), (SUMMARY_TOTAL, 1)} <= got


def test_debit_rows_without_debit_key_fail_summary_missing() -> None:
    rows = [
        ("Beginning Balance", "$1,000.00"),
        ("Deposits and Additions", "249.75"),
        ("Ending Balance", "$1,249.75"),
    ]
    assert (SUMMARY_MISSING, 1) in _checks(doc(summary=summary(rows)))


def test_nonzero_key_without_rows_fails_summary_missing() -> None:
    body = tx("09/03", "Payroll", "249.75", "1,249.75", 356.0)
    assert (SUMMARY_MISSING, 1) in _checks(doc(detail=detail(body)))


def test_beginning_plus_rows_must_equal_ending() -> None:
    body = tx("09/03", "Payroll", "300.00", "1,300.00", 356.0)
    assert (TRANSACTION_SUM, 0) in _checks(doc(detail=detail(body)))


@pytest.mark.parametrize(("printed", "ok"), [("$1,000.00", True), ("$999.00", False)])
def test_lowest_daily_balance_follows_min_rule(printed: str, ok: bool) -> None:
    extra = phrase("Lowest Daily Balance", 39.0, 280.0) + [right(printed, 377.0, 280.0)]
    got = _checks(doc(summary=summary(extra=extra)))
    assert ((LOWEST_BALANCE, 0) in got) is not ok


# --------------------------------------------------------------------------- CLI dispatch


def test_cli_dispatches_consumer_layout_with_warning(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    lines = group_lines(doc())
    monkeypatch.setattr(cli, "require_text_layer", lambda _p: None)
    monkeypatch.setattr(cli, "extract_lines", lambda _p: lines)
    monkeypatch.setattr(cli, "detect_layout", lambda _l: LAYOUT_ID)
    stmt = cli._parse_pdf("x.pdf", debug=False)
    assert not isinstance(stmt, int) and stmt.layout == LAYOUT_ID
    assert "warning: layout chase.consumer_checking" in capsys.readouterr().err


def test_section_direction_mixed_internal_only() -> None:
    stmt = parse_words(doc())
    assert stmt.accounts[0].sections[0].direction == "mixed"
    d = build_document(stmt, source_sha256="0" * 64, pages=1)
    assert "direction" not in d["accounts"][0]["summary"]["sections"][0]
    back = load_statement(d)
    assert back.accounts[0].sections[0].direction == "mixed"
    assert check_all(back) == []


def test_consumer_has_its_own_summary_key_constant() -> None:
    from bankstmt.output import summary_vocab
    from bankstmt.parsers import chase_business, chase_consumer

    assert chase_consumer.CHASE_CONSUMER_SUMMARY_KEYS is not (
        chase_business.CHASE_BUSINESS_SUMMARY_KEYS
    )
    assert summary_vocab(LAYOUT_ID) == chase_consumer.CHASE_CONSUMER_SUMMARY_KEYS
