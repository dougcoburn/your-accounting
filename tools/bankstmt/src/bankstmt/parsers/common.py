"""Shared helpers for the M5 layouts (one module per institution format).

Every M5 parser turns ``words.Line`` objects into the same ``bankstmt.model``
statement the M1-M4 layouts produce, and is reconciled by
``reconcile.check_rollforward``: beginning balance + signed rows = ending balance,
the statement's own activity summary (when printed) agrees with the rows, and
printed running balances chain. Errors carry a section name and a line index only,
never statement text or amounts.
"""

from __future__ import annotations

import re
from collections.abc import Iterable, Sequence
from dataclasses import dataclass, field, replace
from datetime import date
from decimal import Decimal

from bankstmt.model import (
    Account,
    AccountKind,
    AccountStatement,
    Direction,
    Period,
    Section,
    SectionTotal,
    Statement,
    Summary,
    SummaryLine,
    Transaction,
    section_name,
)
from bankstmt.parsers.chase_business import ParseError
from bankstmt.words import Line, Word

__all__ = ["ParseError"]

# Accepted money forms: 1,234.56  $1,234.56  -$1.00  +$1.00  $-1.00  (1,234.56)
# $(1,234.56)  1,234.56-  $1.00CR  .50  -.50   Anything else is not an amount.
_MONEY = re.compile(
    r"^(?P<sign>[+-])?(?P<lp>\()?\$?(?P<sign2>[+-])?(?P<lp2>\()?"
    r"(?P<int>\d{1,3}(?:,\d{3})*|\d+|)\.(?P<cents>\d{2})"
    r"(?P<rp>\))?(?P<tail>CR|-)?$"
)


def money(text: str) -> Decimal | None:
    """Signed amount of one printed token, or None if it is not an amount."""
    m = _MONEY.match(text.strip())
    if not m:
        return None
    lp = m["lp"] or m["lp2"]
    if bool(lp) != bool(m["rp"]):
        return None
    if m["sign"] and m["sign2"]:
        return None
    value = Decimal(f"{(m['int'] or '0').replace(',', '')}.{m['cents']}")
    negative = (m["sign"] or m["sign2"]) == "-" or bool(lp) or m["tail"] in ("CR", "-")
    if negative and ((m["sign"] or m["sign2"]) == "+"):
        return None
    if value == 0:
        return Decimal("0.00")
    return -value if negative else value


def money_words(words: Sequence[Word]) -> Decimal | None:
    """Amount printed as one word, or as ``$`` + number split over two words."""
    if len(words) >= 2 and words[-2].text in ("$", "-$", "$-"):
        sign = "-" if "-" in words[-2].text else ""
        return money(sign + words[-1].text)
    return money(words[-1].text) if words else None


_MDY = re.compile(r"^(\d{1,2})/(\d{1,2})/(\d{2}|\d{4})$")
_MD = re.compile(r"^(\d{1,2})/(\d{1,2})\*?$")


def mdy(text: str) -> date | None:
    """``MM/DD/YY`` or ``MM/DD/YYYY`` (a trailing ``*`` posting marker is dropped)."""
    m = _MDY.match(text.rstrip("*"))
    if not m:
        return None
    y = int(m.group(3))
    y = y + 2000 if y < 100 else y
    try:
        return date(y, int(m.group(1)), int(m.group(2)))
    except ValueError:
        return None


def md_in_period(text: str, period: Period, lag_days: int = 62) -> date | None:
    """``MM/DD`` resolved to the year that puts it in (or just before) the period.

    Rows may be dated up to ``lag_days`` before the period start (card purchase
    dates, posted-date carry-ins); anything else is not a row date.
    """
    m = _MD.match(text)
    if not m:
        return None
    mo, d = int(m.group(1)), int(m.group(2))
    for y in (period.end.year, period.end.year - 1):
        try:
            cand = date(y, mo, d)
        except ValueError:
            continue
        if cand <= period.end and (period.start - cand).days <= lag_days:
            return cand
    return None


def norm(text: str) -> str:
    return re.sub(r"\s+", "", text).lower()


def last4_of(digits_text: str) -> str:
    digits = re.sub(r"\D", "", digits_text)
    if len(digits) < 4:
        raise ValueError("too few digits in the account number")
    return digits[-4:]


def find_line(
    lines: Sequence[Line], pattern: re.Pattern[str], section: str
) -> tuple[int, re.Match[str]]:
    """First line whose text matches (``search``); ParseError if none."""
    for i, ln in enumerate(lines):
        m = pattern.search(ln.text)
        if m:
            return i, m
    raise ParseError(section, 0, "anchor not found")


def all_matches(lines: Iterable[Line], pattern: re.Pattern[str]) -> list[re.Match[str]]:
    return [m for ln in lines if (m := pattern.search(ln.text))]


def one_value(lines: Sequence[Line], pattern: re.Pattern[str], section: str) -> str:
    """Group 1 of every match must agree (repeated page headers); ParseError if none/conflict."""
    found = {m.group(1) for m in all_matches(lines, pattern)}
    if not found:
        raise ParseError(section, 0, "anchor not found")
    if len(found) != 1:
        raise ParseError(section, 0, "conflicting values")
    return found.pop()


