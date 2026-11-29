"""PHH Mortgage Services monthly mortgage statements.

Layout ``phh.mortgage``. "Monthly mortgage statement dated: <Month D, YYYY>",
"Account Number: N", "Outstanding Balance (not payoff amount)" and "Escrow
Balance" on page 1, and a Transaction Activity table whose rows print seven money
columns in order: Principal, Interest, Escrow, Late Charges/Fees, Other,
Optional Products, Total. See ``mortgage`` for the two-account model. The period
ends on the statement date and starts the day after the same date one month
earlier (or at the first activity row, if earlier).
"""

from __future__ import annotations

import calendar
import re
from collections.abc import Sequence
from datetime import date, timedelta
from decimal import Decimal

from bankstmt.model import Period, Statement
from bankstmt.parsers import mortgage
from bankstmt.parsers.common import (
    ParseError,
    has_amount,
    md_in_period,
    money,
    norm,
    statement,
)
from bankstmt.words import Line

LAYOUT_ID = "phh.mortgage"
BANK = "phh"
DEDUPE = False
ANCHORS = ("phhmortgage", "monthlymortgagestatementdated:", "transactionactivity")
NONE_OF = ("*start*",)
SUMMARY_KEYS: tuple[str, ...] = ()
CREDIT_KEYS: frozenset[str] = frozenset()

_MONTHS = {calendar.month_name[i].lower(): i for i in range(1, 13)}
_DATED = re.compile(r"monthlymortgagestatementdated:([a-z]+)(\d{1,2}),(\d{4})")
_ACCOUNT = re.compile(r"accountnumber:?(\d{6,})")


def _one(lines: Sequence[Line], rx: re.Pattern[str], what: str) -> re.Match[str]:
    found = {m.group(0): m for ln in lines if (m := rx.search(norm(ln.text)))}
    if len(found) != 1:
        raise ParseError("header", 0, f"{what} not found")
    return next(iter(found.values()))


def _labelled(lines: Sequence[Line], label: str) -> Decimal:
    for ln in lines:
        t = ln.text
        if t.startswith(label):
            rest = ln.words[len(label.split()) :]
            if rest and (v := money(rest[0].text)) is not None:
                return v
    raise ParseError("header", 0, "balance not found")


def parse_lines(lines: Sequence[Line]) -> Statement:
    m = _one(lines, _DATED, "statement date")
    stmt_date = date(int(m[3]), _MONTHS[m[1]], int(m[2]))
    acct_match = _one(lines, _ACCOUNT, "account number")
    last4 = acct_match.group(1)[-4:]
    prev = stmt_date.replace(day=1) - timedelta(days=1)
    start = date(prev.year, prev.month, min(stmt_date.day, prev.day)) + timedelta(days=1)
    principal_end = _labelled(lines, "Outstanding Balance (not payoff amount)")
    escrow_end = _labelled(lines, "Escrow Balance")
    head = next((i for i, ln in enumerate(lines) if ln.text == "Transaction Activity"), None)
    if head is None:
        raise ParseError("activity", 0, "transaction activity not found")
    window = Period(start - timedelta(days=62), stmt_date)
    rows = []
    for i in range(head + 1, len(lines)):
        ln = lines[i]
        words = ln.words
        day = md_in_period(words[0].text, window, 0) if words[0].x0 < 60 else None
        if day is None:
            if norm(ln.text).startswith(("posted", "date", "received")):
                continue
            if has_amount(words) or (words and md_in_period(words[0].text, window, 0)):
                raise ParseError("activity", i, "amount outside a transaction row")
            break  # table ends at the first non-row line
        amounts = [v for w in words if (v := money(w.text)) is not None]
        if len(amounts) != 7:
            raise ParseError("activity", i, "row without seven money columns")
        principal, interest, escrow, fees, other, optional, total = amounts
        first = 2 if len(words) > 1 and md_in_period(words[1].text, window, 0) else 1
        desc = " ".join(w.text for w in words[first:] if money(w.text) is None)
        note = f"interest {interest:.2f}; fees {fees + other + optional:.2f}; total {total:.2f}"
        rows.append((day, desc, principal, escrow, note))
    period = Period(min([start, *(r[0] for r in rows)]), stmt_date)
    accts = mortgage.builders("PHH mortgage", last4, period, principal_end, escrow_end, rows)
    return statement(BANK, LAYOUT_ID, period, accts)
