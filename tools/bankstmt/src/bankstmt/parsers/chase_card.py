"""Chase consumer credit card parser -> ``bankstmt.model`` (docs/spec.md section 4,
"Chase cards", M4).

Layout ``chase.credit_card``: one layout for every Chase consumer card product. Lines
come from de-duplicated glyphs (bold headings print doubled). No ``*start*`` markers:
blocks are anchored on heading text and columns on the activity table header.

Errors carry a section name and a line index only, never row text or amounts.
"""

from __future__ import annotations

import re
from collections.abc import Sequence
from dataclasses import dataclass, field
from datetime import date
from decimal import Decimal

from bankstmt.model import (
    Account,
    AccountStatement,
    Direction,
    Period,
    Section,
    SectionTotal,
    Statement,
    Summary,
    SummaryLine,
    Transaction,
)
from bankstmt.parsers.afcu_tokens import within_card_lag
from bankstmt.parsers.chase_business import ParseError
from bankstmt.words import Line, Word

LAYOUT_ID = "chase.credit_card"
BANK = "chase"

# Closed summary vocabulary (spec 4 Chase cards item 2). Rows a product does not
# print are absent; the absent-key rule (spec 6) applies.
CHASE_CARD_SUMMARY_KEYS: tuple[str, ...] = (
    "beginning_balance",
    "payments_and_credits",
    "purchases",
    "cash_advances",
    "balance_transfers",
    "fees",
    "interest_charge",
    "ending_balance",
)
CHASE_CARD_CREDIT_KEYS = frozenset({"payments_and_credits"})

# Printed summary-box label (whitespace removed, lowercased) -> summary key.
_SUMMARY_LABELS = {
    "previousbalance": "beginning_balance",
    "payment,credits": "payments_and_credits",
    "purchases": "purchases",
    "cashadvances": "cash_advances",
    "balancetransfers": "balance_transfers",
    "feescharged": "fees",
    "interestcharged": "interest_charge",
    "newbalance": "ending_balance",
}
# Summary-box rows that are terms (JSON-only), label -> terms key.
_SUMMARY_TERMS = {
    "creditaccessline": "credit_access_line",
    "availablecredit": "available_credit",
    "cashaccessline": "cash_access_line",
    "availableforcash": "available_for_cash",
    "pastdueamount": "past_due_amount",
    "balanceoverthecreditaccessline": "balance_over_the_credit_access_line",
    "revolvingcreditamount": "revolving_credit_amount",
}
_PERIOD_LABEL = "opening/closingdate"
_ACCOUNT_LABEL = "accountnumber:"

# Activity sections: printed heading (normalized) -> (name, direction). Closed.
SECTIONS: dict[str, tuple[str, Direction]] = {
    "paymentsandothercredits": ("payments_and_other_credits", "credit"),
    "purchase": ("purchase", "debit"),
    "feescharged": ("fees_charged", "debit"),
    "interestcharged": ("interest_charged", "debit"),
    "cashadvances": ("cash_advances", "debit"),
    "balancetransfers": ("balance_transfers", "debit"),
}
# Labeled unverified until a real month prints rows for them (spec 4 item 10).
CARD_PROVISIONAL_SECTIONS = frozenset(
    {"fees_charged", "interest_charged", "cash_advances", "balance_transfers"}
)
# "TOTAL FEES/INTEREST FOR THIS PERIOD" lines printed under a section (provisional).
_SECTION_TOTALS = {
    "totalfeesforthisperiod": "fees_charged",
    "totalinterestforthisperiod": "interest_charged",
}

# Card product names (closed table; spec: printed card name, else the layout string).
_PRODUCTS = (
    ("chasefreedomunlimited", "Chase Freedom Unlimited"),
    ("chasefreedomflex", "Chase Freedom Flex"),
    ("chasefreedom", "Chase Freedom"),
    ("sapphirepreferred", "Chase Sapphire Preferred"),
    ("sapphirereserve", "Chase Sapphire Reserve"),
    ("primevisa", "Prime Visa"),
)
# Blocks recorded in ignored_sections when present (never parsed, no points in v1).
_IGNORED = (("rewards", "rewards"),)

_ACTIVITY = "accountactivity"
_ACTIVITY_CONT = "accountactivity(continued)"
_HEADER1 = "dateof"
_HEADER2 = "transactionmerchantnameortransactiondescription$amount"
_YTD_END = re.compile(r"^\d{4}totalsyear-to-date$")
_YTD_TERMS = {
    re.compile(r"totalfeeschargedin\d{4}$"): "ytd_fees_charged",
    re.compile(r"totalinterestchargedin\d{4}$"): "ytd_interest_charged",
}
_FOOTER = re.compile(r"page\d+of\d+")
_DUE_TERMS = {"paymentduedate": "payment_due_date", "minimumpaymentdue": "minimum_payment_due"}

