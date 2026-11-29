"""M4 Chase card parser, reconcile and card OFX (synthetic data only)."""

from __future__ import annotations

import json
from datetime import date
from decimal import Decimal
from pathlib import Path
from typing import Any

import pytest
from ofxtools.Parser import OFXTree

from bankstmt.cli import main
from bankstmt.ofx import to_ofx
from bankstmt.output import dumps
from bankstmt.parsers import chase_card
from bankstmt.parsers.chase_business import ParseError
from bankstmt.reconcile import check_all
from tests.card_synth import Card, lines, pdf
from tests.contract_synth import doc_of, fake_bank_ids, multi_statement


def _parse(card: Card) -> Any:
    return chase_card.parse_lines(lines(card))


def _sum(card: Card, label: str, value: str) -> Card:
    card.summary = [(k, value if k == label else v) for k, v in card.summary]
    return card


def _ok(card: Card) -> Any:
    stmt = _parse(card)
    assert check_all(stmt) == []
    return stmt


def test_basic_structure() -> None:
    (acct,) = _ok(Card()).accounts
    assert acct.account.kind == "card" and acct.account.account_key == "9999"
    assert [s.name for s in acct.sections] == ["payments_and_other_credits", "purchase"]
    assert [t.amount for t in acct.transactions] == [
        Decimal("100.00"),
        Decimal("50.00"),
        Decimal("5.50"),
    ]
    assert [t.direction for t in acct.transactions] == ["credit", "debit", "debit"]
    terms = dict(acct.terms)
    assert terms["payment_due_date"] == "01/10/27" and "apr_purchases" in terms
    assert {x.name for x in acct.summary.lines} >= {"payments_and_credits", "purchases"}


def test_page_split_activity_with_continuation() -> None:
    card = Card()
    card.activity = [
        [
            ("heading", "PAYMENTS AND OTHER CREDITS"),
            ("row", "11/20", "FAKE PAYMENT THANK YOU", "-100.00"),
            ("heading", "PURCHASE"),
            ("row", "11/16", "FAKE STORE ONE", "50.00"),
        ],
        [("cont", "FAKE CONTINUED LINE 12/01"), ("row", "12/01", "FAKE STORE TWO", "5.50")],
    ]
    acct = _ok(card).accounts[0]
    assert acct.transactions[1].description_lines == ("FAKE STORE ONE", "FAKE CONTINUED LINE 12/01")
    assert len(acct.transactions) == 3


def test_continuation_starting_with_date_left_of_merchant_header() -> None:
    card = Card(merchant_x=182.0)
    card.activity[0].insert(4, ("cont", "12/01 FAKE REF 1.00"))
    acct = _ok(card).accounts[0]
    assert acct.transactions[1].description_lines == ("FAKE STORE ONE", "12/01 FAKE REF 1.00")


def test_dec_to_jan_dates() -> None:
    card = Card(period="12/15/26 - 01/14/27")
    card.activity = [
        [
            ("heading", "PAYMENTS AND OTHER CREDITS"),
            ("row", "12/20", "FAKE PAYMENT", "-100.00"),
            ("heading", "PURCHASE"),
            ("row", "12/31", "FAKE ONE", "50.00"),
            ("row", "01/05", "FAKE TWO", "5.50"),
        ]
    ]
    dates = [t.date for t in _ok(card).accounts[0].transactions]
    assert dates == [date(2026, 12, 20), date(2026, 12, 31), date(2027, 1, 5)]


def test_date_lag_window() -> None:
    start, end = date(2026, 11, 15), date(2026, 12, 14)
    assert chase_card.card_date(9, 20, start, end, 0) == date(2026, 9, 20)
    with pytest.raises(ParseError):  # F25: exit 3
        chase_card.card_date(9, 1, start, end, 0)


