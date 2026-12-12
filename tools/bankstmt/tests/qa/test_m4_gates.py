"""QA gates for M4 (Chase cards + card OFX), spec 82e1c62 sections 4 (Chase cards), 7, 11.

Synthetic data only (tests/card_synth.py, tests/contract_synth.py). Known defects
are strict xfails tagged with their finding id (F18+).
"""

from __future__ import annotations

import io
import json
from collections.abc import Callable
from datetime import date, timedelta
from decimal import Decimal as D
from pathlib import Path
from typing import Any

import pytest
from ofxtools.Parser import OFXTree

from bankstmt import ofx as ofx_mod
from bankstmt import reconcile
from bankstmt.cli import main
from bankstmt.detect import CHASE_CREDIT_CARD, UnsupportedLayoutError, detect_layout
from bankstmt.ofx import to_ofx
from bankstmt.output import dumps
from bankstmt.parsers import chase_card
from bankstmt.parsers.afcu import CARD_DATE_LAG_DAYS
from bankstmt.parsers.chase_business import ParseError
from bankstmt.reconcile import check_all
from bankstmt.words import Line, group_lines
from tests.card_synth import Card, lines, pdf, placed
from tests.contract_synth import doc_of, fake_bank_ids, multi_statement, write_accounts_toml
from tests.synth import phrase, w

LEAK = ("FAKE", "9999", "55.50", "100.00")  # synthetic markers that must never print


def _sum(card: Card, label: str, value: str) -> Card:
    card.summary = [(k, value if k == label else v) for k, v in card.summary]
    return card


def _lines_with(card: Card, edit: Callable[[str], str | None]) -> list[Line]:
    """card_synth.lines with each placed phrase passed through ``edit`` (None drops it)."""
    words = []
    for text, x0, top, page in placed(card):
        t = edit(text)
        if t is None:
            continue
        if t.startswith(("$", "-", "+")) or t[:1].isdigit() and " " not in t:
            words.append(w(t, x0, top, page))
        else:
            words += phrase(t, x0, top, page)
    return group_lines(words)


def _extract(card: Card, tmp: Path) -> tuple[int, Path]:
    src = pdf(card, tmp / "c.pdf")
    out = tmp / "c.json"
    return main(["extract", str(src), "-o", str(out)]), out


def _doc(card: Card) -> dict[str, Any]:
    stmt = chase_card.parse_lines(lines(card))
    assert check_all(stmt) == []
    out: dict[str, Any] = json.loads(dumps(doc_of(stmt)))
    return out


def _ofx(text: str) -> Any:
    t = OFXTree()
    t.parse(io.BytesIO(text.encode()))
    return t.convert()


def _with_fee(card: Card, heading: str, label: str) -> Card:
    card = _sum(_sum(card, label, "$2.00"), "New Balance", "$57.50")
    card.activity[0] += [("heading", heading), ("row", "12/03", "FAKE CHARGE", "2.00")]
    return card


# ---------------------------------------------------------------- 1. layout/detection


def test_detects_card_layout() -> None:
    assert detect_layout(lines(Card())) == CHASE_CREDIT_CARD


@pytest.mark.parametrize(
    "drop",
    [
        # no activity table and no year-to-date totals (a no-activity month keeps the totals)
        ("Merchant Name or Transaction Description", "2026 Totals Year-to-Date"),
        ("Opening/Closing Date",),
        ("Previous Balance",),
    ],
)
def test_lookalike_without_all_anchors_not_card(drop: tuple[str, ...]) -> None:
    ls = _lines_with(Card(), lambda t: None if t.startswith(drop) else t)
    try:
        assert detect_layout(ls) != CHASE_CREDIT_CARD
    except UnsupportedLayoutError:
        pass


def test_lookalike_with_start_markers_not_card() -> None:
    ls = _lines_with(Card(), lambda t: "*start*summary" if t == "ACCOUNT SUMMARY" else t)
    ls += group_lines(phrase("*start*summary", 18.0, 10.0, 0))
    try:
        assert detect_layout(ls) != CHASE_CREDIT_CARD
    except UnsupportedLayoutError:
        pass


