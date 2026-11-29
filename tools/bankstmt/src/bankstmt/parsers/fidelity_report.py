"""Fidelity Investment Report (monthly, one PDF for every account in a household).

Layout ``fidelity.investment_report``. Each page carries "Account # <number>"
and an ownership line ("... - INDIVIDUAL", "- ROTH IRA", "- TRADITIONAL IRA",
"- HEALTH SAVINGS ACCOUNT"). Per account the ledger is the core (cash sweep)
position: the closing core balance is "Total Core Account" and the opening core
balance is that minus "Total Core Fund Activity". Rows are every Activity section
except Core Fund Activity (which only mirrors them in the core): Deposits,
Withdrawals, Contributions, Distributions, Dividends/Interest/Other Income,
Securities Bought & Sold, Exchanges, Transfers, Fees and Charges, Other Activity.
Each section's printed "Total ..." must equal its rows. Total account value
(Beginning/Ending Account Value) goes to ``terms`` and must satisfy the page's
own equation (beginning + additions + subtractions + change in investment value =
ending).
"""

from __future__ import annotations

import calendar
import re
from collections.abc import Sequence
from dataclasses import dataclass, field
from datetime import date
from decimal import Decimal

from bankstmt.model import Period, Statement
from bankstmt.parsers.common import (
    AccountBuilder,
    ParseError,
    crop,
    has_amount,
    md_in_period,
    money,
    statement,
)
from bankstmt.reconcile import ReconciliationError, ReconciliationFailure
from bankstmt.words import Line

LAYOUT_ID = "fidelity.investment_report"
BANK = "fidelity"
DEDUPE = False
ANCHORS = ("investmentreport", "fidelity", "beginningaccountvalue", "endingaccountvalue")
NONE_OF = ("*start*",)
SUMMARY_KEYS: tuple[str, ...] = ()
CREDIT_KEYS: frozenset[str] = frozenset()
SECTION_TOTAL_NET = "section_total_net"
VALUE_EQUATION = "value_equation"

_MONTHS = {calendar.month_name[i]: i for i in range(1, 13)}
_PERIOD = re.compile(r"^([A-Z][a-z]+) (\d{1,2}), (\d{4}) - ([A-Z][a-z]+) (\d{1,2}), (\d{4})$")
_ACCOUNT = re.compile(r"Account # ([A-Z0-9]{3}-\d{6})$")
_X_MAX = 730.0  # right-margin control codes start past this
_AMOUNT_X_MIN = 590.0
ACTIVITY_SECTIONS = (
    "Securities Bought & Sold",
    "Dividends, Interest & Other Income",
    "Deposits",
    "Withdrawals",
    "Contributions",
    "Distributions",
    "Exchanges In",
    "Exchanges Out",
    "Transfers Between Fidelity Accounts",
    "Fees and Charges",
    "Other Activity In",
    "Other Activity Out",
    "Short Activity",
)
CORE = "Core Fund Activity"
_OTHER_HEADINGS = ("Holdings", "Activity", "Core Account", "Account Summary", "Income Summary")
_PRODUCTS = (
    ("- ROTH IRA", "Fidelity Roth IRA"),
    ("- TRADITIONAL IRA", "Fidelity Traditional IRA"),
    ("- HEALTH SAVINGS ACCOUNT", "Fidelity HSA"),
    ("- INDIVIDUAL", "Fidelity individual account"),
)


@dataclass
class _Acct:
    number: str
    product: str = "Fidelity account"
    core_end: Decimal | None = None
    core_delta: Decimal | None = None
    begin_value: Decimal | None = None
    end_value: Decimal | None = None
    additions: Decimal = Decimal(0)
    subtractions: Decimal = Decimal(0)
    change: Decimal | None = None
    rows: list[tuple[str, date, Decimal, list[str]]] = field(default_factory=list)
    totals: dict[str, Decimal] = field(default_factory=dict)


def _period(lines: Sequence[Line]) -> Period:
    found = set()
    for ln in lines:
        if m := _PERIOD.match(ln.text):
            m1, m2 = _MONTHS.get(m[1]), _MONTHS.get(m[4])
            if m1 is None or m2 is None:
                raise ParseError("header", 0, "invalid statement period")
            found.add((date(int(m[3]), m1, int(m[2])), date(int(m[6]), m2, int(m[5]))))
    if len(found) != 1:
        raise ParseError("header", 0, "statement period not found")
    a, b = found.pop()
    if a > b:
        raise ParseError("header", 0, "invalid statement period")
    return Period(a, b)


def _first_value(ln: Line, skip_words: int) -> Decimal | None:
    for w in ln.words[skip_words:]:
        v = money(w.text)
        if v is not None:
            return v
        if w.text in ("-", "--"):
            return Decimal("0.00")
    return None


def _heading(text: str) -> str | None:
    for h in (*ACTIVITY_SECTIONS, CORE):
        if text == h or text == f"{h} (continued)":
            return h
    return None


