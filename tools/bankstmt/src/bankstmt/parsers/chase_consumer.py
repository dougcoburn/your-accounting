"""Chase Total Checking (consumer) parser -> ``bankstmt.model``.

Layout ``chase.consumer_checking``. Differences from business checking: one
combined TRANSACTION DETAIL section with a signed AMOUNT column and a running
BALANCE column, bracketed by "Beginning Balance" / "Ending Balance" rows; the
summary prints amounts only (no instance counts); no daily-balance section.

Reuses the business parser's header, marker, amount, date and summary helpers so
both layouts share one set of hardening rules. Errors carry the section name and
a line index only, never row text.
"""

from __future__ import annotations

from collections.abc import Sequence
from dataclasses import dataclass
from dataclasses import replace as dc_replace
from datetime import date
from decimal import Decimal

from bankstmt.model import (
    Account,
    AccountStatement,
    Period,
    Section,
    SectionTotal,
    Statement,
    Summary,
    Transaction,
)
from bankstmt.parsers.chase_business import (
    _COL_SLOP,
    CONTINUATION_PITCH,
    ParseError,
    _desc_date,
    _mmdd,
    _norm,
    _parse_summary,
    _RawSection,
    _row_date,
    _sections,
    furniture_kind,
    parse_account_last4,
    parse_amount,
    parse_period,
)
from bankstmt.words import DEFAULT_Y_TOLERANCE, Line, Word, group_lines

LAYOUT_ID = "chase.consumer_checking"
PRODUCT = "Chase Total Checking"  # fallback only when the summary prints no product line