def test_credit_balance_and_ofx_ledgerbal() -> None:
    card = _sum(_sum(Card(), "Payment, Credits", "-$175.50"), "New Balance", "-$20.00")
    card.activity[0][1] = ("row", "11/20", "FAKE PAYMENT", "-175.50")
    stmt = _ok(card)
    assert stmt.accounts[0].summary.ending_balance == Decimal("-20.00")
    doc = json.loads(dumps(doc_of(stmt)))
    (st,) = _ofx(to_ofx(doc, {})).statements
    assert st.balance.balamt == Decimal("20.00")


def test_zero_activity_month() -> None:
    card = Card()
    for label in ("Payment, Credits", "Purchases"):
        _sum(card, label, "$0.00")
    _sum(card, "New Balance", "$100.00")
    card.activity = [[]]
    acct = _ok(card).accounts[0]
    assert acct.transactions == () and acct.sections == ()


def test_missing_balance_transfer_row_is_absent_key() -> None:
    card = Card()
    card.summary = [kv for kv in card.summary if kv[0] != "Balance Transfers"]
    acct = _ok(card).accounts[0]
    assert "balance_transfers" not in {x.name for x in acct.summary.lines}


def test_rows_without_summary_key_fail() -> None:
    card = Card()
    card.summary = [kv for kv in card.summary if kv[0] != "Balance Transfers"]
    card.activity[0] += [("heading", "BALANCE TRANSFERS"), ("row", "12/02", "FAKE BT", "1.00")]
    assert check_all(_parse(card))


@pytest.mark.parametrize(
    "row",
    [("row", "12/01", "FAKE WRONG SIGN", "-5.50"), ("row", "11/20", "FAKE CREDIT", "5.00")],
)
def test_wrong_sign_row_is_parse_error(row: tuple[str, ...]) -> None:
    card = Card()
    if row[3].startswith("-"):
        card.activity[0][4] = row
    else:
        card.activity[0][1] = row
    with pytest.raises(ParseError) as exc:
        _parse(card)
    assert "sign" in str(exc.value) and "FAKE" not in str(exc.value)


def test_unknown_heading_is_parse_error() -> None:
    card = Card()
    card.activity[0].insert(2, ("heading", "MYSTERY SECTION"))
    with pytest.raises(ParseError, match="unknown heading"):
        _parse(card)


def test_repeated_heading_is_parse_error() -> None:
    card = Card()
    card.activity[0].append(("heading", "PURCHASE"))
    with pytest.raises(ParseError, match="repeated"):
        _parse(card)


def test_summary_sign_mismatch_is_parse_error() -> None:
    with pytest.raises(ParseError, match="sign"):
        _parse(_sum(Card(), "Payment, Credits", "$100.00"))


# --- spec 9 mutations: each must fail reconcile


@pytest.mark.parametrize(
    "mutate",
    [
        lambda c: _sum(c, "Purchases", "+$55.51"),
        lambda c: _sum(c, "New Balance", "$55.49"),
        lambda c: _sum(c, "Previous Balance", "$100.01"),
        lambda c: c.activity[0].pop(),
        lambda c: c.activity[0].__setitem__(3, ("row", "11/16", "FAKE STORE ONE", "50.01")),
        lambda c: c.activity[0].__setitem__(1, ("row", "11/20", "FAKE PAYMENT", "-99.99")),
    ],
    ids=["summary_key", "ending", "beginning", "drop_row", "row_amount", "credit_amount"],
)
def test_mutations_fail_reconcile(mutate: Any) -> None:
    card = Card()
    mutate(card)
    assert check_all(_parse(card))


def test_provisional_section_printed_total() -> None:
    card = _sum(_sum(Card(), "Fees Charged", "$2.00"), "New Balance", "$57.50")
    card.activity[0] += [("heading", "FEES CHARGED"), ("row", "12/03", "FAKE FEE", "2.00")]
    acct = _ok(card).accounts[0]
    assert "fees_charged" in {s.name for s in acct.sections}


# --- CLI: PDF end to end, doubled-glyph headings, warnings, exit codes