def test_cli_negative_detection_exits_3(tmp_path: Path, monkeypatch: Any, capsys: Any) -> None:
    from reportlab.pdfgen import canvas

    monkeypatch.chdir(tmp_path)
    c = canvas.Canvas(str(tmp_path / "x.pdf"), invariant=1)
    c.setFont("Helvetica", 8)
    for i, t in enumerate(["Opening/Closing Date 11/15/26 - 12/14/26", "ACCOUNT ACTIVITY"]):
        c.drawString(18, 700 - 12 * i, t)
    c.showPage()
    c.save()
    assert main(["extract", str(tmp_path / "x.pdf"), "-o", str(tmp_path / "x.json")]) == 3
    assert "Traceback" not in capsys.readouterr().err


def test_dedupe_is_card_only() -> None:
    import inspect

    from bankstmt import cli

    src = inspect.getsource(cli._parse_pdf)
    assert "detect_layout(deduped) != CHASE_CREDIT_CARD" in src
    assert "if layout == CHASE_CREDIT_CARD:" in src


# ---------------------------------------------------------------- 2. sections


def test_unknown_heading_exits_3(tmp_path: Path, monkeypatch: Any, capsys: Any) -> None:
    monkeypatch.chdir(tmp_path)
    card = Card()
    card.activity[0].insert(2, ("heading", "MYSTERY SECTION"))
    assert _extract(card, tmp_path)[0] == 3
    err = capsys.readouterr().err
    assert not any(x in err for x in LEAK)


@pytest.mark.parametrize(
    ("idx", "row"),
    [(1, ("row", "11/20", "FAKE PAYMENT", "100.00")), (3, ("row", "11/16", "FAKE ONE", "-50.00"))],
    ids=["positive_credit", "negative_purchase"],
)
def test_wrong_sign_exits_3(
    idx: int, row: tuple[str, ...], tmp_path: Path, monkeypatch: Any, capsys: Any
) -> None:
    monkeypatch.chdir(tmp_path)
    card = Card()
    card.activity[0][idx] = row
    assert _extract(card, tmp_path)[0] == 3
    assert not any(x in capsys.readouterr().err for x in LEAK)


@pytest.mark.parametrize(
    ("heading", "label", "name"),
    [
        ("FEES CHARGED", "Fees Charged", "fees_charged"),
        ("INTEREST CHARGED", "Interest Charged", "interest_charged"),
        ("CASH ADVANCES", "Cash Advances", "cash_advances"),
        ("BALANCE TRANSFERS", "Balance Transfers", "balance_transfers"),
    ],
)
def test_provisional_sections_warn_unverified(
    heading: str, label: str, name: str, tmp_path: Path, monkeypatch: Any, capsys: Any
) -> None:
    monkeypatch.chdir(tmp_path)
    code, _ = _extract(_with_fee(Card(), heading, label), tmp_path)
    err = capsys.readouterr().err
    assert code == 0
    assert "unverified" in err and name in err
    assert not any(x in err for x in (*LEAK, "2.00", "57.50"))
    assert chase_card.CARD_PROVISIONAL_SECTIONS == {
        "fees_charged",
        "interest_charged",
        "cash_advances",
        "balance_transfers",
    }


# ---------------------------------------------------------------- 3. summary keys / roll-forward


def test_summary_keys_exact() -> None:
    assert chase_card.CHASE_CARD_SUMMARY_KEYS == (
        "beginning_balance",
        "payments_and_credits",
        "purchases",
        "cash_advances",
        "balance_transfers",
        "fees",
        "interest_charge",
        "ending_balance",
    )


@pytest.mark.parametrize(
    "mutate",
    [
        lambda c: _sum(c, "Purchases", "+$55.51"),
        lambda c: c.activity[0].pop(),
        lambda c: setattr(c, "summary", [x for x in c.summary if x[0] != "Purchases"]),
        lambda c: setattr(c, "summary", [x for x in c.summary if x[0] != "Payment, Credits"]),
    ],
    ids=["amount", "dropped_row", "missing_purchases_key", "missing_credits_key"],
)
def test_cli_reconcile_mutations_exit_2(mutate: Any, tmp_path: Path, monkeypatch: Any) -> None:
    monkeypatch.chdir(tmp_path)
    card = Card()
    mutate(card)
    assert _extract(card, tmp_path)[0] == 2