# Sub-dollar amounts print without a leading zero (".50"); group 2 may be empty.
_MONEY = re.compile(r"^([+-])?\$?(\d{1,3}(?:,\d{3})*|\d+|)\.(\d{2})$")
_MMDD = re.compile(r"^(\d{2})/(\d{2})$")
_MMDDYY = re.compile(r"^(\d{2})/(\d{2})/(\d{2}|\d{4})$")
_STRAY = frozenset({"`"})  # stray glyphs printed inside the summary box


def _n(text: str) -> str:
    return re.sub(r"\s+", "", text).lower()


def money(text: str) -> Decimal | None:
    """Signed card amount: ``-$1.00`` / ``+$1.00`` / ``$1.00`` (``-0.00`` -> 0)."""
    m = _MONEY.match(text)
    if not m:
        return None
    value = Decimal(f"{m.group(2).replace(',', '') or '0'}.{m.group(3)}")
    return -value if m.group(1) == "-" and value else value


def _full_date(text: str) -> date | None:
    m = _MMDDYY.match(text)
    if not m:
        return None
    year = int(m.group(3))
    year = year + 2000 if year < 100 else year
    try:
        return date(year, int(m.group(1)), int(m.group(2)))
    except ValueError:
        return None


def card_date(month: int, day: int, start: date, end: date, idx: int) -> date:
    """Year chosen so date <= closing date; at most CARD_DATE_LAG_DAYS before opening."""
    for year in (end.year, end.year - 1):
        try:
            d = date(year, month, day)
        except ValueError:
            continue
        if d <= end:
            if not within_card_lag(d, start):
                raise ParseError("account_activity", idx, "date outside allowed window")
            return d
    raise ParseError("account_activity", idx, "bad date")


@dataclass
class _Row:
    line_index: int
    month: int
    day: int
    amount: Decimal  # signed as printed
    section: str
    lines: list[str] = field(default_factory=list)
    name_x: float | None = None  # x0 of the last continuation line appended


@dataclass
class _Raw:
    summary: dict[str, Decimal] = field(default_factory=dict)
    terms: dict[str, str] = field(default_factory=dict)
    period: tuple[date, date] | None = None
    last4: str | None = None
    sections: list[tuple[str, str, Direction]] = field(default_factory=list)
    printed_totals: dict[str, Decimal] = field(default_factory=dict)
    rows: list[_Row] = field(default_factory=list)


def _label(words: Sequence[Word]) -> str:
    return _n("".join(w.text for w in words))


_BOX_WIDTH = 250.0


def _summary_box(lines: Sequence[Line], raw: _Raw) -> None:
    # The heading may share its line with text of the right-hand column.
    start = next(
        (
            i
            for i, ln in enumerate(lines)
            if _label([w for w in ln.words if w.x0 < ln.x0 + _BOX_WIDTH]) == "accountsummary"
        ),
        None,
    )
    if start is None:
        raise ParseError("account_summary", 0, "summary box not found")
    page = lines[start].page
    prev_top = lines[start].top
    x_lim = lines[start].x0 + _BOX_WIDTH  # the box's own column only
    for i in range(start + 1, len(lines)):
        ln = lines[i]
        words = [w for w in ln.words if w.x0 < x_lim and w.text not in _STRAY]
        if ln.page != page or ln.top - prev_top > 20.0:
            break
        if not words:
            continue  # a line of the right-hand column only
        prev_top = ln.top
        label = _label(words)
        if label.startswith(_ACCOUNT_LABEL):
            tail = words[-1].text
            if not (len(tail) == 4 and tail.isdigit()):
                raise ParseError("account_summary", i, "bad account number")
            raw.last4 = tail
            continue
        if label.startswith(_PERIOD_LABEL):
            dates = [d for d in (_full_date(w.text) for w in words) if d is not None]
            if len(dates) != 2 or dates[0] >= dates[1]:
                raise ParseError("account_summary", i, "bad opening/closing date")
            raw.period = (dates[0], dates[1])
            continue
        value_text = words[-1].text
        label = _label(words[:-1])
        if label in _SUMMARY_LABELS:
            key = _SUMMARY_LABELS[label]
            amount = money(value_text)
            if amount is None or key in raw.summary:
                raise ParseError("account_summary", i, "bad summary row")
            if key in CHASE_CARD_CREDIT_KEYS and amount > 0:
                raise ParseError("account_summary", i, "sign does not match key")
            if key not in CHASE_CARD_CREDIT_KEYS and key not in (
                "beginning_balance",
                "ending_balance",
            ):
                if amount < 0:
                    raise ParseError("account_summary", i, "sign does not match key")
            raw.summary[key] = amount
        elif label in _SUMMARY_TERMS:
            raw.terms[_SUMMARY_TERMS[label]] = value_text
        else:
            raise ParseError("account_summary", i, "unknown summary row")
    if raw.period is None or raw.last4 is None:
        raise ParseError("account_summary", start, "summary box incomplete")
    for key in ("beginning_balance", "ending_balance"):
        if key not in raw.summary:
            raise ParseError("account_summary", start, "summary box incomplete")


