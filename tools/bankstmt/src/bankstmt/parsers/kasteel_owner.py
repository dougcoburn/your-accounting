"""Kasteel Property Management owner statements (rental property cash ledger).

Layout ``kasteel.owner_statement``. Header "Owner Statement" with the period
"<Mon DD, YYYY> - <Mon DD, YYYY>". Transactions: "Beginning Cash Balance as of
MM/DD/YYYY", rows ``MM/DD/YYYY TYPE REFERENCE DESCRIPTION CASH-IN|CASH-OUT
BALANCE`` (payee names wrap above and below the dated line and are not kept),
"Ending Cash Balance" and a "Total" line with the Cash In and Cash Out totals.
The account is the owner's cash held by the manager (key ``kasteel-owner``; the
statement prints no account number).
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from datetime import date
from typing import Literal

from bankstmt.model import Period, Statement
from bankstmt.parsers.common import AccountBuilder, ParseError, has_amount, mdy, money, statement
from bankstmt.words import Line

LAYOUT_ID = "kasteel.owner_statement"
BANK = "kasteel"
DEDUPE = False
ANCHORS = ("kasteelpropertymanagement", "ownerstatement", "beginningcashbalance")
NONE_OF = ("*start*",)
SUMMARY_KEYS = ("cash_in", "cash_out")
CREDIT_KEYS = frozenset({"cash_in"})

Direction = Literal["credit", "debit"]

_MONTHS = {
    m: i
    for i, m in enumerate(
        ("jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"), 1
    )
}
_PERIOD = re.compile(r"^([A-Z][a-z]{2}) (\d{2}), (\d{4}) - ([A-Z][a-z]{2}) (\d{2}), (\d{4})$")
SECTION = "Transactions"


def _period(lines: Sequence[Line]) -> Period:
    found = set()
    for ln in lines:
        text = " ".join(w.text for w in ln.words if w.x0 > 300.0)
        if m := _PERIOD.match(text):
            try:
                a = date(int(m[3]), _MONTHS[m[1].lower()], int(m[2]))
                b = date(int(m[6]), _MONTHS[m[4].lower()], int(m[5]))
            except (KeyError, ValueError):
                raise ParseError("header", 0, "invalid statement period") from None
            found.add((a, b))
    if len(found) != 1:
        raise ParseError("header", 0, "statement period not found")
    a, b = found.pop()
    if a > b:
        raise ParseError("header", 0, "invalid statement period")
    return Period(a, b)


def parse_lines(lines: Sequence[Line]) -> Statement:
    period = _period(lines)
    acct = AccountBuilder(
        "Kasteel owner cash", "deposit", None, period, account_key="kasteel-owner"
    )
    section = acct.section(SECTION)
    hdr = next(
        (ln for ln in lines if [w.text for w in ln.words][-3:] == ["Cash", "Out", "Balance"]), None
    )
    if hdr is None:
        raise ParseError("transactions", 0, "column header not found")
    out_x = hdr.words[-3].x0  # Cash Out column: amounts ending right of this
    for i, ln in enumerate(lines):
        words = ln.words
        text = ln.text
        if text.startswith("Beginning Cash Balance"):
            acct.beginning = money(words[-1].text)
            continue
        if acct.beginning is None:
            continue
        if text.startswith("Ending Cash Balance"):
            acct.ending = money(words[-1].text)
            continue
        if text.startswith("Total ") and acct.ending is not None:
            vals = [money(w.text) for w in words[1:]]
            if len(vals) != 2 or vals[0] is None or vals[1] is None:
                raise ParseError("transactions", i, "total line without cash in and out")
            acct.add_summary("cash_in", "Cash In", vals[0], "credit")
            acct.add_summary("cash_out", "Cash Out", vals[1], "debit")
            break
        day = mdy(words[0].text) if words[0].x0 < 80.0 else None
        if day is not None:
            amount, balance = money(words[-2].text), money(words[-1].text)
            if amount is None or balance is None or len(words) < 4:
                raise ParseError("transactions", i, "row without amount and balance")
            direction: Direction = "debit" if words[-2].x1 > out_x else "credit"
            desc = " ".join(w.text for w in words[1:-2])
            acct.add(section, day, amount, direction, [desc], running_balance=balance)
            continue
        if has_amount(words):
            raise ParseError("transactions", i, "amount outside a transaction row")
    if acct.ending is None:
        raise ParseError("transactions", 0, "ending cash balance not found")
    return statement(BANK, LAYOUT_ID, period, [acct])
