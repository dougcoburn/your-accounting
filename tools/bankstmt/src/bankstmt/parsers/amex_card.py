"""American Express card statements (e.g. Morgan Stanley Platinum Card).

Layout ``amex.credit_card``. Page 1 prints "Closing Date MM/DD/YY", "Account
Ending N-NNNNN" and, in the right column, an "Account Total" summary (Previous
Balance, Payments/Credits, New Charges, New Cash Advances, Fees, Interest Charged,
New Balance). "Days in Billing Period: N" gives the opening date. The Detail part
lists "Payments", "Credits", "New Charges" (per card member), "Fees" and "Interest
Charged" with rows ``MM/DD/YY[*] DESCRIPTION ... AMOUNT``; credits print with a
leading minus and Pay Over Time rows carry a trailing diamond. Balances are
positive when owed.
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from datetime import timedelta

from bankstmt.model import Period, Statement
from bankstmt.parsers.common import (
    AccountBuilder,
    ParseError,
    crop,
    has_amount,
    mdy,
    norm,
    statement,
    tail_amount,
)
from bankstmt.words import Line, Word

LAYOUT_ID = "amex.credit_card"
BANK = "amex"
DEDUPE = False
ANCHORS = ("americanexpress", "closingdate", "accountending", "totalnewcharges")
NONE_OF = ("*start*",)

SUMMARY_LABELS = {
    "payments/credits": "payments_and_credits",
    "newcharges": "new_charges",
    "newcashadvances": "cash_advances",
    "fees": "fees",
    "interestcharged": "interest_charged",
}
SUMMARY_KEYS = tuple(SUMMARY_LABELS.values())
CREDIT_KEYS = frozenset({"payments_and_credits"})

SECTIONS = {
    "payments": "Payments",
    "credits": "Credits",
    "newcharges": "New Charges",
    "fees": "Fees",
    "interestcharged": "Interest Charged",
}
_DIAMOND = "\u29eb"
# Legend printed right of some section headings (after the diamond glyph).
_LEGEND = "-payovertimeand/orcashadvanceactivity"
_CLOSING = re.compile(r"closingdate(\d{2}/\d{2}/\d{2})")
_ENDING = re.compile(r"accountending([\d-]{5,})")
_DAYS = re.compile(r"daysinbillingperiod:(\d{1,2})")
_END = re.compile(r"^(\d{4}feesandinteresttotalsyear-to-date|interestchargecalculation)$")


def _clean(words: Sequence[Word]) -> list[Word]:
    out = []
    for w in words:
        t = w.text.replace(_DIAMOND, "")
        if t:
            out.append(Word(t, w.x0, w.x1, w.top, w.bottom, w.page))
    return out


def _one(lines: Sequence[Line], rx: re.Pattern[str], what: str) -> str:
    found = {m.group(1) for ln in lines if (m := rx.search(norm(ln.text)))}
    if len(found) != 1:
        raise ParseError("header", 0, f"{what} not found")
    return found.pop()


def _summary(lines: Sequence[Line], acct: AccountBuilder) -> None:
    page0 = [ln for ln in lines if ln.page == 0]
    head = next(
        (
            (i, w.x0)
            for i, ln in enumerate(page0)
            for j, w in enumerate(ln.words[:-1])
            if w.text == "Account" and ln.words[j + 1].text == "Total"
        ),
        None,
    )
    if head is None:
        raise ParseError("summary", 0, "account total not found")
    for i, ln in enumerate(crop(page0[head[0] + 1 :], head[1] - 5.0)):
        words = _clean(ln.words)
        value, used = tail_amount(words)
        if value is None:
            continue
        label = norm(" ".join(w.text for w in words[: len(words) - used]))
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
    closing = mdy(_one(lines, _CLOSING, "closing date"))
    days = int(_one(lines, _DAYS, "billing days"))
    if closing is None or not 20 <= days <= 40:
        raise ParseError("header", 0, "invalid billing period")
    period = Period(closing - timedelta(days=days - 1), closing)
    digits = re.sub(r"\D", "", _one(lines, _ENDING, "account number"))
    acct = AccountBuilder("American Express card", "card", digits[-4:], period)
    _summary(lines, acct)
    start = next(
        (
            i
            for i, ln in enumerate(lines)
            if norm(ln.text).startswith("detail*indicatespostingdate")
        ),
        None,
    )
    if start is None:
        raise ParseError("transactions", 0, "detail heading not found")
    section: str | None = None
    last_row = False
    in_summary = False  # a "Summary" box (per-cardmember subtotals) before the detail rows
    for i in range(start + 1, len(lines)):
        ln = lines[i]
        words = _clean(ln.words)
        if not words:
            continue
        key = norm(" ".join(w.text for w in words))
        if _END.match(key):
            break
        if key == "summary":
            in_summary = True
            last_row = False
            continue
        if in_summary:
            if key.startswith(("totalnewcharges", "totalpaymentsandcredits")):
                in_summary = False
            continue
        value, used = tail_amount(words)
        label = norm(" ".join(w.text for w in words[: len(words) - used]))
        if value is None and label.endswith(_LEGEND) and label[: -len(_LEGEND)] in SECTIONS:
            label = key = label[: -len(_LEGEND)]  # "Fees ⧫ - Pay Over Time ... activity"
        if value is not None and label in SECTIONS:  # never: headings carry no amount
            raise ParseError("transactions", i, "amount on a section heading")
        if (
            label in SECTIONS
            or (key.startswith("payments") and key.endswith("amount"))
            or (key.startswith("credits") and key.endswith("amount"))
        ):
            section = acct.section(SECTIONS[label if label in SECTIONS else key[: -len("amount")]])
            last_row = False
            continue
        if key.startswith("totalnewcharges"):
            last_row = False  # New Charges summary (Pay In Full / Pay Over Time / Total)
            continue
        if label.startswith("total") and label.endswith("forthisperiod") and value is not None:
            if section is not None:
                acct.printed_totals[section] = abs(value)
            last_row = False
            continue
        day = mdy(words[0].text)
        if day is not None and value is not None and len(words) - used >= 2:
            if section is None:
                raise ParseError("transactions", i, "row before section heading")
            if not period.start - timedelta(days=62) <= day <= period.end:
                raise ParseError("transactions", i, "row date outside statement period")
            desc = " ".join(w.text for w in words[1 : len(words) - used])
            acct.add(section, day, value, "credit" if value < 0 else "debit", [desc])
            last_row = True
            continue
        if has_amount(words):
            raise ParseError("transactions", i, "amount outside a transaction row")
        if last_row and words[0].x0 > 90.0 and ln.page == lines[i - 1].page:
            acct.extend_description(" ".join(w.text for w in words))
            continue
        last_row = False
    return statement(BANK, LAYOUT_ID, period, [acct])