def test_extra_printed_summary_row_exits_3(tmp_path: Path, monkeypatch: Any) -> None:
    monkeypatch.chdir(tmp_path)
    card = Card()
    card.summary.insert(3, ("Bonus Adjustments", "$0.00"))
    assert _extract(card, tmp_path)[0] == 3


def _json_variant(tmp: Path, edit: Callable[[dict[str, Any]], None]) -> Path:
    doc = _doc(Card())
    edit(doc)
    p = tmp / "v.json"
    p.write_text(json.dumps(doc), "utf-8")
    return p


@pytest.mark.parametrize(
    ("edit", "code"),
    [
        (lambda d: d["accounts"][0]["summary"].__setitem__("purchases", "55.51"), 2),
        (lambda d: d["accounts"][0]["transactions"].pop(), 2),
        (lambda d: d["accounts"][0]["summary"].pop("purchases"), 2),
        (
            lambda d: d["accounts"][0]["summary"].__setitem__("zzz_bogus", "5.00"),
            3,
        ),  # F20: closed vocab
        (lambda d: d["accounts"][0]["transactions"][1].__setitem__("amount", "50.01"), 2),
    ],
    ids=["summary_amount", "dropped_row", "missing_key", "extra_key_nonzero", "row_amount"],
)
def test_json_mutations(edit: Any, code: int, tmp_path: Path) -> None:
    assert main(["validate", str(_json_variant(tmp_path, edit))]) == code


@pytest.mark.parametrize("key", ["zzz_bogus", "dividends", "payments"])
def test_json_extra_zero_key_rejected(key: str, tmp_path: Path) -> None:
    p = _json_variant(tmp_path, lambda d: d["accounts"][0]["summary"].__setitem__(key, "0.00"))
    assert main(["validate", str(p)]) != 0


def test_no_fee_interest_table_check_claimed() -> None:
    # spec 4 section 6 (fees/interest vs the INTEREST CHARGES table) was deliberately skipped.
    import inspect

    src = inspect.getsource(reconcile.check_card) + inspect.getsource(chase_card)
    assert "interest_charges" not in src.replace("interestcharges", "")
    assert not any("interest_table" in n.lower() for n in dir(reconcile))


# ---------------------------------------------------------------- 4. dates

START, END = date(2026, 11, 15), date(2026, 12, 14)


@pytest.mark.parametrize(("lag", "ok"), [(61, True), (62, True), (63, False)])
def test_date_lag_boundary(lag: int, ok: bool) -> None:
    assert CARD_DATE_LAG_DAYS == 62
    d = START - timedelta(days=lag)
    if ok:
        assert chase_card.card_date(d.month, d.day, START, END, 0) == d
    else:
        with pytest.raises(ParseError):  # F25: bad value, exit 3
            chase_card.card_date(d.month, d.day, START, END, 0)


def test_year_le_closing() -> None:
    assert chase_card.card_date(12, 14, START, END, 0) == date(2026, 12, 14)
    # 12/15 is after closing in 2026 -> previous year -> far too early -> exit 3 (F25)
    with pytest.raises(ParseError):
        chase_card.card_date(12, 15, START, END, 0)


def test_year_boundary_dec_rows_on_jan_closing() -> None:
    s, e = date(2026, 12, 15), date(2027, 1, 14)
    assert chase_card.card_date(12, 20, s, e, 0) == date(2026, 12, 20)
    assert chase_card.card_date(1, 5, s, e, 0) == date(2027, 1, 5)
    assert chase_card.card_date(11, 1, s, e, 0) == date(2026, 11, 1)  # lag window


def test_cli_too_early_row_exits_3(tmp_path: Path, monkeypatch: Any) -> None:
    monkeypatch.chdir(tmp_path)
    card = Card()
    card.activity[0][3] = ("row", "09/13", "FAKE STORE ONE", "50.00")  # 63 days before
    assert _extract(card, tmp_path)[0] == 3  # F25: out-of-window date is a bad value


