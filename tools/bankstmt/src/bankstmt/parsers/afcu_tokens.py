"""AFCU token-level helpers (M3 scaffold; no layout decisions here).

Only forms seen in the real sample are accepted: ``1,234.56``, trailing-minus
``1,234.56-`` for negatives, and bare sub-dollar ``.57`` with
``.00`` as zero. Parentheses, ``CR``/``DR``,
leading minus and ``$`` are rejected (None) so the caller exits 3 on them.
"""

from __future__ import annotations

import re
from datetime import date, datetime, timedelta
from decimal import Decimal

from bankstmt.parsers.chase_business import ParseError

# Card posting lag (spec 4): card dates may fall up to this many days before the
# period start (inclusive: exactly 62 days is accepted, 63 is not), never after its end.
CARD_DATE_LAG_DAYS = 62


def card_lag_floor(start: date) -> date:
    """Earliest accepted card date: ``start - CARD_DATE_LAG_DAYS`` (inclusive)."""
    return start - timedelta(days=CARD_DATE_LAG_DAYS)


def within_card_lag(d: date, start: date) -> bool:
    """Shared by AFCU and Chase cards: ``d`` is no more than the lag before ``start``."""
    return d >= card_lag_floor(start)


_AMOUNT = re.compile(r"^(?:(\d{1,3}(?:,\d{3})*)\.(\d{2})|\.(\d{2}))(-?)$")
# Anything that looks like money; used to refuse amount-bearing prose/furniture lines.
AMOUNTISH = re.compile(r"\.\d\d(?!\d)")
_PERIOD = re.compile(
    r"Statement Period:\s+([A-Z][a-z]+ \d{1,2}, \d{4})\s+-\s+([A-Z][a-z]+ \d{1,2}, \d{4})$"
)


def parse_amount(text: str) -> Decimal | None:
    """Signed Decimal for an AFCU amount/balance token, else None."""
    m = _AMOUNT.match(text)
    if not m:
        return None
    if m.group(3) is not None:  # bare ".57" (sub-dollar, no leading zero); ".00" is zero
        value = Decimal(f"0.{m.group(3)}")
    else:
        value = Decimal(f"{m.group(1).replace(',', '')}.{m.group(2)}")
    if value == 0:
        return Decimal("0.00")
    return -value if m.group(4) else value


def require_amount(text: str, section: str, line_index: int) -> Decimal:
    """``parse_amount`` or ParseError (section + line index only, never the token)."""
    value = parse_amount(text)
    if value is None:
        raise ParseError(section, line_index, "bad amount")
    return value


def _month_date(text: str) -> date | None:
    try:
        return datetime.strptime(text, "%B %d, %Y").date()
    except ValueError:
        return None


def parse_period(line: str) -> tuple[date, date] | None:
    """(start, end) from a block's ``Statement Period: <Month D, YYYY> - <...>`` line."""
    m = _PERIOD.search(line.strip())
    if not m:
        return None
    start, end = _month_date(m.group(1)), _month_date(m.group(2))
    if start is None or end is None or start > end:
        return None
    return start, end


def header_label(text: str) -> str:
    """Underlined column headers extract as ``D_a_t_e_``; strip the underline glyphs."""
    return text.replace("_", "")


def row_date(mmdd: str, start: date, end: date) -> date | None:
    """MM/DD inside [start, end] (inclusive, Dec->Jan aware); None when it falls outside."""
    m = re.fullmatch(r"(\d{2})/(\d{2})", mmdd)
    if not m:
        return None
    for year in sorted({start.year, end.year}):
        try:
            d = date(year, int(m.group(1)), int(m.group(2)))
        except ValueError:
            continue
        if start <= d <= end:
            return d
    return None


__all__ = (
    "AMOUNTISH",
    "header_label",
    "parse_amount",
    "parse_period",
    "require_amount",
    "row_date",
)