def parse_lines(lines: Sequence[Line]) -> Statement:
    period = _period(lines)
    lines = crop(lines, 0.0, _X_MAX)
    accts: dict[str, _Acct] = {}
    cur: _Acct | None = None
    section: str | None = None
    last_row = False
    for i, ln in enumerate(lines):
        text = ln.text
        words = ln.words
        if m := _ACCOUNT.search(text):
            cur = accts.setdefault(m.group(1), _Acct(m.group(1)))
            nxt = lines[i + 1].text if i + 1 < len(lines) else ""
            for marker, product in _PRODUCTS:
                if marker in nxt:
                    cur.product = product
                    break
            last_row = False
            continue
        if cur is None:
            continue
        # Account Summary rows (left column; the right column holds holdings).
        left = [w for w in words if w.x0 < 370.0]
        ltext = " ".join(w.text for w in left)
        if ltext.startswith("Beginning Account Value") and cur.begin_value is None:
            cur.begin_value = _first_value(Line(ln.page, ln.top, tuple(left)), 3)
        elif (
            ltext.startswith("Ending Account Value")
            and "Incl." not in ltext
            and cur.end_value is None
        ):
            cur.end_value = _first_value(Line(ln.page, ln.top, tuple(left)), 3)
        elif ltext.startswith(("Additions ", "Subtractions ")) and left:
            v = _first_value(Line(ln.page, ln.top, tuple(left)), 1)
            if v is not None:
                if ltext.startswith("Additions"):
                    cur.additions = v
                else:
                    cur.subtractions = v
        elif ltext.startswith("Change in Investment Value") and cur.change is None:
            cur.change = _first_value(Line(ln.page, ln.top, tuple(left)), 4)
        if text.startswith("Total Core Account") and cur.core_end is None:
            cur.core_end = _first_value(ln, 3)
            continue
        head = _heading(text)
        if head is not None:
            section = head
            last_row = False
            continue
        if text in _OTHER_HEADINGS:
            section = None
            last_row = False
            continue
        if section is None:
            continue
        if text.startswith(("Total Securities Bought", "Total Securities Sold")):
            last_row = False  # sub-totals; the section closes on its Net line
            continue
        if text.startswith("Total ") or text.startswith("Net Securities Bought & Sold"):
            v = money(words[-1].text)
            if v is None:
                raise ParseError("activity", i, "section total without amount")
            if section == CORE:
                cur.core_delta = v
            else:
                cur.totals[section] = cur.totals.get(section, Decimal(0)) + v
            section = None
            last_row = False
            continue
        if section == CORE:
            continue  # mirrors the other sections inside the core position
        day = md_in_period(words[0].text, period, 10) if words[0].x0 < 45.0 else None
        amount = money(words[-1].text) if words[-1].x0 >= _AMOUNT_X_MIN else None
        if day is not None:
            if amount is None:
                raise ParseError("activity", i, "row without amount")
            body = [
                w.text for w in words[1:-1] if w.x0 < _AMOUNT_X_MIN - 150.0 or money(w.text) is None
            ]
            cur.rows.append((section, day, amount, [" ".join(body)]))
            last_row = True
            continue
        if amount is not None or (has_amount(words) and words[-1].x0 >= _AMOUNT_X_MIN):
            raise ParseError("activity", i, "amount outside a transaction row")
        if last_row and words[0].x0 > 60.0:
            cur.rows[-1][3].append(text)
            continue
        last_row = False
    builders: list[AccountBuilder] = []
    for a in accts.values():
        if a.begin_value is None or a.end_value is None:
            raise ParseError("summary", 0, "account value not found")
        change = a.change or Decimal(0)
        if a.begin_value + a.additions + a.subtractions + change != a.end_value:
            raise ReconciliationError([ReconciliationFailure(VALUE_EQUATION, len(builders))])
        b = AccountBuilder(a.product, "deposit", a.number[-4:], period)
        b.ending = a.core_end if a.core_end is not None else Decimal("0.00")
        b.beginning = b.ending - (a.core_delta or Decimal(0))
        b.terms += [
            ("total_beginning_value", f"{a.begin_value:.2f}"),
            ("total_ending_value", f"{a.end_value:.2f}"),
            ("ledger", "core position"),
        ]
        for sec in dict.fromkeys(s for s, *_ in a.rows):
            net = sum((r[2] for r in a.rows if r[0] == sec), Decimal(0))
            if a.totals.get(sec) != net:
                raise ReconciliationError([ReconciliationFailure(SECTION_TOTAL_NET, len(builders))])
        for sec, day, amount, desc in a.rows:
            b.add(b.section(sec), day, amount, "credit" if amount > 0 else "debit", desc)
        builders.append(b)
    if not builders:
        raise ParseError("header", 0, "no account found")
    return statement(BANK, LAYOUT_ID, period, builders)
