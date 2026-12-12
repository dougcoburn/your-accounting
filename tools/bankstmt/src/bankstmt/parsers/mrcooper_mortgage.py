"""Mr. Cooper (Nationstar) mortgage loan statements.

Layout ``mrcooper.mortgage``. Page 1: "STATEMENT DATE" (value on the next line),
"LOAN NUMBER" (value on a following line), "PRINCIPAL BALANCE" and "ESCROW
BALANCE" (values on the next line, same column) and "TRANSACTION ACTIVITY
(MM/DD/YYYY to MM/DD/YYYY)" whose rows print TOTAL, PRINCIPAL, INTEREST, ESCROW
and OTHER columns (blank columns omitted, so amounts are assigned to the nearest
header). Each row's TOTAL must equal its parts. Amounts print unsigned: a
"Reversal" row is negated and a disbursement is paid out of escrow. A row dated
up to 31 days before the window (a backdated re-application) widens the period.
See ``mortgage`` for the two-account model.
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from datetime import date, timedelta
from decimal import Decimal

from bankstmt.model import Period, Statement
from bankstmt.parsers import mortgage
from bankstmt.parsers.common import ParseError, has_amount, mdy, money, statement
from bankstmt.reconcile import ReconciliationError, ReconciliationFailure
from bankstmt.words import Line

LAYOUT_ID = "mrcooper.mortgage"
BANK = "mrcooper"
DEDUPE = False
ANCHORS = ("mortgageloanstatement", "mrcooper", "transactionactivity(")
NONE_OF = ("*start*",)
SUMMARY_KEYS: tuple[str, ...] = ()
CREDIT_KEYS: frozenset[str] = frozenset()
ROW_TOTAL = "row_total"

_WINDOW = re.compile(r"^TRANSACTION ACTIVITY \((\d{2}/\d{2}/\d{4}) to (\d{2}/\d{2}/\d{4})\)$")
_COLUMNS = ("TOTAL", "PRINCIPAL", "INTEREST", "ESCROW", "OTHER")


def _below(lines: Sequence[Line], label: str, *, digits: bool = False) -> Decimal | str:
    """Value printed under ``label`` in the same column (next non-empty lines)."""
    for i, ln in enumerate(lines):
        texts = [w.text for w in ln.words]
        n = len(label.split())
        for j in range(len(texts) - n + 1):
            if " ".join(texts[j : j + n]) != label:
                continue
            x = ln.words[j].x0
            for nxt in lines[i + 1 : i + 6]:
                for w in nxt.words:
                    if abs(w.x0 - x) > 8.0:
                        continue
                    if digits and re.fullmatch(r"\d{6,}", w.text):
                        return w.text
                    if not digits and (v := money(w.text)) is not None:
                        return v
    raise ParseError("header", 0, "labelled value not found")


_BACKDATE_DAYS = 31  # a reversal/re-application may carry an earlier effective date


def signed(desc: str, vals: dict[str, Decimal]) -> dict[str, Decimal]:
    """Signs for one row. Amounts print unsigned: a "Reversal" undoes a row, and a
    disbursement (tax, insurance, overage refund) is paid out of escrow."""
    low = desc.lower()
    out = dict(vals)
    if "reversal" in low:
        out = {c: -v for c, v in out.items()}
    if "disburs" in low and out["ESCROW"] > 0:
        out["ESCROW"] = -out["ESCROW"]
    return out


def activity(
    lines: Sequence[Line], head: int, columns: Sequence[str], start: date, end: date
) -> list[tuple[date, str, Decimal, Decimal, str]]:
    """Rows under the activity header at ``head + 1`` (``columns`` as printed)."""
    hdr = lines[head + 1]
    cols = {w.text.upper(): w.x0 for w in hdr.words if w.text in columns}
    if set(cols) != set(_COLUMNS):
        raise ParseError("activity", head + 1, "column header not found")
    window = f"activity window {start.isoformat()}..{end.isoformat()}"
    rows: list[tuple[date, str, Decimal, Decimal, str]] = []
    for i in range(head + 2, len(lines)):
        ln = lines[i]
        day = mdy(ln.words[0].text)
        if day is None:
            if has_amount(ln.words):
                raise ParseError("activity", i, "amount outside a transaction row")
            break
        if not start - timedelta(days=_BACKDATE_DAYS) <= day <= end:
            raise ParseError("activity", i, f"row date outside {window}")
        vals = {c: Decimal(0) for c in _COLUMNS}
        desc = []
        for w in ln.words[1:]:
            v = money(w.text)
            if v is None:
                desc.append(w.text)
                continue
            col = min(_COLUMNS, key=lambda c: abs(cols[c] - w.x0))
            vals[col] += v
        if vals["TOTAL"] != vals["PRINCIPAL"] + vals["INTEREST"] + vals["ESCROW"] + vals["OTHER"]:
            raise ReconciliationError([ReconciliationFailure(ROW_TOTAL, len(rows))])
        text = " ".join(desc)
        vals = signed(text, vals)
        note = (
            f"interest {vals['INTEREST']:.2f}; other {vals['OTHER']:.2f}; total {vals['TOTAL']:.2f}"
        )
        rows.append((day, text, vals["PRINCIPAL"], vals["ESCROW"], note))
    return rows


def parse_lines(lines: Sequence[Line]) -> Statement:
    win = [m for ln in lines if (m := _WINDOW.match(ln.text))]
    if len(win) != 1:
        raise ParseError("activity", 0, "transaction activity window not found")
    start, end = mdy(win[0][1]), mdy(win[0][2])
    if start is None or end is None or start > end:
        raise ParseError("activity", 0, "invalid activity window")
    loan_no = _below(lines, "LOAN NUMBER", digits=True)
    principal_end = _below(lines, "PRINCIPAL BALANCE")
    escrow_end = _below(lines, "ESCROW BALANCE")
    assert isinstance(loan_no, str)
    assert isinstance(principal_end, Decimal) and isinstance(escrow_end, Decimal)
    head = next(i for i, ln in enumerate(lines) if _WINDOW.match(ln.text))
    rows = activity(lines, head, _COLUMNS, start, end)
    # A backdated row (e.g. a reversal and re-application) widens the period, as PHH does.
    period = Period(min([start, *(r[0] for r in rows)]), end)
    accts = mortgage.builders(
        "Mr. Cooper mortgage", loan_no[-4:], period, principal_end, escrow_end, rows
    )
    return statement(BANK, LAYOUT_ID, period, accts)
