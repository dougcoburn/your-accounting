"""OFX 2.2 XML export, generated from canonical JSON only (docs/spec.md section 7).

Deterministic: no wall clock (DTSERVER = statement period end), stable TRNUIDs
derived from the source hash and account_key, fixed element order.
Cards (Chase and AFCU Visa) export as CCSTMTRS (spec 4 Chase cards items 3-5); loan
accounts are skipped (named to the caller by kind/product/last4).
"""

from __future__ import annotations

import hashlib
import logging
from collections.abc import Mapping
from decimal import Decimal
from typing import Any
from xml.sax.saxutils import escape

from bankstmt.accounts import account_ref

log = logging.getLogger(__name__)

NAME_MAX = 32
MEMO_MAX = 255


class MissingBankIdError(Exception):
    """A deposit account has no bank_id in local/accounts.toml (bank + last 4 only)."""

    def __init__(self, bank: str, account_key: str) -> None:
        super().__init__(f"add bank_id for this account ({bank} ...{account_key[-4:]})")


HEADER = (
    '<?xml version="1.0" encoding="UTF-8" standalone="no"?>\n'
    '<?OFX OFXHEADER="200" VERSION="220" SECURITY="NONE" OLDFILEUID="NONE" NEWFILEUID="NONE"?>\n'
)


def _dt(iso_date: str) -> str:
    return iso_date.replace("-", "") + "000000.000[+0:UTC]"


def _el(tag: str, value: str) -> str:
    return f"<{tag}>{escape(value)}</{tag}>"


def _signed(amount: str, direction: str) -> str:
    return amount if direction == "credit" else "-" + amount


# Card sections typed by name, never by description text (spec 4 Chase cards item 5).
# AFCU ``payments`` is the only PAYMENT; Chase's combined credit section is CREDIT.
CARD_TRNTYPES = {
    "payments": "PAYMENT",
    "fees": "FEE",
    "fees_charged": "FEE",
    "interest": "INT",
    "interest_charged": "INT",
}


def _trntype(kind: str, section: str, direction: str) -> str:
    if kind == "card":
        if section in CARD_TRNTYPES:
            return CARD_TRNTYPES[section]
        return "CREDIT" if direction == "credit" else "DEBIT"
    s = section.lower()
    if "fee" in s:
        return "FEE"
    if "interest" in s:
        return "INT"
    return "CREDIT" if direction == "credit" else "DEBIT"


def _negate(balance: str) -> str:
    return f"{-Decimal(balance):f}" if Decimal(balance) != 0 else balance.lstrip("-")


def _status() -> list[str]:
    return ["<STATUS>", "<CODE>0</CODE>", "<SEVERITY>INFO</SEVERITY>", "</STATUS>"]


def _stmt(doc: dict[str, Any], acct: dict[str, Any], bank_ids: Mapping[str, str]) -> list[str]:
    ident = acct["account"]
    kind = ident["kind"]
    key = ident["account_key"]
    period = acct["period"]
    trnuid = hashlib.sha256(f"{doc['source']['sha256']}|{key}".encode()).hexdigest()[:32]
    ending = acct["summary"]["ending_balance"]
    ledger = _negate(ending) if kind == "card" else ending
    if kind == "card":
        wrap, rs = "CCSTMTTRNRS", "CCSTMTRS"
        acctfrom = ["<CCACCTFROM>", _el("ACCTID", key), "</CCACCTFROM>"]
    else:
        wrap, rs = "STMTTRNRS", "STMTRS"
        bank_id = bank_ids.get(account_ref(doc["bank"], key))
        if bank_id is None:
            raise MissingBankIdError(doc["bank"], key)
        acctfrom = [
            "<BANKACCTFROM>",
            _el("BANKID", bank_id),
            _el("ACCTID", key),
            "<ACCTTYPE>CHECKING</ACCTTYPE>",
            "</BANKACCTFROM>",
        ]
    out = [f"<{wrap}>", _el("TRNUID", trnuid), *_status(), f"<{rs}>", "<CURDEF>USD</CURDEF>"]
    out += acctfrom
    out += [
        "<BANKTRANLIST>",
        _el("DTSTART", _dt(period["start"])),
        _el("DTEND", _dt(period["end"])),
    ]
    for t in acct["transactions"]:
        desc = t["description"]
        out += [
            "<STMTTRN>",
            _el("TRNTYPE", _trntype(kind, t["section"], t["direction"])),
            _el("DTPOSTED", _dt(t["date"])),
            _el("TRNAMT", _signed(t["amount"], t["direction"])),
            _el("FITID", t["transaction_id"]),
            *([_el("CHECKNUM", t["check_number"])] if "check_number" in t else []),
            _el("NAME", desc[:NAME_MAX] or "-"),
            *([_el("MEMO", desc[:MEMO_MAX])] if desc else []),
            "</STMTTRN>",
        ]
    out += ["</BANKTRANLIST>", "<LEDGERBAL>", _el("BALAMT", ledger)]
    out += [_el("DTASOF", _dt(period["end"])), "</LEDGERBAL>", f"</{rs}>", f"</{wrap}>"]
    return out


SKIPPED_KINDS = frozenset({"loan"})


def skip_label(acct: dict[str, Any]) -> str:
    """kind, product and last 4 (or account_key) only: never amounts or row text."""
    ident = acct["account"]
    tail = ident.get("number_last4") or ident["account_key"]
    return f"{ident['kind']} {ident['product']} ...{tail}"


def to_ofx(
    doc: dict[str, Any],
    bank_ids: Mapping[str, str],
    *,
    include_cards: bool = True,
    skipped: list[str] | None = None,
) -> str:
    """``bank_ids`` maps ``account_ref(bank, account_key)`` to BANKID (deposit accounts).

    Loans are always skipped; cards are exported unless ``include_cards`` is False. Each
    skipped account's ``skip_label`` is appended to ``skipped`` for the caller to report.
    """
    bank: list[str] = []
    card: list[str] = []
    for i, acct in enumerate(doc["accounts"]):
        kind = acct["account"]["kind"]
        if kind == "loan" or (kind == "card" and not include_cards):
            log.info("ofx: skipping account %d (kind=%s)", i, kind)
            if skipped is not None:
                skipped.append(skip_label(acct))
            continue
        (card if kind == "card" else bank).extend(_stmt(doc, acct, bank_ids))
    lines = ["<OFX>", "<SIGNONMSGSRSV1>", "<SONRS>", *_status()]
    lines += [_el("DTSERVER", _dt(doc["statement_period"]["end"])), "<LANGUAGE>ENG</LANGUAGE>"]
    lines += ["</SONRS>", "</SIGNONMSGSRSV1>"]
    if bank:
        lines += ["<BANKMSGSRSV1>", *bank, "</BANKMSGSRSV1>"]
    if card:
        lines += ["<CREDITCARDMSGSRSV1>", *card, "</CREDITCARDMSGSRSV1>"]
    lines.append("</OFX>")
    return HEADER + "\n".join(lines) + "\n"
