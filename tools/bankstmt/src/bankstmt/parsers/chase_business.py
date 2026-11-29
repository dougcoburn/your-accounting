"""Chase business checking parser -> ``bankstmt.model``.

Errors carry the section name and a line index only, never row text.
"""

from __future__ import annotations

import calendar
import re
from collections.abc import Iterable, Sequence
from dataclasses import dataclass, field
from dataclasses import replace as dc_replace
from datetime import date
from decimal import Decimal, InvalidOperation

from bankstmt.model import (
    Account,
    AccountStatement,
    DailyBalance,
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
from bankstmt.words import DEFAULT_Y_TOLERANCE, Line, Word, group_lines

LAYOUT_ID = "chase.business_checking"
# Fallback product name, used only when the summary block prints none.
PRODUCT = "Chase Business Checking"

# Summary-row vocabulary for this layout (snake_case keys; == normalized section names).
# Any other summary label is a parse error (exit 3). "lowest_daily_balance",
# beginning and ending go to the Summary's scalar fields. The three balance keys keep
# their printed sign; activity rows store abs() and take direction from the key.
CHASE_BUSINESS_SUMMARY_KEYS: tuple[str, ...] = (
    "beginning_balance",
    "deposits_and_additions",
    "checks_paid",
    "atm_debit_card_withdrawals",
    "electronic_withdrawals",
    "other_withdrawals",
    "fees",
    "ending_balance",
    "lowest_daily_balance",
)
_CREDIT_SUMMARY_KEYS = frozenset({"deposits_and_additions"})

# Page furniture that may appear inside a transaction section when it spans pages.
# Matched against the line's text lowercased with ALL whitespace removed (pdfplumber
# glues words). Only these are dropped; any other unmatched line is a ParseError.
#   page_number        "Page N of M", or "Page of" with the numbers on their own line
#   page_number_digits the bare "N M" page numbers when printed on a separate line
#   statement_period   the "<Month> D, YYYY through <Month> D, YYYY" page header
#   account_label      the "Account Number:" page-header label
#   account_number     a digits-only page-header line right of the page midline
#   continued_heading  a repeated section heading "<Title> (continued)" / "<Title>, continued";
#                      <Title> must exactly equal a known title of the current section
#   bank_name          the "JPMorgan Chase Bank, N.A." legal-name line
PAGE_FURNITURE_PATTERNS: dict[str, re.Pattern[str]] = {
    "page_number": re.compile(r"^page(\d+of\d+|of)$"),
    "page_number_digits": re.compile(r"^\d{1,3}\d{1,3}$"),
    "statement_period": re.compile(r"^[a-z]+\d{1,2},\d{4}through[a-z]+\d{1,2},\d{4}$"),
    "account_label": re.compile(r"^accountnumber:?$"),
    "account_number": re.compile(r"^\d{6,20}$"),
    "continued_heading": re.compile(r"^(?P<title>.+?)(\(continued\)|,continued)$"),
    "bank_name": re.compile(r"^jpmorganchasebank,n\.a\.$"),
}
_RIGHT_HALF_X = 300.0  # account_number / page_number_digits must start right of this

# Section marker name (text after *start*, lowercased, spaces collapsed) -> kind.
TRANSACTION_SECTIONS: dict[str, Direction] = {
    "deposits and additions": "credit",
    "electronic withdrawal": "debit",
    "atm debit withdrawal": "debit",
    "other withdrawals": "debit",
    "fees": "debit",
    "checks paid": "debit",
}
SUMMARY_SECTION = "summary"
DAILY_SECTION = "daily ending balance"
HEADER_SECTION = "header"

MONTHS = {calendar.month_name[i].lower(): i for i in range(1, 13)}
_DATE = re.compile(r"^(\d{2})/(\d{2})$")
_AMOUNT = re.compile(r"^(-)?\$?(\d{1,3}(?:,\d{3})*|\d+)\.(\d{2})(-)?$")
_MARKER = re.compile(r"^\*(start|end)\*(.*)$")
# Marker tail words share the marker word's top almost exactly and sit just right of it.
_MARKER_DY = 0.3
_MARKER_DX = 25.0
# Max top-to-top distance (points) between a row and its wrapped description line.
# (Chase word boxes are near zero-height, so pitch is measured top-to-top.)
CONTINUATION_PITCH = 14.0
_COL_SLOP = 3.0


def furniture_kind(line: Line, section_titles: Iterable[str] = ()) -> str | None:
    """Name of the PAGE_FURNITURE_PATTERNS entry this line matches, if any.

    A continued_heading matches only when its title part exactly equals one of
    section_titles (compared after _norm), never a substring or suffix test.
    """
    text = _norm(line.text)
    for name, pat in PAGE_FURNITURE_PATTERNS.items():
        if m := pat.match(text):
            if name in ("account_number", "page_number_digits") and line.x0 < _RIGHT_HALF_X:
                continue
            if name == "continued_heading" and m["title"] not in {_norm(t) for t in section_titles}:
                continue
            return name
    return None


class ParseError(Exception):
    """Parse failure located by section name and line index only."""

    def __init__(self, section: str, line_index: int, reason: str) -> None:
        self.section = section
        self.line_index = line_index
        self.reason = reason
        super().__init__(f"{section}: line {line_index}: {reason}")


def parse_amount(text: str) -> Decimal | None:
    m = _AMOUNT.match(text)
    if not m:
        return None
    try:
        value = Decimal(f"{m.group(2).replace(',', '')}.{m.group(3)}")
    except InvalidOperation:  # pragma: no cover - regex guarantees digits
        return None
    if m.group(1) and m.group(4):
        return None  # both a leading and a trailing minus: not an accepted form
    if value == 0:
        return value  # "-0.00" normalizes to 0.00
    return -value if (m.group(1) or m.group(4)) else value


def infer_year(month: int, day: int, start: date, end: date) -> date:
    """Date for MM/DD inside a statement period that may cross a year boundary."""
    year = start.year if (start.year == end.year or month >= start.month) else end.year
    return date(year, month, day)


def _row_date(section: str, idx: int, mmdd: tuple[int, int], start: date, end: date) -> date:
    """infer_year, but an impossible date (e.g. 02/29 in a non-leap year) is a ParseError."""
    try:
        return infer_year(mmdd[0], mmdd[1], start, end)
    except (ValueError, OverflowError):
        raise ParseError(section, idx, "invalid date") from None


DESC_DATE_MAX_DAYS = 60


def _desc_date(mmdd: tuple[int, int], posted: date) -> date | None:
    """Leading description date (spec section 4): the year that puts MM/DD on or
    before the posting date and no more than DESC_DATE_MAX_DAYS before it.

    None when no year fits (including 02/29 with no leap year in range); the
    token then stays part of the description text.
    """
    for year in (posted.year, posted.year - 1):
        try:
            d = date(year, mmdd[0], mmdd[1])
        except (ValueError, OverflowError):
            continue
        if d <= posted and (posted - d).days <= DESC_DATE_MAX_DAYS:
            return d
    return None


def _mmdd(text: str) -> tuple[int, int] | None:
    m = _DATE.match(text)
    if not m:
        return None
    month, day = int(m.group(1)), int(m.group(2))
    if not (1 <= month <= 12 and 1 <= day <= 31):
        return None
    return month, day


def split_marker(line: Line) -> tuple[tuple[str, str] | None, Line | None]:
    """Split a line into (marker kind, marker name) and the remaining content line."""
    marker_word = next((w for w in line.words if _MARKER.match(w.text)), None)
    if marker_word is None:
        return None, line
    cluster = [
        w
        for w in line.words
        if abs(w.top - marker_word.top) <= _MARKER_DY and 0.0 <= w.x0 - marker_word.x0 <= _MARKER_DX
    ]
    m = _MARKER.match(marker_word.text)
    assert m is not None
    name = " ".join([m.group(2), *(w.text for w in cluster if w is not marker_word)])
    name = canonical_marker_name(" ".join(re.sub(r"[^a-z ]", " ", name.lower()).split()))
    rest = tuple(w for w in line.words if w not in cluster)
    content = Line(page=line.page, top=rest[0].top, words=rest) if rest else None
    return (m.group(1), name), content


# Spaced marker names as printed by most statements. Some print runs glue the
# tiny marker text into one word ("*start*depositsandadditions"); those are mapped
# back to the spaced form so every layout matches one vocabulary.
KNOWN_MARKER_NAMES: tuple[str, ...] = (
    *TRANSACTION_SECTIONS,
    DAILY_SECTION,
    SUMMARY_SECTION,
    "transaction detail",
    "post transaction detail message",
    "post summary message",
    "dre portrait disclosure message area",
    "after address message area",
    "message area",
)


def canonical_marker_name(name: str) -> str:
    """Spaced form of a glued marker name (its first word is checked); others are kept."""
    head, _, tail = name.partition(" ")
    if not head or head in {k.split(" ")[0] for k in KNOWN_MARKER_NAMES}:
        return name  # already spaced (or a one-word name like "fees")
    for known in sorted(KNOWN_MARKER_NAMES, key=len, reverse=True):
        glued = known.replace(" ", "")
        if head.startswith(glued):
            rest = " ".join(x for x in (head[len(glued) :], tail) if x)
            return f"{known} {rest}" if rest else known
    return name


@dataclass
class _RawSection:
    name: str
    lines: list[Line] = field(default_factory=list)


def _sections(lines: Sequence[Line]) -> tuple[list[Line], list[_RawSection]]:
    outside: list[Line] = []
    sections: list[_RawSection] = []
    current: _RawSection | None = None
    for idx, line in enumerate(lines):
        marker, content = split_marker(line)
        if marker is None:
            assert content is not None
            (current.lines if current else outside).append(content)
            continue
        kind, name = marker
        if kind == "start":
            if content is not None:
                (current.lines if current else outside).append(content)
            if current is not None:
                raise ParseError(current.name, idx, "nested section start")
            current = _RawSection(name)
        else:
            if current is None:
                raise ParseError(name or "?", idx, "section end without start")
            if content is not None:
                current.lines.append(content)
            sections.append(current)
            current = None
    if current is not None:
        raise ParseError(current.name, len(current.lines), "section not closed")
    return outside, sections


def section_key(name: str) -> str | None:
    """Canonical section key for a marker name (markers are sometimes truncated)."""
    for key in (*TRANSACTION_SECTIONS, DAILY_SECTION):
        if name.startswith(key) or (name and key.startswith(name + " ")):
            return key
    return SUMMARY_SECTION if name == SUMMARY_SECTION else None


def _norm(text: str) -> str:
    return re.sub(r"\s+", "", text).lower()


# --------------------------------------------------------------------------- header


_MONTH_ALT = "|".join(calendar.month_name[i].lower() for i in range(1, 13))
_PERIOD_LINE = re.compile(
    rf"^({_MONTH_ALT})(\d{{1,2}}),(\d{{4}})through({_MONTH_ALT})(\d{{1,2}}),(\d{{4}})$"
)


def parse_period(lines: Sequence[Line]) -> tuple[date, date]:
    """Statement period from the anchored header line only.

    The whole normalized line must be "<Month> D, YYYY through <Month> D, YYYY".
    Repeats of the same period (page headers) are fine; a different one, or an
    anchored line that is not a valid range, is a ParseError. Period-like text
    inside a longer line is ignored here.
    """
    found: tuple[date, date] | None = None
    for idx, line in enumerate(lines):
        m = _PERIOD_LINE.match(_norm(line.text))
        if not m:
            continue
        m1, m2 = MONTHS[m.group(1)], MONTHS[m.group(4)]
        try:
            period = (
                date(int(m.group(3)), m1, int(m.group(2))),
                date(int(m.group(6)), m2, int(m.group(5))),
            )
        except ValueError:
            raise ParseError(HEADER_SECTION, idx, "invalid statement period") from None
        if period[0] > period[1]:
            raise ParseError(HEADER_SECTION, idx, "invalid statement period")
        if found is None:
            found = period
        elif period != found:
            raise ParseError(HEADER_SECTION, idx, "conflicting statement period")
    if found is None:
        raise ParseError(HEADER_SECTION, 0, "statement period not found")
    return found


def parse_account_last4(lines: Sequence[Line]) -> str:
    """Find the account number by coordinates relative to its label; keep last 4."""
    found: str | None = None
    for idx, line in enumerate(lines):
        label = _label_word(line)
        if label is None:
            continue
        page_lines = [ln for ln in lines if ln.page == line.page]
        best: tuple[float, str] | None = None
        for ln in page_lines:
            for w in ln.words:
                digits = re.sub(r"[ -]", "", w.text)
                if not digits.isdigit() or len(digits) < 4:
                    continue
                same_line = ln is line and w.x0 >= label.x1
                below = 0 < w.top - label.top <= (label.bottom - label.top) + 14.0 and (
                    w.x1 >= label.x0
                )
                if same_line or below:
                    dist = abs(w.top - label.top) + abs(w.x0 - label.x1) / 100.0
                    if best is None or dist < best[0]:
                        best = (dist, digits[-4:])
        if best is None:
            raise ParseError(HEADER_SECTION, idx, "account number not found near label")
        # Every labelled number (page headers repeat it) must agree.
        if found is None:
            found = best[1]
        elif best[1] != found:
            raise ParseError(HEADER_SECTION, idx, "conflicting account number")
    if found is None:
        raise ParseError(HEADER_SECTION, 0, "account number label not found")
    return found


def _label_word(line: Line) -> Word | None:
    ws = line.words
    for a, b in zip(ws, ws[1:], strict=False):
        if a.text.lower() == "account" and _norm(b.text).startswith("number"):
            return b
    return None


# --------------------------------------------------------------------------- sections


@dataclass(frozen=True)
class _Columns:
    date_max_x0: float
    desc_x0: float
    amount_min_x1: float


def _columns(line: Line) -> _Columns | None:
    by = {w.text.upper(): w for w in line.words}
    d, a = by.get("DATE"), by.get("AMOUNT")
    desc = by.get("DESCRIPTION")
    if d is None or a is None:
        return None
    desc_x0 = desc.x0 if desc else d.x1 + _COL_SLOP
    return _Columns(
        date_max_x0=(d.x1 + desc_x0) / 2.0 if desc else a.x0,
        desc_x0=desc_x0 - _COL_SLOP,
        amount_min_x1=a.x0,
    )


def _parse_transactions(
    raw: _RawSection, direction: Direction, start: date, end: date
) -> tuple[Section, SectionTotal, list[Transaction]]:
    cols: _Columns | None = None
    title: str | None = None
    rows: list[Transaction] = []
    current: Transaction | None = None
    prev: Line | None = None
    total: Decimal | None = None

    def titles() -> tuple[str, ...]:
        # Known titles of this section: the printed title and the marker name.
        return (raw.name,) if title is None else (title, raw.name)

    def flush() -> None:
        nonlocal current
        if current is not None:
            rows.append(current)
            current = None

    for idx, line in enumerate(raw.lines):
        hdr = _columns(line)
        if hdr is not None and any(w.text.upper() == "DESCRIPTION" for w in line.words):
            cols, prev = hdr, None
            continue
        if cols is None:
            if title is None and line.text.isupper():
                title = line.text
            elif furniture_kind(line, titles()) is None:
                raise ParseError(raw.name, idx, "unexpected line before column header")
            continue
        if total is not None:
            if furniture_kind(line, titles()) is None:
                raise ParseError(raw.name, idx, "unexpected line after total")
            continue
        first = line.words[0]
        last = line.words[-1]
        amount = parse_amount(last.text) if last.x1 >= cols.amount_min_x1 else None
        if first.x0 < cols.date_max_x0 and first.text.lower() == "total":
            if amount is None:
                raise ParseError(raw.name, idx, "total line without amount")
            flush()
            total = abs(amount)
            continue
        mmdd = _mmdd(first.text) if first.x0 < cols.date_max_x0 else None
        if mmdd is not None:
            if amount is None:
                raise ParseError(raw.name, idx, "transaction row without amount")
            flush()
            posted = _row_date(raw.name, idx, mmdd, start, end)
            if not start <= posted <= end:
                raise ParseError(raw.name, idx, "posting date outside statement period")
            desc_words = [w for w in line.words[1:-1] if w.x0 >= cols.desc_x0]
            desc_date: date | None = None
            # description_lines stay verbatim; output leaves the moved date out
            # of `description` (and so of transaction_id).
            if len(desc_words) > 1 and (dd := _mmdd(desc_words[0].text)) is not None:
                desc_date = _desc_date(dd, posted)
            current = Transaction(
                date=posted,
                amount=abs(amount),
                direction=direction,
                description_lines=(" ".join(w.text for w in desc_words),),
                section="",  # set once the title is known
                description_date=desc_date,
            )
            prev = line
            continue
        if amount is not None:
            raise ParseError(raw.name, idx, "amount without transaction date")
        is_cont = (
            current is not None
            and prev is not None
            and prev.page == line.page
            and line.top - prev.top <= CONTINUATION_PITCH
            and first.x0 >= cols.desc_x0
        )
        if is_cont:
            assert current is not None
            current = dc_replace(current, description_lines=(*current.description_lines, line.text))
            prev = line
        elif furniture_kind(line, titles()) is None:
            raise ParseError(raw.name, idx, "unexpected line in transaction section")
    flush()
    if cols is None:
        raise ParseError(raw.name, 0, "column header not found")
    sec_title = title or raw.name.upper()
    name = section_name(sec_title)
    return (
        Section(name=name, title=sec_title, direction=direction),
        SectionTotal(name=name, printed_total=total, count=len(rows)),
        [dc_replace(r, section=name) for r in rows],
    )


@dataclass
class _Summary:
    lines: list[SummaryLine] = field(default_factory=list)
    beginning: Decimal | None = None
    ending: Decimal | None = None
    ending_count: int | None = None
    lowest: Decimal | None = None
    product: str | None = None


# Summary column-header lines (whitespace-free, lowercased) dropped inside the block.
# Column-header words; a heading line continuing with one of these is not a product.
_COLUMN_WORDS = frozenset({"instances", "amount"})
_SUMMARY_COLUMN_HEADERS = frozenset({"instancesamount", "amount"})
# Exact (whitespace-free, lowercased) heading forms: alone, or with the column
# header on the same line. Never a substring test.
_SUMMARY_HEADINGS = frozenset(
    {"checkingsummary"} | {"checkingsummary" + h for h in _SUMMARY_COLUMN_HEADERS}
)


def _parse_summary(
    raw: _RawSection,
    keys: tuple[str, ...] = CHASE_BUSINESS_SUMMARY_KEYS,
    credit_keys: frozenset[str] = _CREDIT_SUMMARY_KEYS,
) -> _Summary:
    """Parse the summary block: the whole ``summary`` marker section.

    The block ends at the section's end marker, so later sections are never read here.
    Only the product-name line (no amount, before the CHECKING SUMMARY heading and
    before any row), the heading, its column-header line and amount rows are allowed;
    any other line, including a row whose amount is not an accepted form, is a
    ParseError("summary", idx).
    """
    out = _Summary()
    seen_heading = False
    seen_row = False
    for idx, line in enumerate(raw.lines):
        key_text = _norm(line.text)
        # Some print runs put the product name on the heading line, right of it:
        # "CHECKING SUMMARY <product>". Split it off as the product line.
        if (
            not seen_row
            and not seen_heading
            and out.product is None
            and len(line.words) > 2
            and _norm(" ".join(w.text for w in line.words[:2])) == "checkingsummary"
            and line.words[2].text.lower() not in _COLUMN_WORDS
            and parse_amount(line.words[-1].text) is None
        ):
            out.product = " ".join(w.text for w in line.words[2:])
            seen_heading = True
            continue
        # Heading and column header are accepted only before the first row.
        if key_text in _SUMMARY_HEADINGS and not seen_row:
            seen_heading = True
            continue
        if seen_heading and not seen_row and key_text in _SUMMARY_COLUMN_HEADERS:
            continue
        amount = parse_amount(line.words[-1].text)
        if amount is None:
            if not seen_heading and not seen_row and out.product is None:
                # The product name is printed above the CHECKING SUMMARY heading.
                out.product = " ".join(line.text.split())
                continue
            raise ParseError(raw.name, idx, "unexpected line in summary")
        seen_row = True
        labels: list[str] = []
        count: int | None = None
        for w in line.words[:-1]:
            if w.text.isdigit():
                try:
                    count = int(w.text)
                except ValueError:  # e.g. superscript digits pass isdigit() but not int()
                    raise ParseError(raw.name, idx, "invalid count") from None
            else:
                labels.append(w.text)
        title = " ".join(labels)
        key = section_name(title)
        if key not in keys:
            raise ParseError(raw.name, idx, "unknown summary row")
        if key == "beginning_balance":
            out.beginning = amount
        elif key == "ending_balance":
            out.ending, out.ending_count = amount, count
        elif key == "lowest_daily_balance":
            out.lowest = amount
        else:
            # Activity rows: direction comes from the key; the printed sign must agree
            # (deposits print no minus, withdrawals print one). Zero is accepted either
            # way. A sign never gets silently flipped.
            credit = key in credit_keys
            if credit and amount < 0:
                raise ParseError(raw.name, idx, "credit summary row printed negative")
            if not credit and amount > 0:
                raise ParseError(raw.name, idx, "debit summary row printed without minus")
            out.lines.append(
                SummaryLine(
                    name=key,
                    title=title,
                    count=count,
                    amount=abs(amount),
                    direction="credit" if credit else "debit",
                )
            )
    return out


def _parse_daily(raw: _RawSection, start: date, end: date) -> tuple[DailyBalance, ...]:
    out: list[DailyBalance] = []
    for idx, line in enumerate(raw.lines):
        ws = line.words
        i = 0
        while i < len(ws):
            mmdd = _mmdd(ws[i].text)
            if mmdd is None:
                i += 1
                continue
            if i + 1 >= len(ws) or (amount := parse_amount(ws[i + 1].text)) is None:
                raise ParseError(raw.name, idx, "daily balance date without amount")
            day = _row_date(raw.name, idx, mmdd, start, end)
            out.append(DailyBalance(date=day, balance=amount))
            i += 2
    return tuple(out)


def parse_lines(lines: Sequence[Line]) -> Statement:
    outside, raws = _sections(lines)
    start, end = parse_period(lines)
    last4 = parse_account_last4(outside)
    sections: list[Section] = []
    transactions: list[Transaction] = []
    summary = _Summary()
    daily: tuple[DailyBalance, ...] | None = None
    ignored: list[str] = []
    section_totals: list[SectionTotal] = []
    for raw in raws:
        key = section_key(raw.name)
        if key in TRANSACTION_SECTIONS:
            sec, sec_total, rows = _parse_transactions(raw, TRANSACTION_SECTIONS[key], start, end)
            sections.append(sec)
            section_totals.append(sec_total)
            transactions += rows
        elif key == SUMMARY_SECTION:
            summary = _parse_summary(raw)
        elif key == DAILY_SECTION:
            daily = _parse_daily(raw, start, end)
        else:
            ignored.append(raw.name)
    period = Period(start=start, end=end)
    account = AccountStatement(
        account=Account(
            product=summary.product or PRODUCT,
            kind="deposit",
            account_key=last4,
            number_last4=last4,
        ),
        period=period,
        summary=Summary(
            beginning_balance=summary.beginning,
            ending_balance=summary.ending,
            lines=tuple(summary.lines),
            ending_count=summary.ending_count,
            sections=tuple(section_totals),
            lowest_daily_balance=summary.lowest,
        ),
        sections=tuple(sections),
        transactions=tuple(transactions),
        daily_balances=daily,
        fee_waiver=None,
    )
    return Statement(
        bank="chase",
        layout=LAYOUT_ID,
        statement_period=period,
        accounts=(account,),
        ignored_sections=tuple(ignored),
    )


def parse_words(words: Sequence[Word], y_tolerance: float = DEFAULT_Y_TOLERANCE) -> Statement:
    return parse_lines(group_lines(words, y_tolerance))