def test_no_description_date_move_on_cards() -> None:
    card = Card()
    card.activity[0][3] = ("row", "11/16", "11/14 FAKE STORE ONE", "50.00")
    t = _doc(card)["accounts"][0]["transactions"][1]
    assert t["date"] == "2026-11-16" and t["description"].startswith("11/14 ")
    assert "description_date" not in t and "transaction_date" not in t


# ---------------------------------------------------------------- 5. card OFX


def _combined() -> dict[str, Any]:
    doc: dict[str, Any] = json.loads(dumps(doc_of(multi_statement())))
    doc["bank"] = "afcu"
    return doc


def test_chase_card_ofx_shape() -> None:
    doc = _doc(Card())
    text = to_ofx(doc, {})
    st = _ofx(text).statements[0]
    assert "<CCSTMTRS>" in text and "AVAILBAL" not in text and "BANKID" not in text
    assert "ACCTTYPE" not in text
    assert st.account.acctid == "9999"
    acct = doc["accounts"][0]
    assert st.ledgerbal.balamt == -D(acct["summary"]["ending_balance"])
    assert st.ledgerbal.dtasof.date().isoformat() == acct["period"]["end"]
    by_id = {t["transaction_id"]: t for t in acct["transactions"]}
    for tr in st.transactions:
        j = by_id[tr.fitid]
        assert tr.trnamt == (D(j["amount"]) if j["direction"] == "credit" else -D(j["amount"]))
        assert tr.dtposted.date().isoformat() == j["date"]
        assert tr.trntype == ("CREDIT" if j["direction"] == "credit" else "DEBIT")
    assert len(st.transactions) == len(by_id)


@pytest.mark.parametrize(("ending", "want"), [("-12.34", "12.34"), ("0.00", "0.00")])
def test_ledgerbal_credit_and_zero(ending: str, want: str) -> None:
    doc = _doc(Card())
    doc["accounts"][0]["summary"]["ending_balance"] = ending
    text = to_ofx(doc, {})
    assert f"<BALAMT>{want}" in text and "<BALAMT>-0.00" not in text


def test_trntype_mixed_and_payments_only() -> None:
    # Chase combined credits section: payment and refund rows are both CREDIT.
    card = _sum(_sum(Card(), "Payment, Credits", "-$101.00"), "New Balance", "$54.50")
    card.activity[0].insert(2, ("row", "11/21", "FAKE REFUND", "-1.00"))
    st = _ofx(to_ofx(_doc(card), {})).statements[0]
    assert [t.trntype for t in st.transactions][:2] == ["CREDIT", "CREDIT"]
    assert "PAYMENT" not in {t.trntype for t in st.transactions}
    # AFCU Visa mixed 'transactions' section: by direction only.
    doc = _combined()
    for t in doc["accounts"][1]["transactions"]:
        t["section"] = "transactions"
    st = _ofx(to_ofx(doc, fake_bank_ids(doc))).statements[1]
    assert "PAYMENT" not in {t.trntype for t in st.transactions}
    # payments-only section (synthetic AFCU 'payments'): PAYMENT.
    doc = _combined()
    st = _ofx(to_ofx(doc, fake_bank_ids(doc))).statements[1]
    sec = [t["section"] for t in doc["accounts"][1]["transactions"]]
    types = [t.trntype for t in st.transactions]
    assert [ty for s, ty in zip(sec, types, strict=True) if s == "payments"] == ["PAYMENT"]
    assert types.count("PAYMENT") == 1


def test_fitids_unique_across_multi_statement_export() -> None:
    doc = _combined()
    st = _ofx(to_ofx(doc, fake_bank_ids(doc))).statements
    ids = [t.fitid for s in st for t in s.transactions]
    assert len(st) == 2 and len(ids) == len(set(ids))
    # same rows on two different cards never share a FITID
    a, b = _doc(Card()), _doc(Card(last4="8888"))
    fa = {t["transaction_id"] for t in a["accounts"][0]["transactions"]}
    fb = {t["transaction_id"] for t in b["accounts"][0]["transactions"]}
    assert not fa & fb


# ---------------------------------------------------------------- 6. terms / rewards


