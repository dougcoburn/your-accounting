"""PayPal account statements (monthly activity PDF).

Layout ``paypal.account``. Header "Statement Period <Mon D, YYYY> - <Mon D,
YYYY>"; ACCOUNT ACTIVITY rows ``MM/DD/YYYY DESCRIPTION USD AMOUNT FEES TOTAL``.
A payment funded straight from a bank prints the funding source on an indented
sub-line ending in the funded amount; it is emitted as its own credit row
("Funding: ..."). Card funding prints as a separate "General Credit Card Deposit"
row. The statement prints no balances: the account holds no PayPal balance, so it
opens and closes at 0.00 and every row plus its funding must net to zero.
``terms`` records ``balances_printed = no`` so consumers know the 0.00 endpoints
are implied, not printed. The account key is ``paypal`` (no account number).
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from datetime import date
from decimal import Decimal

from bankstmt.model import Period, Statement
from bankstmt.parsers.common import AccountBuilder, ParseError, has_amount, mdy, money, statement
from bankstmt.words import Line, Word

LAYOUT_ID = "paypal.account"
BANK = "paypal"
DEDUPE = False
ANCHORS = ("paypalaccountid", "accountactivity", "datedescriptioncurrencyamountfeestotal*")
NONE_OF = ("*start*",)
SUMMARY_KEYS: tuple[str, ...] = ()
CREDIT_KEYS: frozenset[str] = frozenset()

_MONTHS = {
    m: i
    for i, m in enumerate(
        ("jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"), 1
    )
}
_PERIOD = re.compile(
    r"^([A-Z][a-z]{2}) (\d{1,2}), (\d{4}) - ([A-Z][a-z]{2}) (\d{1,2}),(?: (\d{4}))?(?: |$)"
)
_FUNDING = re.compile(r"\bx-(\d{4})$")
SECTION = "Account Activity"


def _period(lines: Sequence[Line]) -> Period:
    found = set()
    for k, ln in enumerate(lines):
        m = _PERIOD.match(ln.text)
        if m:
            end_year = m[6]
            if end_year is None:  # wrapped onto the next line by the e-mail column
                nxt = lines[k + 1].words[0].text if k + 1 < len(lines) else ""
                if not re.fullmatch(r"\d{4}", nxt):
                    raise ParseError("header", k, "statement period year not found")
                end_year = nxt
            try:
                a = date(int(m[3]), _MONTHS[m[1].lower()], int(m[2]))
                b = date(int(end_year), _MONTHS[m[4].lower()], int(m[5]))
            except (KeyError, ValueError):
                raise ParseError("header", 0, "invalid statement period") from None
            found.add((a, b))
    if len(found) != 1:
        raise ParseError("header", 0, "statement period not found")
    a, b = found.pop()
    if a > b:
        raise ParseError("header", 0, "invalid statement period")
    return Period(a, b)


_PARTIAL_DATE = re.compile(r"^\d{2}/\d{2}/\d{3}$")


def _join_wrapped_dates(lines: Sequence[Line]) -> list[Line]:
    """A narrow DATE column can wrap the year's last digit onto the next line."""
    out = list(lines)
    for k in range(len(out) - 1):
        first = out[k].words[0]
        if not _PARTIAL_DATE.match(first.text):
            continue
        nxt = out[k + 1]
        tail = nxt.words[0]
        if not (tail.text.isdigit() and len(tail.text) == 1 and abs(tail.x0 - first.x0) < 5.0):
            continue
        joined = Word(
            first.text + tail.text, first.x0, first.x1, first.top, first.bottom, first.page
        )
        out[k] = Line(out[k].page, out[k].top, (joined, *out[k].words[1:]))
        rest = nxt.words[1:]
        out[k + 1] = (
            Line(nxt.page, rest[0].top, rest)
            if rest
            else Line(
                nxt.page, nxt.top, (Word("", tail.x0, tail.x0, tail.top, tail.bottom, tail.page),)
            )
        )
    return out


def parse_lines(lines: Sequence[Line]) -> Statement:
    period = _period(lines)
    acct = AccountBuilder("PayPal balance", "deposit", None, period, account_key="paypal")
    acct.beginning = Decimal("0.00")
    acct.ending = Decimal("0.00")
    acct.terms.append(("balances_printed", "no"))
    section = acct.section(SECTION)
    in_table = False
    last: date | None = None
    lines = _join_wrapped_dates(lines)
    for i, ln in enumerate(lines):
        words = ln.words
        texts = [w.text for w in words]
        if texts[:2] == ["DATE", "DESCRIPTION"]:
            in_table = True
            last = None
            continue
        if not in_table:
            continue
        if texts and texts[0].startswith("*For"):
            in_table = False
            continue
        if texts == [""]:
            continue
        day = mdy(texts[0]) if texts else None
        if day is not None:
            if len(words) < 6 or texts[-4] != "USD":
                raise ParseError("activity", i, "row without currency, amount, fees and total")
            amount, fee, total = (money(t) for t in texts[-3:])
            if amount is None or fee is None or total is None:
                raise ParseError("activity", i, "row without amount, fees and total")
            if amount + fee != total:
                raise ParseError("activity", i, "total is not amount plus fees")
            if not period.start <= day <= period.end:
                raise ParseError("activity", i, "row date outside period")
            desc = " ".join(texts[1:-4])
            if total != 0:
                acct.add(section, day, total, "credit" if total > 0 else "debit", [desc])
            last = day
            continue
        if has_amount(words):
            m = _FUNDING.search(" ".join(texts[:-1]))
            value = money(texts[-1])
            if last is None or m is None or value is None or value <= 0:
                raise ParseError("activity", i, "amount outside a transaction row")
            acct.add(
                section,
                last,
                value,
                "credit",
                ["Funding: " + " ".join(texts[:-1])],
            )
            continue
        if last is not None and acct.rows and not texts[0].startswith(("ID:", "Ref")):
            if texts != ["USD"]:
                acct.extend_description(ln.text)
    return statement(BANK, LAYOUT_ID, period, [acct])
