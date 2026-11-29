"""Morgan Stanley Wealth Management client statements (CashPlus, Active Assets).

Layout ``morgan_stanley.client_statement``. One PDF holds one or more accounts
(a household statement repeats every account). Each account's pages carry an
"Account Summary <NNN-NNNNNN-NNN>" or "Account Detail <NNN-NNNNNN-NNN>" header.
The ledger is the account's cash (Cash, BDP, MMFs): the CASH FLOW box prints
OPENING and CLOSING CASH, BDP, MMFs (This Period column first), and CASH FLOW
ACTIVITY BY DATE lists rows ``M/D [M/D] TYPE DESCRIPTION ... CREDITS/(DEBITS)``
closed by "NET CREDITS/(DEBITS)", which must equal the row sum. Sweeps between
cash and the bank deposit program stay inside that one balance and are not rows.
Total account value (cash plus holdings) is recorded in ``terms``.
"""

from __future__ import annotations

import calendar
import re
from collections.abc import Sequence
from datetime import date
from decimal import Decimal

from bankstmt.model import Period, Statement
from bankstmt.parsers.common import (
    AccountBuilder,
    ParseError,
    has_amount,
    md_in_period,
    money,
    statement,
)
from bankstmt.reconcile import ReconciliationError, ReconciliationFailure
from bankstmt.words import Line

LAYOUT_ID = "morgan_stanley.client_statement"
BANK = "morgan_stanley"
DEDUPE = False
ANCHORS = ("clientstatement", "morganstanley", "openingcash,bdp,mmfs", "closingcash,bdp,mmfs")
NONE_OF = ("*start*",)
SUMMARY_KEYS: tuple[str, ...] = ()
CREDIT_KEYS: frozenset[str] = frozenset()
NET_ACTIVITY = "net_activity"

_MONTHS = {calendar.month_name[i]: i for i in range(1, 13)}
_PERIOD_1 = re.compile(r"For the Period ([A-Z][a-z]+) (\d{1,2})-(\d{1,2}), (\d{4})")
_PERIOD_2 = re.compile(
    r"For the Period ([A-Z][a-z]+) (\d{1,2}),? (\d{4})? ?- ?([A-Z][a-z]+) (\d{1,2}), (\d{4})"
)
_ACCOUNT_HDR = re.compile(r"^Account (?:Summary|Detail) (\d{3}-\d{6}-\d{3})\b")
_PRODUCTS = ("Platinum CashPlus Account", "Active Assets Account")
SECTION = "Cash Flow Activity"


def _period(lines: Sequence[Line]) -> Period:
    found: set[tuple[date, date]] = set()
    for ln in lines:
        if m := _PERIOD_1.search(ln.text):
            mo = _MONTHS.get(m[1])
            if mo is None:
                raise ParseError("header", 0, "invalid statement period")
            found.add((date(int(m[4]), mo, int(m[2])), date(int(m[4]), mo, int(m[3]))))
        elif m := _PERIOD_2.search(ln.text):
            m1, m2 = _MONTHS.get(m[1]), _MONTHS.get(m[4])
            if m1 is None or m2 is None:
                raise ParseError("header", 0, "invalid statement period")
            y2 = int(m[6])
            y1 = int(m[3]) if m[3] else (y2 if m1 <= m2 else y2 - 1)
            found.add((date(y1, m1, int(m[2])), date(y2, m2, int(m[5]))))
    if len(found) != 1:
        raise ParseError("header", 0, "statement period not found")
    a, b = found.pop()
    if a > b:
        raise ParseError("header", 0, "invalid statement period")
    return Period(a, b)


def _after_label(ln: Line, label: str) -> Decimal | None:
    """First amount printed after ``label`` on the line (This Period column)."""
    words = ln.words
    n = len(label.split())
    for j in range(len(words) - n):
        if " ".join(w.text for w in words[j : j + n]) == label:
            for w in words[j + n :]:
                v = money(w.text)
                if v is not None:
                    return v
                if w.text in ("—", "-"):
                    return Decimal("0.00")
            return None
    return None