def _terms(lines: Sequence[Line], raw: _Raw) -> None:
    """Due date, minimum payment, YTD totals and the APR table (first print wins)."""
    for i, ln in enumerate(lines):
        words = ln.words
        last = words[-1].text
        head = _label(words[:-1]).removesuffix(":")  # "Payment Due Date:" or without colon
        for label, key in _DUE_TERMS.items():
            if head.endswith(label) and key not in raw.terms:
                raw.terms[key] = last
        for pat, key in _YTD_TERMS.items():
            if pat.search(head) and key not in raw.terms:
                if money(last) is None:
                    raise ParseError("year_to_date", i, "bad total")
                raw.terms[key] = last
        if not any("%" in w.text for w in words):
            continue
        for n, label, key in (
            (2, "cashadvances", "apr_cash_advances"),
            (2, "balancetransfers", "apr_balance_transfers"),
            (1, "purchases", "apr_purchases"),
        ):
            if len(words) > n and _label(words[:n]) == label:
                raw.terms.setdefault(key, " ".join(w.text for w in words[n:]))
                break


_CONT_MARGIN = 40.0
_CARD_SUBTOTAL = "transactionsthiscycle(card"
_CARD_SUBTOTAL_NOTE = "includingpaymentsreceived"
_UNSECTIONED_TITLES = {
    "payments_and_other_credits": "Payments and other credits",
    "purchase": "Purchase",
}


@dataclass
class _Cols:
    date_x: float
    desc_x: float
    amount_x: float


def _activity(lines: Sequence[Line], raw: _Raw) -> None:
    start = next((i for i, ln in enumerate(lines) if _n(ln.text) == _ACTIVITY), None)
    if start is None:
        # A month without activity prints no ACCOUNT ACTIVITY block at all; that is
        # only valid when the summary box shows no movement.
        moved = any(raw.summary.get(k) for k in CHASE_CARD_SUMMARY_KEYS[1:-1])
        if moved or raw.summary.get("beginning_balance") != raw.summary.get("ending_balance"):
            raise ParseError("account_activity", 0, "activity heading not found")
        return
    cols: _Cols | None = None
    section: tuple[str, Direction] | None = None
    seen: set[str] = set()
    last: _Row | None = None
    unsectioned = False
    for i in range(start + 1, len(lines)):
        ln = lines[i]
        key = _n(ln.text)
        if _YTD_END.match(key) or key == "interestcharges":
            break
        if key in (_ACTIVITY, _ACTIVITY_CONT, _HEADER1):
            continue
        if key == _HEADER2:
            merchant = next(w for w in ln.words if w.text.lower() == "merchant")
            cols = _Cols(ln.words[0].x0, merchant.x0, ln.words[-1].x0)
            continue
        if _FOOTER.search(key) or "statementdate:" in key:
            continue
        if cols is None:
            raise ParseError("account_activity", i, "row before table header")
        first, tail = ln.words[0], ln.words[-1]
        md = _MMDD.match(first.text) if first.x0 < cols.date_x + _CONT_MARGIN else None
        amount = money(tail.text) if tail.x1 >= cols.amount_x - 10.0 else None
        if md:
            if amount is None or len(ln.words) < 3:
                raise ParseError("account_activity", i, "row without amount")
            if section is None or unsectioned:
                # Business cards list rows under per-card subtotals, without
                # section headings; the summary box books them by sign.
                if section is not None and not unsectioned:
                    raise ParseError("account_activity", i, "row before section heading")
                key_name = "paymentsandothercredits" if amount < 0 else "purchase"
                name, direction = SECTIONS[key_name]
                if name not in seen:
                    seen.add(name)
                    raw.sections.append((name, _UNSECTIONED_TITLES[name], direction))
                unsectioned = True
                section = (name, direction)
            name, direction = section
            if (amount < 0) != (direction == "credit") and amount != 0:
                raise ParseError(name, i, "sign does not match section")
            last = _Row(i, int(md.group(1)), int(md.group(2)), amount, name)
            last.lines.append(" ".join(w.text for w in ln.words[1:-1]))
            raw.rows.append(last)
            continue
        if unsectioned and (key.startswith(_CARD_SUBTOTAL) or key == _CARD_SUBTOTAL_NOTE):
            # "TRANSACTIONS THIS CYCLE (CARD nnnn) $x" closes one card's rows; the
            # cardholder name printed just above it is not part of the last row.
            if last is not None and last.lines and last.name_x == first.x0:
                last.lines.pop()
            last = None
            continue
        if amount is None and key in SECTIONS:
            if unsectioned:
                raise ParseError("account_activity", i, "section heading after unsectioned rows")
            name, direction = SECTIONS[key]
            if name in seen:
                raise ParseError(name, i, "repeated section heading")
            seen.add(name)
            section = (name, direction)
            raw.sections.append((name, " ".join(w.text for w in ln.words), direction))
            last = None
            continue
        # Continuations are printed right of the date column (not at the header's
        # "Merchant" x), so the boundary is the date column plus a margin.
        if first.x0 >= cols.date_x + _CONT_MARGIN and amount is None:
            if last is None:
                raise ParseError("account_activity", i, "continuation before first row")
            last.lines.append(ln.text)
            last.name_x = first.x0
            continue
        total_label = _label(ln.words[:-1]) if amount is not None else ""
        if total_label in _SECTION_TOTALS:
            name = _SECTION_TOTALS[total_label]
            assert amount is not None
            if section is None or section[0] != name or name in raw.printed_totals:
                raise ParseError("account_activity", i, "misplaced section total")
            raw.printed_totals[name] = abs(amount)
            continue
        if amount is not None:
            raise ParseError("account_activity", i, "amount outside a row")
        raise ParseError("account_activity", i, "unknown heading")


