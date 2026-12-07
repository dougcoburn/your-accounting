"""Rocket Mortgage statements for the loan Mr. Cooper used to service.

Layout ``mrcooper.rocket``. After the Mr. Cooper servicing moved to Rocket Mortgage
the same loan (same loan number) prints a new layout, so the bank id stays
``mrcooper`` and existing account mappings keep working. Page 1: "Loan number"
(value on the next line, same column), "Interest bearing principal balance: $N",
"Escrow balance: $N". Page 3: "Loan activity from MM/DD/YYYY to MM/DD/YYYY" whose
rows print Total, Principal, Interest, Escrow and Other columns (blank columns
omitted); rows are read exactly as ``mrcooper.mortgage`` rows.
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from decimal import Decimal

from bankstmt.model import Period, Statement
from bankstmt.parsers import mortgage
from bankstmt.parsers.common import ParseError, mdy, money, statement
from bankstmt.parsers.mrcooper_mortgage import activity
from bankstmt.words import Line

LAYOUT_ID = "mrcooper.rocket"
BANK = "mrcooper"
DEDUPE = False
ANCHORS = ("mortgageloanstatement", "rocketmortgage", "loanactivityfrom")
NONE_OF = ("*start*", "transactionactivity(")
SUMMARY_KEYS: tuple[str, ...] = ()
CREDIT_KEYS: frozenset[str] = frozenset()

_WINDOW = re.compile(r"^Loan activity from (\d{2}/\d{2}/\d{4}) to (\d{2}/\d{2}/\d{4})$")
_COLUMNS = ("Total", "Principal", "Interest", "Escrow", "Other")


def _labelled(lines: Sequence[Line], label: tuple[str, ...]) -> Decimal:
    """Money word right after the word sequence ``label`` (first match)."""
    n = len(label)
    for ln in lines:
        texts = [w.text for w in ln.words]
        for j in range(len(texts) - n):
            if tuple(texts[j : j + n]) == label and (v := money(texts[j + n])) is not None:
                return v
    raise ParseError("header", 0, "labelled value not found")


def _loan_number(lines: Sequence[Line]) -> str:
    for i, ln in enumerate(lines):
        texts = [w.text for w in ln.words]
        for j in range(len(texts) - 1):
            if texts[j : j + 2] != ["Loan", "number"]:
                continue
            x = ln.words[j].x0
            for nxt in lines[i + 1 : i + 3]:
                for w in nxt.words:
                    if abs(w.x0 - x) <= 8.0 and re.fullmatch(r"\d{6,}", w.text):
                        return w.text
    raise ParseError("header", 0, "loan number not found")


def parse_lines(lines: Sequence[Line]) -> Statement:
    heads = [i for i, ln in enumerate(lines) if _WINDOW.match(ln.text)]
    if len(heads) != 1:
        raise ParseError("activity", 0, "loan activity window not found")
    m = _WINDOW.match(lines[heads[0]].text)
    assert m is not None
    start, end = mdy(m[1]), mdy(m[2])
    if start is None or end is None or start > end:
        raise ParseError("activity", heads[0], "invalid activity window")
    loan_no = _loan_number(lines)
    principal_end = _labelled(lines, ("Interest", "bearing", "principal", "balance:"))
    escrow_end = _labelled(lines, ("Escrow", "balance:"))
    rows = activity(lines, heads[0], _COLUMNS, start, end)
    period = Period(min([start, *(r[0] for r in rows)]), end)
    accts = mortgage.builders(
        "Mr. Cooper mortgage", loan_no[-4:], period, principal_end, escrow_end, rows
    )
    return statement(BANK, LAYOUT_ID, period, accts)
