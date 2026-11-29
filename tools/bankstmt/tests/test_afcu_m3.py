"""M3 AFCU: row extractor (rule #8), amounts, verify window + Debit/Credit CSV. Synthetic only."""

from __future__ import annotations

import datetime as dt
from decimal import Decimal
from typing import Any

import pytest

from bankstmt.parsers import afcu
from bankstmt.parsers.afcu_tokens import parse_amount
from bankstmt.parsers.chase_business import ParseError
from bankstmt.verify import OracleError, compare_report, read_csv
from bankstmt.words import Line, Word

DEP = afcu.HEADERS["Post Effective Transaction Account"]
# post, effective, description, amount, balance underline spans
SPANS = ((40.0, 70.0), (80.0, 110.0), (120.0, 300.0), (320.0, 370.0), (390.0, 440.0))
X = {
    "post_date": 45.0,
    "effective_date": 85.0,
    "description": 130.0,
    "amount": 330.0,
    "balance": 400.0,
}


def line(top: float, **cells: str) -> Line:
    words = tuple(
        Word(text, X[col], X[col] + 25.0, top, top + 8.0, 0) for col, text in cells.items()
    )
    return Line(0, top, tuple(sorted(words, key=lambda w: w.x0)))


def block(*lines: Line) -> afcu.RawBlock:
    b = afcu.RawBlock("Fake Checking", 0, (dt.date(2026, 3, 1), dt.date(2026, 3, 31)))
    b.columns, b.spans = DEP, SPANS
    b.row_lines = [(i, ln) for i, ln in enumerate(lines)]
    return b


def test_single_line_row() -> None:
    rows = afcu.extract_rows(
        block(
            line(
                0,
                post_date="03/02",
                effective_date="03/01",
                description="Fake",
                amount="5.00-",
                balance="95.00",
            )
        )
    )
    assert len(rows) == 1 and not rows[0].wrapped


def test_rule8_wrapped_row_takes_amounts_from_continuation() -> None:
    rows = afcu.extract_rows(
        block(
            line(0, post_date="03/02", effective_date="03/02", description="Fake"),
            line(10, description="More", amount="1.00", balance="101.00"),
        )
    )
    assert len(rows) == 1 and rows[0].wrapped and rows[0].description_lines == ["Fake", "More"]


def test_rule8_amounts_on_both_lines_exit3() -> None:
    with pytest.raises(ParseError):
        afcu.extract_rows(
            block(
                line(
                    0,
                    post_date="03/02",
                    effective_date="03/02",
                    description="A",
                    amount="1.00",
                    balance="1.00",
                ),
                line(10, description="B", amount="1.00", balance="2.00"),
            )
        )


def test_row_without_amount_exit3() -> None:
    with pytest.raises(ParseError):
        afcu.extract_rows(
            block(line(0, post_date="03/02", effective_date="03/02", description="A"))
        )


def test_word_outside_columns_exit3() -> None:
    bad = Line(0, 0, (Word("x", 600.0, 610.0, 0, 8, 0),))
    with pytest.raises(ParseError):
        afcu.extract_rows(block(bad))


@pytest.mark.parametrize(
    ("text", "value"), [(".00", "0.00"), (".57", "0.57"), ("1,234.50-", "-1234.50")]
)
def test_amounts(text: str, value: str) -> None:
    assert parse_amount(text) == Decimal(value)


@pytest.mark.parametrize("text", [".5", "1.5", "12,34.00", "1.00--", "-1.00"])
def test_bad_amounts(text: str) -> None:
    assert parse_amount(text) is None


def test_summary_key_constants() -> None:
    assert "principal_paid" in afcu.AFCU_LOAN_SUMMARY_KEYS
    assert "dividends_ytd" in afcu.AFCU_DEPOSIT_SUMMARY_KEYS
    assert "purchases" in afcu.AFCU_CARD_SUMMARY_KEYS


CSV = (
    "Account Number,Post Date,Check,Description,Debit,Credit,Status,Balance,Classification\n"
    "X0001,3/2/2026,,FAKE STORE,5.00,,Posted,95.00,x\n"
    "X0001,3/5/2026,,FAKE PAY,,10.00,Posted,105.00,x\n"
    "X0001,3/6/2026,,FAKE PEND,1.00,,Pending,,x\n"
)


def acct(*txns: tuple[str, str, str, str]) -> dict[str, Any]:
    return {
        "account": {"account_key": "checking", "number_last4": "0001", "kind": "deposit"},
        "period": {"start": "2026-03-01", "end": "2026-03-31"},
        "transactions": [
            {"index": i, "date": d, "amount": a, "direction": k, "description": n}
            for i, (d, a, k, n) in enumerate(txns)
        ],
    }


def test_csv_debit_credit_signed_and_not_posted() -> None:
    o = read_csv(CSV)
    assert [r.amount for r in o.rows] == [Decimal("-5.00"), Decimal("10.00")]
    assert o.not_posted == 1 and o.containment and o.accounts_last4 == ("0001",)


@pytest.mark.parametrize("cells", [",", "1.00,2.00"])
def test_csv_both_or_neither_exit3(cells: str) -> None:
    with pytest.raises(OracleError):
        read_csv("Post Date,Description,Debit,Credit\n3/2/2026,X," + cells + "\n")