def _blocks(lines: Sequence[Line]) -> dict[str, list[Line]]:
    """Lines of each account, keyed by printed account number, in document order."""
    out: dict[str, list[Line]] = {}
    current: str | None = None
    for ln in lines:
        m = _ACCOUNT_HDR.match(ln.text)
        if m:
            current = m.group(1)
            out.setdefault(current, [])
            continue
        if ln.text.startswith("CLIENT STATEMENT"):
            continue
        if current is not None:
            out[current].append(ln)
    return out


def _account(
    number: str, lines: list[Line], period: Period, all_lines: Sequence[Line]
) -> AccountBuilder:
    product = next(
        (p for p in _PRODUCTS if any(p in ln.text for ln in all_lines)), "Morgan Stanley account"
    )
    for p in _PRODUCTS:  # prefer the product printed next to this account's header
        if any(p in ln.text for ln in lines):
            product = p
            break
    # Morgan Stanley numbers print as BBB-AAAAAA-CCC; the account is identified by
    # the middle group (aggregators show its last four), not the trailing suffix.
    acct = AccountBuilder(product, "deposit", number.split("-")[1][-4:], period)
    section = acct.section(SECTION)
    for ln in lines:
        if acct.beginning is None:
            acct.beginning = _after_label(ln, "OPENING CASH, BDP, MMFs")
        if acct.ending is None:
            acct.ending = _after_label(ln, "CLOSING CASH, BDP, MMFs")
        if "TOTAL BEGINNING VALUE" in ln.text and not any(
            k == "total_beginning_value" for k, _ in acct.terms
        ):
            v = _after_label(ln, "TOTAL BEGINNING VALUE")
            if v is not None:
                acct.terms.append(("total_beginning_value", f"{v:.2f}"))
        if "TOTAL ENDING VALUE" in ln.text and not any(
            k == "total_ending_value" for k, _ in acct.terms
        ):
            v = _after_label(ln, "TOTAL ENDING VALUE")
            if v is not None:
                acct.terms.append(("total_ending_value", f"{v:.2f}"))
    starts = [i for i, ln in enumerate(lines) if ln.text.startswith("CASH FLOW ACTIVITY BY DATE")]
    if len(starts) > 1:
        raise ParseError("activity", starts[1], "duplicate activity section")
    if not starts:
        return acct
    last_row = False
    net: Decimal | None = None
    for i in range(starts[0] + 1, len(lines)):
        ln = lines[i]
        words = ln.words
        if ln.text.startswith("NET CREDITS/(DEBITS)"):
            net = money(words[-1].text)
            if net is None:
                raise ParseError("activity", i, "net credits/debits without amount")
            break
        day = md_in_period(words[0].text, period, 10) if words[0].x0 < 60 else None
        value = money(words[-1].text) if words[-1].x0 > 650 else None
        if day is not None and value is not None:
            first = 2 if len(words) > 2 and md_in_period(words[1].text, period, 10) else 1
            desc = " ".join(w.text for w in words[first:-1])
            acct.add(section, day, value, "credit" if value > 0 else "debit", [desc])
            last_row = True
            continue
        if day is not None:
            raise ParseError("activity", i, "row without amount")
        if has_amount(words) and words[-1].x0 > 650:
            raise ParseError("activity", i, "amount outside a transaction row")
        if last_row and words[0].x0 > 100:
            acct.extend_description(ln.text)
            continue
        last_row = False  # repeated column headers on a continued page
    if net is None:
        raise ParseError("activity", len(lines), "net credits/debits not found")
    rows_net = sum(
        (r.amount if r.direction == "credit" else -r.amount for r in acct.rows), Decimal(0)
    )
    if rows_net != net:
        raise ReconciliationError([ReconciliationFailure(NET_ACTIVITY, 0)])
    return acct


def parse_lines(lines: Sequence[Line]) -> Statement:
    period = _period(lines)
    blocks = _blocks(lines)
    if not blocks:
        raise ParseError("header", 0, "no account header found")
    accounts = [_account(num, blk, period, lines) for num, blk in blocks.items()]
    return statement(BANK, LAYOUT_ID, period, accounts)