def _cli_extract(card: Card, tmp_path: Path) -> tuple[int, Path]:
    src = pdf(card, tmp_path / "card.pdf")
    out = tmp_path / "card.json"
    return main(["extract", str(src), "-o", str(out)]), out


@pytest.mark.parametrize("doubled", [False, True], ids=["plain", "doubled_glyph_headings"])
def test_cli_extract_validate_export(
    doubled: bool, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any
) -> None:
    monkeypatch.chdir(tmp_path)
    code, out = _cli_extract(Card(doubled_headings=doubled), tmp_path)
    assert code == 0
    doc = json.loads(out.read_text())
    assert doc["layout"] == "chase.credit_card"
    assert main(["validate", str(out)]) == 0
    assert main(["export", "--ofx", str(out), "-o", str(tmp_path / "c.ofx")]) == 0
    text = (tmp_path / "c.ofx").read_text()
    assert "<CCSTMTRS>" in text and "<BANKID>" not in text
    assert "unverified" not in capsys.readouterr().err


def test_cli_warns_on_provisional_sections(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any
) -> None:
    monkeypatch.chdir(tmp_path)
    card = _sum(_sum(Card(), "Fees Charged", "$2.00"), "New Balance", "$57.50")
    card.activity[0] += [("heading", "FEES CHARGED"), ("row", "12/03", "FAKE FEE", "2.00")]
    code, _ = _cli_extract(card, tmp_path)
    assert code == 0
    err = capsys.readouterr().err
    assert "card sections are unverified" in err and "fees_charged" in err and "FAKE" not in err


def test_cli_mutation_exits_2(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.chdir(tmp_path)
    assert _cli_extract(_sum(Card(), "Purchases", "+$55.51"), tmp_path)[0] == 2


def test_cli_wrong_sign_exits_3(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any
) -> None:
    monkeypatch.chdir(tmp_path)
    card = Card()
    card.activity[0][4] = ("row", "12/01", "FAKE WRONG", "-5.50")
    assert _cli_extract(card, tmp_path)[0] == 3
    assert "FAKE" not in capsys.readouterr().err


# --- card OFX: Chase + AFCU Visa parse back together


def _ofx(text: str) -> Any:
    t = OFXTree()
    import io

    t.parse(io.BytesIO(text.encode()))
    return t.convert()


def _afcu_visa_doc() -> dict[str, Any]:
    doc: dict[str, Any] = json.loads(dumps(doc_of(multi_statement())))
    doc["bank"] = "afcu"
    for t in doc["accounts"][1]["transactions"]:
        t["section"] = "transactions"
    return doc


def test_card_ofx_chase_and_afcu_parse_back() -> None:
    chase = json.loads(dumps(doc_of(_ok(Card()))))
    afcu = _afcu_visa_doc()
    for doc, expect in (
        (chase, ["CREDIT", "DEBIT", "DEBIT"]),
        (afcu, ["DEBIT", "CREDIT", "CREDIT", "DEBIT", "DEBIT"]),
    ):
        cards = [a for a in doc["accounts"] if a["account"]["kind"] == "card"]
        ofx = _ofx(to_ofx(doc, fake_bank_ids(doc)))
        st = next(
            s for s in ofx.statements if s.account.acctid == cards[0]["account"]["account_key"]
        )
        assert [t.trntype for t in st.transactions] == expect
        signed = [t.trnamt for t in st.transactions]
        for t, amt in zip(cards[0]["transactions"], signed, strict=True):
            want = Decimal(t["amount"])
            assert amt == (want if t["direction"] == "credit" else -want)
        assert st.balance.balamt == -Decimal(cards[0]["summary"]["ending_balance"])
        assert not hasattr(st.account, "bankid")


def test_card_trntype_by_section() -> None:
    doc = json.loads(dumps(doc_of(multi_statement())))
    st = _ofx(to_ofx(doc, fake_bank_ids(doc))).statements[1]
    assert [t.trntype for t in st.transactions] == ["DEBIT", "PAYMENT", "CREDIT", "FEE", "INT"]