def test_window_containment_and_not_covered() -> None:
    a = acct(
        ("2026-03-01", "1.00", "credit", "outside window"),
        ("2026-03-02", "5.00", "debit", "POS Fake Store #1"),
        ("2026-03-05", "10.00", "credit", "ACH fake pay ref"),
    )
    rep = compare_report(a, read_csv(CSV))
    assert rep.failures == ()
    assert (rep.covered, rep.not_covered, rep.paired, rep.not_posted) == (2, 1, 2, 1)


def test_window_inside_unique_name_mismatch_is_advisory_but_unpaired_fails() -> None:
    a = acct(
        ("2026-03-02", "5.00", "debit", "other"), ("2026-03-05", "10.00", "credit", "FAKE PAY")
    )
    rep = compare_report(a, read_csv(CSV))
    assert rep.failures == () and len(rep.advisory) == 1
    b = acct(
        ("2026-03-02", "5.01", "debit", "FAKE STORE"), ("2026-03-05", "10.00", "credit", "FAKE PAY")
    )
    assert compare_report(b, read_csv(CSV)).failures


def test_empty_window_fails() -> None:
    a = acct()
    a["period"] = {"start": "2026-04-01", "end": "2026-04-30"}
    rep = compare_report(a, read_csv(CSV))
    assert rep.window is None and rep.failures


def test_last4_mismatch_fails() -> None:
    a = acct()
    a["account"]["number_last4"] = "9999"
    assert compare_report(a, read_csv(CSV)).failures


def test_sub_dollar_stored_canonically() -> None:
    from bankstmt.fitid import canonical_amount

    v = parse_amount(".57")
    assert v is not None and canonical_amount(v) == "0.57" and str(v) == "0.57"


def test_card_lag_constant() -> None:
    assert afcu.CARD_DATE_LAG_DAYS == 62


DUP_CSV = (
    "Post Date,Description,Debit,Credit,Status\n"
    "3/2/2026,ALPHA,5.00,,Posted\n"
    "3/2/2026,BRAVO,5.00,,Posted\n"
    "3/9/2026,CHARLIE,1.00,,Posted\n"
)


def test_ambiguous_pair_resolved_by_names() -> None:
    a = acct(
        ("2026-03-02", "5.00", "debit", "x BRAVO y"),
        ("2026-03-02", "5.00", "debit", "x ALPHA y"),
        ("2026-03-09", "1.00", "debit", "CHARLIE"),
    )
    rep = compare_report(a, read_csv(DUP_CSV))
    assert rep.failures == () and rep.paired == 3 and rep.advisory == ()


def test_ambiguous_pair_unresolvable_fails() -> None:
    a = acct(
        ("2026-03-02", "5.00", "debit", "ALPHA"),
        ("2026-03-02", "5.00", "debit", "ALPHA again"),
        ("2026-03-09", "1.00", "debit", "CHARLIE"),
    )
    rep = compare_report(a, read_csv(DUP_CSV))
    assert any("unpaired" in f for f in rep.failures)


def test_unique_pair_name_mismatch_is_advisory() -> None:
    a = acct(
        ("2026-03-02", "5.00", "debit", "ALPHA"),
        ("2026-03-02", "5.00", "debit", "BRAVO"),
        ("2026-03-09", "1.00", "debit", "something else"),
    )
    rep = compare_report(a, read_csv(DUP_CSV))
    assert rep.failures == () and rep.advisory == ((2, 2),)


def test_deleting_edge_row_shrinks_window() -> None:
    a = acct(
        ("2026-03-02", "5.00", "debit", "FAKE STORE"),
        ("2026-03-05", "10.00", "credit", "FAKE PAY"),
    )
    full = compare_report(a, read_csv(CSV))
    edge = compare_report(a, read_csv("\n".join(CSV.splitlines()[:2]) + "\n"))
    assert full.window == (dt.date(2026, 3, 2), dt.date(2026, 3, 5))
    assert edge.window == (dt.date(2026, 3, 2), dt.date(2026, 3, 2))
    assert edge.failures == () and (edge.covered, edge.not_covered) == (1, 1)


def test_cli_prints_advisory_indices_only(
    tmp_path: Any, capsys: pytest.CaptureFixture[str]
) -> None:
    import json

    from bankstmt.cli import main
    from tests.test_cli_output import _extract, _oracle_csv  # synthetic Chase fixture

    _, out = _extract(tmp_path, "basic")
    doc = json.loads(out.read_text("utf-8"))
    csv = _oracle_csv(doc, tmp_path / "o.csv")
    lines = csv.read_text("utf-8").splitlines()
    head, rows = lines[0], lines[1:]
    keys = [r.rsplit(",", 1)[0].split(",", 1)[0] + r.rsplit(",", 1)[1] for r in rows]
    k = next(i for i, key in enumerate(keys) if keys.count(key) == 1)
    parts = rows[k].split(",")
    parts[1] = "ZZQQ SECRETNAME"
    rows[k] = ",".join(parts)
    csv.write_text("\n".join([head, *rows]) + "\n", "utf-8")
    assert main(["verify", str(out), "--oracle", str(csv)]) == 0
    o = capsys.readouterr()
    assert "advisory name mismatch: oracle row" in o.out and "advisory name mismatches 1" in o.out
    assert "SECRETNAME" not in o.out + o.err
