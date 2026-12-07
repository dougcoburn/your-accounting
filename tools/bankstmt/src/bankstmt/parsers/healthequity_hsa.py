"""HealthEquity Health Savings Account statements.

Layout ``healthequity.hsa``. Header: "Account Number: N", "Period: MM/DD/YY
through MM/DD/YY". One ledger: "Beginning Balance", rows ``MM/DD/YYYY DESCRIPTION
AMOUNT BALANCE`` (withdrawals in parentheses; the month-end interest credit
prints with no description), "Ending Balance". The interest-tier
and fee tables printed between rows are informational (every line with "%" or a
"Total" label); the running balance must chain row to row.
"""

from __future__ import annotations

import re
from collections.abc import Sequence

from bankstmt.model import Period, Statement
from bankstmt.parsers.common import (
    AccountBuilder,
    ParseError,
    has_amount,
    mdy,
    money,
    norm,
    statement,
    tail_amount,
)
from bankstmt.words import Line

LAYOUT_ID = "healthequity.hsa"
BANK = "healthequity"
DEDUPE = False
ANCHORS = ("healthequity", "healthsavingsaccount", "beginningbalance", "endingbalance")
NONE_OF = ("*start*", "investmentreport")
SUMMARY_KEYS: tuple[str, ...] = ()
CREDIT_KEYS: frozenset[str] = frozenset()

_PERIOD = re.compile(r"period:(\d{2}/\d{2}/\d{2})through(\d{2}/\d{2}/\d{2})")
_ACCOUNT = re.compile(r"accountnumber:(\d{4,})")
SECTION = "Account Statement"


def parse_lines(lines: Sequence[Line]) -> Statement:
    periods = {m.groups() for ln in lines if (m := _PERIOD.search(norm(ln.text)))}
    accounts = {m.group(1) for ln in lines if (m := _ACCOUNT.search(norm(ln.text)))}
    if len(periods) != 1 or len(accounts) != 1:
        raise ParseError("header", 0, "period or account number not found")
    a, b = periods.pop()
    start, end = mdy(a), mdy(b)
    if start is None or end is None or start > end:
        raise ParseError("header", 0, "invalid period")
    period = Period(start, end)
    acct = AccountBuilder("HealthEquity HSA", "deposit", accounts.pop()[-4:], period)
    section = acct.section(SECTION)
    last_row = False
    for i, ln in enumerate(lines):
        words = ln.words
        key = norm(ln.text)
        value, used = tail_amount(words)
        if key.startswith("beginningbalance") and value is not None:
            acct.beginning = value
            continue
        if key.startswith("endingbalance") and value is not None:
            acct.ending = value
            break
        day = mdy(words[0].text)
        if day is not None and len(words) >= 3:
            amount = money(words[-2].text)
            balance = money(words[-1].text)
            if amount is None or balance is None:
                raise ParseError("ledger", i, "row without amount and balance")
            if acct.beginning is None:
                raise ParseError("ledger", i, "row before beginning balance")
            if not start <= day <= end:
                raise ParseError("ledger", i, "row date outside period")
            desc = " ".join(w.text for w in words[1:-2])
            if not desc:
                # The monthly interest credit prints with an empty description.
                desc = "Interest" if amount > 0 and day == end else "(no description printed)"
            acct.add(
                section,
                day,
                amount,
                "debit" if amount < 0 else "credit",
                [desc],
                running_balance=balance,
            )
            last_row = True
            continue
        if acct.beginning is None:
            continue
        if has_amount(words):
            if "%" in key or key.startswith("total") or "total" in key:
                last_row = False  # interest-tier / fee summary tables
                continue
            raise ParseError("ledger", i, "amount outside a transaction row")
        if last_row and words[0].x0 > lines[i - 1].words[0].x0 + 10:
            acct.extend_description(ln.text)
            continue
        last_row = False
    return statement(BANK, LAYOUT_ID, period, [acct])