@dataclass
class AccountBuilder:
    """Collects one account's rows and summary, then freezes to ``AccountStatement``."""

    product: str
    kind: AccountKind
    last4: str | None
    period: Period
    beginning: Decimal | None = None
    ending: Decimal | None = None
    rows: list[Transaction] = field(default_factory=list)
    summary: list[SummaryLine] = field(default_factory=list)
    titles: dict[str, str] = field(default_factory=dict)  # section name -> printed title
    printed_totals: dict[str, Decimal] = field(default_factory=dict)
    terms: list[tuple[str, str]] = field(default_factory=list)
    account_key: str | None = None

    def section(self, title: str) -> str:
        name = section_name(title)
        self.titles.setdefault(name, title)
        return name

    def add(
        self,
        section: str,
        day: date,
        amount: Decimal,
        direction: Direction,
        description: Sequence[str],
        *,
        transaction_date: date | None = None,
        running_balance: Decimal | None = None,
        check_number: str | None = None,
        effective_date: date | None = None,
    ) -> None:
        if amount == 0:
            return  # a printed 0.00 row (e.g. a waived fee) moves no money
        lines = tuple(" ".join(s.split()) for s in description if s.split())
        if not lines:
            lines = ("(no description)",)
        self.rows.append(
            Transaction(
                date=day,
                amount=abs(amount),
                direction=direction,
                description_lines=lines,
                section=section,
                transaction_date=transaction_date if transaction_date != day else None,
                running_balance=running_balance,
                check_number=check_number,
                effective_date=effective_date,
            )
        )

    def extend_description(self, text: str) -> None:
        """Append a wrapped description line to the last row."""
        if not self.rows or not text.split():
            return
        cur = self.rows[-1]
        self.rows[-1] = replace(
            cur, description_lines=(*cur.description_lines, " ".join(text.split()))
        )

    def add_summary(self, key: str, title: str, amount: Decimal, direction: Direction) -> None:
        if any(s.name == key for s in self.summary):
            raise ParseError("summary", 0, "duplicate summary row")
        count = None
        self.summary.append(SummaryLine(key, title, count, abs(amount), direction))

    def freeze(self) -> AccountStatement:
        if self.beginning is None or self.ending is None:
            raise ParseError("summary", 0, "beginning or ending balance not found")
        names = list(dict.fromkeys([*self.titles, *(r.section for r in self.rows)]))
        sections = []
        totals = []
        for name in names:
            dirs = {r.direction for r in self.rows if r.section == name}
            sdir = "mixed" if len(dirs) != 1 else next(iter(dirs))
            sections.append(Section(name=name, title=self.titles.get(name, name), direction=sdir))
            totals.append(
                SectionTotal(
                    name=name,
                    count=sum(1 for r in self.rows if r.section == name),
                    printed_total=self.printed_totals.get(name),
                )
            )
        key = self.account_key or self.last4
        if key is None:
            raise ParseError("header", 0, "account key not found")
        return AccountStatement(
            account=Account(
                product=self.product, kind=self.kind, account_key=key, number_last4=self.last4
            ),
            period=self.period,
            summary=Summary(
                beginning_balance=self.beginning,
                ending_balance=self.ending,
                lines=tuple(self.summary),
                sections=tuple(totals),
            ),
            sections=tuple(sections),
            transactions=tuple(self.rows),
            terms=tuple(self.terms) or None,
        )


def statement(
    bank: str, layout: str, period: Period, accounts: Sequence[AccountBuilder]
) -> Statement:
    return Statement(
        bank=bank,
        layout=layout,
        statement_period=period,
        accounts=tuple(a.freeze() for a in accounts),
    )


def crop(lines: Sequence[Line], x_min: float = 0.0, x_max: float = 1e9) -> list[Line]:
    """Keep only words whose x0 lies in [x_min, x_max); drop emptied lines."""
    out = []
    for ln in lines:
        ws = tuple(w for w in ln.words if x_min <= w.x0 < x_max)
        if ws:
            out.append(Line(page=ln.page, top=ws[0].top, words=ws))
    return out


_SIGN_WORDS = frozenset({"+", "-", "="})


def tail_amount(words: Sequence[Word]) -> tuple[Decimal | None, int]:
    """Signed amount at the end of a line and how many trailing words it used.

    Handles ``$1.00 CR`` (credit marker as its own word), ``- $1.00`` / ``+ $1.00``
    (sign as its own word) and ``$ 1.00`` (dollar sign as its own word).
    """
    n = len(words)
    if n == 0:
        return None, 0
    used = 1
    text = words[-1].text
    if text == "CR" and n >= 2:
        text = words[-2].text + "CR"
        used = 2
    value = money(text)
    if value is None:
        return None, 0
    if n > used and words[n - used - 1].text in ("$", "-$", "$-"):
        if "-" in words[n - used - 1].text:
            value = -abs(value)
        used += 1
    if n > used and words[n - used - 1].text in _SIGN_WORDS:
        sign = words[n - used - 1].text
        if sign == "-" and value > 0:
            value = -value
        used += 1
    return value, used


def has_amount(words: Sequence[Word]) -> bool:
    return any(money(w.text) is not None for w in words)