def test_terms_json_only_rewards_ignored() -> None:
    doc = _doc(Card())
    acct = doc["accounts"][0]
    assert {"apr_purchases", "credit_access_line", "available_credit"} <= set(acct["terms"])
    text = to_ofx(doc, {})
    for v in acct["terms"].values():
        assert f">{v}" not in text
    assert "AVAILBAL" not in text
    for t in acct["transactions"]:
        assert "%" not in t["description"]
    assert set(acct["summary"]) - {"sections"} <= set(chase_card.CHASE_CARD_SUMMARY_KEYS)


def _due_colon(t: str) -> str:
    return t.replace("Payment Due Date ", "Payment Due Date: ").replace(
        "Minimum Payment Due ", "Minimum Payment Due: "
    )


def test_due_terms_with_printed_colon() -> None:
    stmt = chase_card.parse_lines(_lines_with(Card(), _due_colon))
    terms = dict(stmt.accounts[0].terms or ())
    assert terms.get("payment_due_date") == "01/10/27"
    assert terms.get("minimum_payment_due") == "$25.00"


# ---------------------------------------------------------------- 7. export


@pytest.mark.usefixtures("fixture_layouts")
def test_export_cards_and_skips_loans(tmp_path: Path, monkeypatch: Any, capsys: Any) -> None:
    monkeypatch.chdir(tmp_path)
    doc: dict[str, Any] = json.loads(dumps(doc_of(multi_statement())))
    kinds = [a["account"]["kind"] for a in doc["accounts"]]
    assert "loan" in kinds and "card" in kinds
    write_accounts_toml(tmp_path, doc)
    src = tmp_path / "d.json"
    src.write_text(json.dumps(doc), "utf-8")
    skipped: list[str] = []
    text = to_ofx(doc, fake_bank_ids(doc), skipped=skipped)
    assert "<CCSTMTRS>" in text and len(skipped) == kinds.count("loan")
    assert all(x.startswith("loan ") for x in skipped)
    assert ofx_mod.SKIPPED_KINDS == frozenset({"loan"})
    from bankstmt import cli

    # contract_synth's multi_statement is a shape fixture (not reconciled): bypass
    # reconcile here; reconcile-before-export is covered by the M3 gates.
    monkeypatch.setattr(cli, "_checked", lambda doc, stmt: 0)
    assert main(["export", "--ofx", str(src), "-o", str(tmp_path / "o.ofx")]) == 0
    err = capsys.readouterr().err
    assert err.count("export: skipped loan") == kinds.count("loan")
    assert "<CCSTMTRS>" in (tmp_path / "o.ofx").read_text()


# ---------------------------------------------------------------- integrity (F19)


def test_description_field_forgery_rejected(tmp_path: Path) -> None:
    p = _json_variant(
        tmp_path,
        lambda d: d["accounts"][0]["transactions"][0].__setitem__("description", "FORGED"),
    )
    assert main(["validate", str(p)]) != 0


def test_period_forgery_rejected(tmp_path: Path) -> None:
    p = _json_variant(
        tmp_path, lambda d: d["accounts"][0]["period"].__setitem__("end", "2026-12-31")
    )
    assert main(["validate", str(p)]) != 0


def test_description_lines_forgery_exits_3(tmp_path: Path) -> None:
    p = _json_variant(
        tmp_path,
        lambda d: d["accounts"][0]["transactions"][0].__setitem__("description_lines", ["X"]),
    )
    assert main(["validate", str(p)]) == 3


# ---------------------------------------------------------------- validate / verify


def test_schema_dispatch_card_doc(tmp_path: Path) -> None:
    doc = _doc(Card())
    assert doc["schema_version"] == "1.1.0" and doc["parser_version"] == "0.3.0"
    for v, code in (("1.1.0", 0), ("9.9.9", 3)):

        def relabel(d: dict[str, Any], v: str = v) -> None:
            d["schema_version"] = v

        assert main(["validate", str(_json_variant(tmp_path, relabel))]) == code


def test_parse_error_carries_no_values() -> None:
    card = Card()
    card.activity[0].insert(2, ("heading", "FAKE MYSTERY"))
    with pytest.raises(ParseError) as exc:
        chase_card.parse_lines(lines(card))
    assert not any(x in str(exc.value) for x in LEAK)