def _product(lines: Sequence[Line]) -> str:
    blob = _n("".join(ln.text for ln in lines))
    for needle, name in _PRODUCTS:
        if needle in blob:
            return name
    return LAYOUT_ID


def parse_lines(lines: Sequence[Line]) -> Statement:
    raw = _Raw()
    _summary_box(lines, raw)
    _terms(lines, raw)
    owed = raw.summary.get("ending_balance", Decimal(0)) > 0
    for key in _DUE_TERMS.values():  # required when a balance is owed (exit 3 when missing)
        if key not in raw.terms and owed:
            raise ParseError("payment_terms", 0, f"{key} not found")
    _activity(lines, raw)
    assert raw.period is not None and raw.last4 is not None
    start, end = raw.period
    txns = tuple(
        Transaction(
            date=card_date(r.month, r.day, start, end, r.line_index),
            amount=abs(r.amount),
            direction=SECTIONS_BY_NAME[r.section],
            description_lines=tuple(r.lines),
            section=r.section,
        )
        for r in raw.rows
        if r.amount != 0  # a printed 0.00 row moves no money
    )
    lines_out = tuple(
        SummaryLine(
            key,
            key,
            None,
            abs(raw.summary[key]),
            "credit" if key in CHASE_CARD_CREDIT_KEYS else "debit",
        )
        for key in CHASE_CARD_SUMMARY_KEYS[1:-1]
        if key in raw.summary
    )
    totals = tuple(
        SectionTotal(name, sum(1 for t in txns if t.section == name), raw.printed_totals.get(name))
        for name, _, _ in raw.sections
    )
    summary = Summary(
        beginning_balance=raw.summary["beginning_balance"],
        ending_balance=raw.summary["ending_balance"],
        lines=lines_out,
        sections=totals,
    )
    blob = _n("".join(ln.text for ln in lines))
    ignored = tuple(name for needle, name in _IGNORED if needle in blob)
    acct = AccountStatement(
        account=Account(
            product=_product(lines), kind="card", account_key=raw.last4, number_last4=raw.last4
        ),
        period=Period(start, end),
        summary=summary,
        sections=tuple(Section(n, t, d) for n, t, d in raw.sections),
        transactions=txns,
        terms=tuple(sorted(raw.terms.items())),
    )
    return Statement(
        bank=BANK,
        layout=LAYOUT_ID,
        statement_period=Period(start, end),
        accounts=(acct,),
        ignored_sections=ignored,
    )


SECTIONS_BY_NAME: dict[str, Direction] = {n: d for n, d in SECTIONS.values()}

__all__ = (
    "CARD_PROVISIONAL_SECTIONS",
    "CHASE_CARD_SUMMARY_KEYS",
    "LAYOUT_ID",
    "SECTIONS",
    "card_date",
    "money",
    "parse_lines",
)
