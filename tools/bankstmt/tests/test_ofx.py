"""OFX 2.2 export from canonical JSON, parsed back with pinned ofxtools."""

from __future__ import annotations

import io
import json
import logging
from decimal import Decimal
from typing import Any

import pytest
from ofxtools.Parser import OFXTree

from bankstmt.ofx import MissingBankIdError, to_ofx
from bankstmt.output import dumps
from tests.chase_synth import FIXTURES
from tests.contract_synth import (
    FAKE_BANK_ID,
    chase_statement,
    doc_of,
    fake_bank_ids,
    multi_statement,
)


def _doc(make: Any) -> dict[str, Any]:
    out: dict[str, Any] = json.loads(dumps(doc_of(make())))
    return out


def _parse(text: str) -> Any:
    tree = OFXTree()
    tree.parse(io.BytesIO(text.encode("utf-8")))
    return tree.convert()


def _change(acct: dict[str, Any]) -> Decimal:
    s = acct["summary"]
    delta = Decimal(s["ending_balance"]) - Decimal(s["beginning_balance"])
    return -delta if acct["account"]["kind"] == "card" else delta


@pytest.mark.parametrize("make", [multi_statement, *FIXTURES.values()], ids=["multi", *FIXTURES])
@pytest.mark.parametrize("cards", [False, True], ids=["default", "include_cards"])
def test_parses_back_and_sums(make: Any, cards: bool) -> None:
    doc = _doc(make)
    ofx = _parse(to_ofx(doc, fake_bank_ids(doc), include_cards=cards))
    kinds = {"deposit", "card"} if cards else {"deposit"}
    exported = [a for a in doc["accounts"] if a["account"]["kind"] in kinds]
    stmts = list(ofx.statements)
    assert len(stmts) == len(exported)
    for acct, st in zip(exported, stmts, strict=True):
        assert st.account.acctid == acct["account"]["account_key"]
        total = sum((t.trnamt for t in st.transactions), Decimal(0))
        assert total == _change(acct)
        assert [t.fitid for t in st.transactions] == [
            t["transaction_id"] for t in acct["transactions"]
        ]
        led = Decimal(acct["summary"]["ending_balance"])
        assert st.balance.balamt == (-led if acct["account"]["kind"] == "card" else led)
    fitids = [t.fitid for st in stmts for t in st.transactions]
    assert len(set(fitids)) == len(fitids)


def test_structure_and_mapping() -> None:
    """Card TRNTYPE comes from the section name."""
    doc = _doc(multi_statement)
    text = to_ofx(doc, fake_bank_ids(doc), include_cards=True)
    ofx = _parse(text)
    assert text.count("<STMTTRNRS>") == 1 and text.count("<CCSTMTTRNRS>") == 1
    assert "<BANKMSGSRSV1>" in text and "<CREDITCARDMSGSRSV1>" in text
    assert "Secret loan memo" not in text and "fakecu-heloc" not in text
    assert ofx.signonmsgsrsv1.sonrs.dtserver.date().isoformat() == "2026-09-30"
    card = ofx.statements[1]
    assert [t.trntype for t in card.banktranlist] == ["DEBIT", "PAYMENT", "CREDIT", "FEE", "INT"]
    purchase = card.banktranlist[0]
    assert purchase.trnamt == Decimal("-1234500.00") and purchase.name == "Big & <Tiny> Store"
    dep = ofx.statements[0]
    assert dep.account.bankid == FAKE_BANK_ID
    assert dep.banktranlist[3].checknum == "1001"
    assert card.banktranlist.dtstart.date().isoformat() == "2026-09-01"


def test_chase_bankid_and_account() -> None:
    (st,) = _parse(to_ofx(cdoc := _doc(chase_statement), fake_bank_ids(cdoc))).statements
    assert st.account.acctid == "1234" and st.account.accttype == "CHECKING"
    assert st.account.bankid == FAKE_BANK_ID


def test_reexport_same_ids() -> None:
    doc = _doc(multi_statement)
    ids = fake_bank_ids(doc)
    a, b = (
        to_ofx(doc, ids, include_cards=True),
        to_ofx(json.loads(dumps(doc)), ids, include_cards=True),
    )
    assert a == b


def test_long_name_truncated() -> None:
    doc = _doc(chase_statement)
    doc["accounts"][0]["transactions"][0]["description"] = "X" * 300
    st = _parse(to_ofx(doc, fake_bank_ids(doc))).statements[0]
    assert st.transactions[0].name == "X" * 32 and st.transactions[0].memo == "X" * 255


def test_loan_skip_logged_without_text(caplog: pytest.LogCaptureFixture) -> None:
    with caplog.at_level(logging.INFO):
        to_ofx(mdoc := _doc(multi_statement), fake_bank_ids(mdoc))
    assert "kind=loan" in caplog.text and "Secret" not in caplog.text


def test_missing_bank_id_raises_without_values() -> None:
    doc = _doc(chase_statement)
    with pytest.raises(MissingBankIdError) as exc:
        to_ofx(doc, {})
    msg = str(exc.value)
    assert msg.startswith("add bank_id for this account")
    assert doc["accounts"][0]["account"]["account_key"][-4:] in msg


def test_card_needs_no_bank_id() -> None:
    doc = _doc(multi_statement)
    doc["accounts"] = [a for a in doc["accounts"] if a["account"]["kind"] == "card"]
    assert "<BANKID>" not in to_ofx(doc, {}, include_cards=True)


def test_cards_exported_loans_skipped_by_default() -> None:
    doc = _doc(multi_statement)
    skipped: list[str] = []
    text = to_ofx(doc, fake_bank_ids(doc), skipped=skipped)
    assert text.count("<CCSTMTTRNRS>") == 1 and "<CREDITCARDMSGSRSV1>" in text
    assert text.count("<STMTTRNRS>") == 1
    assert [label.split()[0] for label in skipped] == ["loan"]


def test_cards_can_be_excluded() -> None:
    doc = _doc(multi_statement)
    skipped: list[str] = []
    text = to_ofx(doc, fake_bank_ids(doc), include_cards=False, skipped=skipped)
    assert "<CCSTMTTRNRS>" not in text
    assert sorted(label.split()[0] for label in skipped) == ["card", "loan"]
    for label in skipped:  # no amounts or row text
        assert "Secret" not in label and "1234500" not in label
