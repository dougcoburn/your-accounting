"""Elan Financial Services credit card statements (e.g. Fidelity Rewards Visa).

Layout ``elan.credit_card``. Page 1 prints an Activity Summary box (Previous
Balance, Payments, Other Credits, Purchases, Balance Transfers, Advances, Other
Debits, Fees Charged, Interest Charged, New Balance). The Transactions part lists
sections ("Payments and Other Credits", "Purchases and Other Debits", "Fees
Charged", "Interest Charged") of rows ``POST TRANS REF DESCRIPTION AMOUNT`` with a
``CR`` suffix on credits, each closed by ``TOTAL THIS PERIOD``. Balances are
positive when owed.
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from typing import Literal

from bankstmt.model import Period, Statement
from bankstmt.parsers.common import (
    AccountBuilder,
    ParseError,
    crop,
    has_amount,
    md_in_period,
    mdy,
    norm,
    statement,
    tail_amount,
)
from bankstmt.words import Line

LAYOUT_ID = "elan.credit_card"
BANK = "elan"
DEDUPE = False
ANCHORS = ("elanfinancialservices", "activitysummary", "totalthisperiod")
NONE_OF = ("*start*",)

SUMMARY_LABELS = {
    "payments": "payments",
    "othercredits": "other_credits",
    "purchases": "purchases",
    "balancetransfers": "balance_transfers",
    "advances": "advances",
    "otherdebits": "other_debits",
    "feescharged": "fees_charged",
    "interestcharged": "interest_charged",
}
SUMMARY_KEYS = tuple(SUMMARY_LABELS.values())
CREDIT_KEYS = frozenset({"payments", "other_credits"})

SECTIONS = {
    "paymentsandothercredits": "Payments and Other Credits",
    "purchasesandotherdebits": "Purchases and Other Debits",
    "fees": "Fees",
    "feescharged": "Fees Charged",
    "interestcharged": "Interest Charged",
}
_PERIOD = re.compile(r"opendate:(\d{2}/\d{2}/\d{4})closingdate:(\d{2}/\d{2}/\d{4})")
_ACCOUNT = re.compile(r"^.*account(?:endingin)?:[#\d]*(\d{4})$")
_END = re.compile(r"^(\d{4}totalsyear-to-date|interestchargecalculation)$")
_HEADER_NORMS = frozenset({"posttrans", "datedateref#transactiondescriptionamount", "transactions"})


def _period(lines: Sequence[Line]) -> Period:
    found = {m.groups() for ln in lines if (m := _PERIOD.search(norm(ln.text)))}
    if len(found) != 1:
        raise ParseError("header", 0, "statement period not found")
    a, b = found.pop()
    start, end = mdy(a), mdy(b)
    if start is None or end is None or start > end:
        raise ParseError("header", 0, "invalid statement period")
    return Period(start, end)


def _last4(lines: Sequence[Line]) -> str:
    found = {m.group(1) for ln in lines if (m := _ACCOUNT.match(norm(ln.text)))}
    if len(found) != 1:
        raise ParseError("header", 0, "account number not found")
    return found.pop()


def _summary(lines: Sequence[Line], acct: AccountBuilder) -> None:
    """The Activity Summary box is the right-hand column of page 1."""
    x0 = next(
        (
            w.x0
            for ln in lines
            if ln.page == 0
            for j, w in enumerate(ln.words[:-1])
            if w.text == "Activity" and ln.words[j + 1].text == "Summary"
        ),
        None,
    )
    if x0 is None:
        raise ParseError("summary", 0, "activity summary not found")
    box = crop([ln for ln in lines if ln.page == 0], x0 - 5.0)
    for i, ln in enumerate(box):
        value, used = tail_amount(ln.words)
        if value is None:
            continue
        label = norm(" ".join(w.text for w in ln.words[: len(ln.words) - used]))
        for prefix in ("rewardpoints",):  # side-box label printed on the same line
            if label.startswith(prefix) and label != prefix:
                label = label[len(prefix) :]
        if label == "previousbalance":
            if acct.beginning is not None and acct.beginning != value:
                raise ParseError("summary", i, "conflicting previous balance")
            acct.beginning = value
        elif label == "newbalance":
            if acct.ending is not None and acct.ending != value:
                raise ParseError("summary", i, "conflicting new balance")
            acct.ending = value
        elif label in SUMMARY_LABELS:
            key = SUMMARY_LABELS[label]
            direction: Literal["credit", "debit"] = "credit" if key in CREDIT_KEYS else "debit"
            acct.add_summary(key, label, abs(value), direction)


def parse_lines(lines: Sequence[Line]) -> Statement:
    period = _period(lines)
    acct = AccountBuilder("Elan credit card", "card", _last4(lines), period)
    _summary(lines, acct)
    start = next((i for i, ln in enumerate(lines) if norm(ln.text) == "transactions"), None)
    if start is None:
        raise ParseError("transactions", 0, "transactions heading not found")
    section: str | None = None
    last_row = False
    for i in range(start, len(lines)):
        ln = lines[i]
        key = norm(ln.text)
        if _END.match(key):
            break
        if key in _HEADER_NORMS or key == "continuedonnextpage":
            last_row = False
            continue
        if key in SECTIONS:
            section = acct.section(SECTIONS[key])
            last_row = False
            continue
        words = ln.words
        value, used = tail_amount(words)
        post = md_in_period(words[0].text, period) if words else None
        if post is not None and value is not None and len(words) - used >= 2:
            if section is None:
                raise ParseError("transactions", i, "row before section heading")
            trans = md_in_period(words[1].text, period, lag_days=120)
            body = words[2 if trans else 1 : len(words) - used]
            if trans is not None and body and re.fullmatch(r"[A-Z0-9]{2,6}", body[0].text):
                body = body[1:]  # reference number column
            desc = " ".join(w.text for w in body)
            acct.add(
                section,
                post,
                value,
                "credit" if value < 0 else "debit",
                [desc],
                transaction_date=trans,
            )
            last_row = True
            continue
        if key.startswith("totalthisperiod") and value is not None:
            if section is None:
                raise ParseError("transactions", i, "total before section heading")
            acct.printed_totals[section] = abs(value)
            last_row = False
            continue
        if has_amount(words):
            raise ParseError("transactions", i, "amount outside a transaction row")
        if last_row and words and words[0].x0 > lines[i - 1].words[0].x0 + 20:
            acct.extend_description(ln.text)
            continue
        last_row = False  # page furniture (period/page header, cardholder line)
    return statement(BANK, LAYOUT_ID, period, [acct])