# Closed summary vocabulary for this layout (snake_case of the printed labels); its
# own constant even where names overlap business checking. Activity rows store abs()
# with direction from the key; lowest_daily_balance follows the min rule if printed.
CHASE_CONSUMER_SUMMARY_KEYS: tuple[str, ...] = (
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
CHASE_CONSUMER_CREDIT_KEYS = frozenset({"deposits_and_additions"})

SUMMARY_SECTION = "summary"
DETAIL_SECTION = "transaction detail"
DETAIL_NAME = "transaction_detail"
DETAIL_TITLE = "TRANSACTION DETAIL"
# Marker names whose blocks are prose (listed in ignored_sections). Any
# amount-shaped token inside one is a ParseError; any other marker name is too.
IGNORED_SECTIONS = (
    "post transaction detail",
    "dre",
    "after address message area",
    "message area",
    "post summary message",
)


def _known(name: str, key: str) -> bool:
    # Marker names sometimes carry trailing tiny-type words; match whole-word prefix.
    return name == key or name.startswith(key + " ")


@dataclass(frozen=True)
class _Cols:
    date_max_x0: float
    desc_x0: float
    amount_min_x1: float  # amount word must end right of this ...
    amount_max_x1: float  # ... and at or before the AMOUNT header's right edge
    balance_min_x1: float


def _columns(line: Line) -> _Cols | None:
    by = {w.text.upper(): w for w in line.words}
    if _norm(line.text) != "datedescriptionamountbalance":
        return None
    d, desc, a = by["DATE"], by["DESCRIPTION"], by["AMOUNT"]
    return _Cols(
        date_max_x0=(d.x1 + desc.x0) / 2.0,
        desc_x0=desc.x0 - _COL_SLOP,
        amount_min_x1=desc.x1,
        amount_max_x1=a.x1 + _COL_SLOP,
        balance_min_x1=a.x1 + _COL_SLOP,
    )


@dataclass
class _Detail:
    rows: list[Transaction]
    beginning: Decimal | None
    ending: Decimal | None


def _amount_at(w: Word, lo: float, hi: float | None) -> Decimal | None:
    if w.x1 <= lo or (hi is not None and w.x1 > hi):
        return None
    return parse_amount(w.text)


def _parse_detail(raw: _RawSection, start: date, end: date) -> _Detail:
    """TRANSACTION DETAIL: title, column header, Beginning row, dated rows, Ending row.

    Each dated row is DATE [desc-date] DESCRIPTION AMOUNT BALANCE; the AMOUNT sign
    gives the direction (stored as abs). Wrapped description lines sit in the
    description column within CONTINUATION_PITCH. Anything else must be exact
    page furniture or the exact continued heading of this section.
    """
    cols: _Cols | None = None
    seen_title = False
    beginning: Decimal | None = None
    ending: Decimal | None = None
    rows: list[Transaction] = []
    prev: Line | None = None
    titles = (DETAIL_TITLE, raw.name)

    for idx, line in enumerate(raw.lines):
        text = _norm(line.text)
        if cols is None:
            if text == _norm(DETAIL_TITLE) and not seen_title:
                seen_title = True
            elif (hdr := _columns(line)) is not None:
                cols = hdr
            elif furniture_kind(line, titles) is None:
                raise ParseError(raw.name, idx, "unexpected line before column header")
            continue
        if ending is not None:
            if furniture_kind(line, titles) is None:
                raise ParseError(raw.name, idx, "unexpected line after ending balance")
            continue
        if _columns(line) is not None and rows:  # header repeated on a continued page
            prev = None
            continue
        words = line.words
        last = words[-1]
        label = _norm(" ".join(w.text for w in words[:-1]))
        if label in ("beginningbalance", "endingbalance"):
            bal = _amount_at(last, cols.balance_min_x1, None)
            if bal is None:
                raise ParseError(raw.name, idx, "balance row without balance")
            if label == "beginningbalance":
                if beginning is not None or rows:
                    raise ParseError(raw.name, idx, "unexpected beginning balance row")
                beginning = bal
            else:
                if beginning is None:
                    raise ParseError(raw.name, idx, "ending balance before beginning balance")
                ending = bal
            prev = None
            continue
        first = words[0]
        mmdd = _mmdd(first.text) if first.x0 < cols.date_max_x0 else None
        if mmdd is not None:
            if beginning is None:
                raise ParseError(raw.name, idx, "transaction before beginning balance")
            if len(words) < 4:
                raise ParseError(raw.name, idx, "transaction row without amount and balance")
            bal = _amount_at(last, cols.balance_min_x1, None)
            amt = _amount_at(words[-2], cols.amount_min_x1, cols.amount_max_x1)
            if bal is None or amt is None:
                raise ParseError(raw.name, idx, "transaction row without amount and balance")
            posted = _row_date(raw.name, idx, mmdd, start, end)
            if not start <= posted <= end:
                raise ParseError(raw.name, idx, "posting date outside statement period")
            desc_words = list(words[1:-2])
            if not desc_words or desc_words[0].x0 < cols.desc_x0:
                raise ParseError(raw.name, idx, "transaction row without description")
            desc_date: date | None = None
            # Leading MM/DD -> description_date (spec section 4); text stays verbatim.
            if len(desc_words) > 1 and (dd := _mmdd(desc_words[0].text)) is not None:
                desc_date = _desc_date(dd, posted)
            rows.append(
                Transaction(
                    date=posted,
                    amount=abs(amt),
                    direction="debit" if amt < 0 else "credit",
                    description_lines=(" ".join(w.text for w in desc_words),),
                    section=DETAIL_NAME,
                    description_date=desc_date,
                    running_balance=bal,
                )
            )
            prev = line
            continue
        if any(parse_amount(w.text) is not None for w in words):
            raise ParseError(raw.name, idx, "amount without transaction date")
        if (
            rows
            and prev is not None
            and prev.page == line.page
            and line.top - prev.top <= CONTINUATION_PITCH
            and first.x0 >= cols.desc_x0
        ):
            cur = rows[-1]
            rows[-1] = dc_replace(cur, description_lines=(*cur.description_lines, line.text))
            prev = line
        elif furniture_kind(line, titles) is None:
            raise ParseError(raw.name, idx, "unexpected line in transaction section")
        else:
            prev = None
    if cols is None:
        raise ParseError(raw.name, 0, "column header not found")
    if beginning is None or ending is None:
        raise ParseError(raw.name, len(raw.lines), "beginning or ending balance row not found")
    return _Detail(rows, beginning, ending)


def _check_ignored(raw: _RawSection) -> None:
    """Any amount in a prose block is an error, except a fee-waiver threshold quoted
    as "<amount> or more" (e.g. "balances of $1.00 or more")."""
    for idx, line in enumerate(raw.lines):
        words = [w.text for w in line.words]
        for j, text in enumerate(words):
            if parse_amount(text) is None:
                continue
            nxt = [t.lower().rstrip(",.") for t in words[j + 1 : j + 3]]
            if nxt == ["or", "more"]:
                continue
            raise ParseError(raw.name, idx, "amount in ignored section")


def parse_lines(lines: Sequence[Line]) -> Statement:
    outside, raws = _sections(lines)
    start, end = parse_period(lines)
    last4 = parse_account_last4(outside)
    summary = None
    detail: _Detail | None = None
    ignored: list[str] = []
    # A detail table that runs onto the next page prints as consecutive
    # "transaction detail" marker blocks. A block continues the previous one only
    # when that one has no Ending Balance row yet and the new block has lines; any
    # other repeat stays a duplicate section.
    merged: list[_RawSection] = []
    for raw in raws:
        if (
            merged
            and raw.lines
            and _known(raw.name, DETAIL_SECTION)
            and _known(merged[-1].name, DETAIL_SECTION)
            and not any(_norm(ln.text).startswith("endingbalance") for ln in merged[-1].lines)
        ):
            merged[-1] = _RawSection(merged[-1].name, [*merged[-1].lines, *raw.lines])
        else:
            merged.append(raw)
    raws = merged
    for i, raw in enumerate(raws):
        if raw.name == SUMMARY_SECTION:
            if summary is not None:
                raise ParseError(raw.name, 0, "duplicate section")
            summary = _parse_summary(raw, CHASE_CONSUMER_SUMMARY_KEYS, CHASE_CONSUMER_CREDIT_KEYS)
        elif _known(raw.name, DETAIL_SECTION):
            if detail is not None:
                raise ParseError(DETAIL_SECTION, 0, "duplicate section")
            detail = _parse_detail(raw, start, end)
        elif (key := next((k for k in IGNORED_SECTIONS if _known(raw.name, k)), None)) is not None:
            _check_ignored(raw)
            if key not in ignored:
                ignored.append(key)
        else:
            raise ParseError("sections", i, "unknown section")
    if summary is None:
        raise ParseError(SUMMARY_SECTION, 0, "section not found")
    if detail is None:
        raise ParseError(DETAIL_SECTION, 0, "section not found")
    names = [ln.name for ln in summary.lines]
    if len(set(names)) != len(names):
        raise ParseError(SUMMARY_SECTION, 0, "duplicate summary row")
    if summary.beginning is None or summary.ending is None:
        raise ParseError(SUMMARY_SECTION, 0, "beginning or ending balance not found")
    # The detail's Beginning/Ending rows repeat the summary values; a conflict is
    # treated like a conflicting header field.
    if detail.beginning != summary.beginning:
        raise ParseError(DETAIL_SECTION, 0, "conflicting beginning balance")
    if detail.ending != summary.ending:
        raise ParseError(DETAIL_SECTION, 0, "conflicting ending balance")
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
            sections=(SectionTotal(name=DETAIL_NAME, printed_total=None, count=len(detail.rows)),),
            lowest_daily_balance=summary.lowest,
        ),
        # One section holding both directions; rows carry their own direction.
        sections=(Section(name=DETAIL_NAME, title=DETAIL_TITLE, direction="mixed"),),
        transactions=tuple(detail.rows),
        daily_balances=None,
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
