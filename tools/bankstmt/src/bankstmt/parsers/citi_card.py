"""Citi credit card statements (e.g. Costco Anywhere Visa).

Layout ``citi.credit_card``. Page 1: "Billing Period: MM/DD/YY-MM/DD/YY",
"Account number ending in: NNNN" and an Account Summary box (Previous balance,
Payments, Credits, Purchases, Cash advances, Fees, Interest, New balance). The
ACCOUNT SUMMARY transaction table sits in the left column of later pages (the
rewards sidebar on the right is dropped): rows ``[SALE] POST DESCRIPTION AMOUNT``
under "Payments, Credits and Adjustments", "Standard Purchases" (one block per
cardholder), "Fees Charged" and "Interest Charged". Foreign-currency rows print
the amount on a second line after the original-currency figure. Credits print
with a leading minus. Balances are positive when owed.
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from datetime import date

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

LAYOUT_ID = "citi.credit_card"
BANK = "citi"
DEDUPE = True
# A month without activity prints no transaction table ("standardpurchases").
ANCHORS = ("citicards", "billingperiod:", "accountsummary", "newbalanceasof")
NONE_OF = ("*start*",)

SUMMARY_LABELS = {
    "payments": "payments",
    "credits": "other_credits",
    "purchases": "purchases",
    "cashadvances": "cash_advances",
    "fees": "fees",
    "interest": "interest_charged",
}
SUMMARY_KEYS = tuple(SUMMARY_LABELS.values())
CREDIT_KEYS = frozenset({"payments", "other_credits"})

SECTIONS = {
    "payments,creditsandadjustments": "Payments, Credits and Adjustments",
    "standardpurchases": "Standard Purchases",
    "feescharged": "Fees Charged",
    "interestcharged": "Interest Charged",
}
_PERIOD = re.compile(r"^(\d{2}/\d{2}/\d{2})-(\d{2}/\d{2}/\d{2})$")
_LABELLED_PERIOD = re.compile(r"^billingperiod:(\d{2}/\d{2}/\d{2})-(\d{2}/\d{2}/\d{2})$")
_LAST4 = re.compile(r"accountnumberendingin:?(\d{4})")
_TABLE_X_MAX = 400.0  # left column (rewards sidebar starts right of this)
_MARGIN_X_MIN = 40.0  # drops the margin control number
_START = "datedatedescriptionamount"
_END = re.compile(r"^(\d{4}totalsyear-to-date|interestchargecalculation)$")


def _period(lines: Sequence[Line]) -> Period:
    # Either the range alone on its line, or "Billing Period: <range>" (older print
    # runs) sharing the line with the right-hand column.
    found = {m.groups() for ln in lines if (m := _PERIOD.match(norm(ln.text)))}
    found |= {
        m.groups()
        for ln in crop(lines, 0.0, _TABLE_X_MAX - 10.0)
        if (m := _LABELLED_PERIOD.match(norm(ln.text)))
    }
    if len(found) != 1:
        raise ParseError("header", 0, "billing period not found")
    a, b = found.pop()
    start, end = mdy(a), mdy(b)
    if start is None or end is None or start > end:
        raise ParseError("header", 0, "invalid billing period")
    return Period(start, end)


def _last4(lines: Sequence[Line]) -> str:
    found = {m.group(1) for ln in lines if (m := _LAST4.search(norm(ln.text)))}
    if len(found) != 1:
        raise ParseError("header", 0, "account number not found")
    return found.pop()


def _summary(lines: Sequence[Line], acct: AccountBuilder) -> None:
    page0 = [ln for ln in lines if ln.page == 0]
    head = next(
        (
            (i, w.x0)
            for i, ln in enumerate(page0)
            for j, w in enumerate(ln.words[:-1])
            if w.text == "Account" and ln.words[j + 1].text == "Summary"
        ),
        None,
    )
    if head is None:
        raise ParseError("summary", 0, "account summary not found")
    box = crop(page0[head[0] + 1 :], head[1] - 5.0)
    for i, ln in enumerate(box):
        value, used = tail_amount(ln.words)
        if value is None:
            continue
        label = norm(" ".join(w.text for w in ln.words[: len(ln.words) - used]))
        if label == "previousbalance":
            acct.beginning = value
        elif label == "newbalance":
            acct.ending = value
            return
        elif label in SUMMARY_LABELS:
            key = SUMMARY_LABELS[label]
            acct.add_summary(key, label, abs(value), "credit" if key in CREDIT_KEYS else "debit")
        else:
            raise ParseError("summary", i, "unknown summary row")
    raise ParseError("summary", 0, "new balance not found")


def parse_lines(lines: Sequence[Line]) -> Statement:
    period = _period(lines)
    acct = AccountBuilder("Citi credit card", "card", _last4(lines), period)
    _summary(lines, acct)
    table = crop([ln for ln in lines if ln.page > 0], _MARGIN_X_MIN, _TABLE_X_MAX)
    start = next((i for i, ln in enumerate(table) if norm(ln.text) == _START), None)
    if start is None:
        if any(line.amount for line in acct.summary) or acct.beginning != acct.ending:
            raise ParseError("transactions", 0, "table header not found")
        return statement(BANK, LAYOUT_ID, period, [acct])  # no activity this period
    section: str | None = None
    pending: tuple[int, list[str], date, date | None] | None = None  # row awaiting its amount
    last_row = False
    for i in range(start + 1, len(table)):
        ln = table[i]
        key = norm(ln.text)
        if _END.match(key):
            break
        words = ln.words
        value, used = tail_amount(words)
        if key in SECTIONS:
            if pending is not None:
                raise ParseError("transactions", i, "row without amount")
            section = acct.section(SECTIONS[key])
            last_row = False
            continue
        label = (
            norm(" ".join(w.text for w in words[: len(words) - used])) if value is not None else key
        )
        if key == "datedescriptionamount":
            continue  # column header repeated inside the Fees/Interest blocks
        if label.startswith("total") and label.endswith(("forthisperiod", "inthisbillingperiod")):
            if value is not None and section is not None:
                acct.printed_totals[section] = abs(value)
            last_row = False
            continue
        d0 = md_in_period(words[0].text, period, 120)
        d1 = md_in_period(words[1].text, period, 120) if len(words) > 1 else None
        if d0 is not None:
            if pending is not None:
                raise ParseError("transactions", i, "row without amount")
            if section is None:
                raise ParseError("transactions", i, "row before section heading")
            sale, post = (d0, d1) if d1 is not None else (None, d0)
            body = words[
                (2 if d1 is not None else 1) : len(words) - used if value is not None else None
            ]
            desc = [" ".join(w.text for w in body)]
            if value is None:
                pending = (i, desc, post, sale)
                continue
            acct.add(
                section,
                post,
                value,
                "credit" if value < 0 else "debit",
                desc,
                transaction_date=sale,
            )
            last_row = True
            continue
        if pending is not None:
            _, desc, post, sale = pending
            if value is None:
                desc.append(ln.text)
                continue
            desc.append(" ".join(w.text for w in words[: len(words) - used]))
            assert section is not None
            acct.add(
                section,
                post,
                value,
                "credit" if value < 0 else "debit",
                desc,
                transaction_date=sale,
            )
            pending = None
            last_row = True
            continue
        if value is not None and len(words) == used and section is not None:
            # Fees/Interest blocks print the period total on its own line above the
            # "TOTAL ... FOR THIS PERIOD" label.
            acct.printed_totals[section] = abs(value)
            last_row = False
            continue
        if has_amount(words):
            raise ParseError("transactions", i, "amount outside a transaction row")
        if last_row and words[0].x0 > 110.0:
            acct.extend_description(ln.text)
            continue
        last_row = False  # cardholder name lines, page furniture
    if pending is not None:
        raise ParseError("transactions", pending[0], "row without amount")
    return statement(BANK, LAYOUT_ID, period, [acct])
