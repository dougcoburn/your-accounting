"""AFCU combined statement (``afcu.combined``), docs/spec.md section 4 "M3 decisions".

Pipeline: lines -> furniture dropped by exact pattern -> front matter, page-1
summary tables and the rewards box matched by exact pattern -> raw generic blocks
(heading, period, column header, BEGINNING/ENDING, boxes, prose, row lines) ->
column-position row extraction -> one ``AccountStatement`` per block.

Every line must match something; an unmatched line raises ParseError carrying
only a section name and the line index. No member-specific text lives here: the
page header that carries the member name is matched by structure only.
"""

from __future__ import annotations

import re
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from datetime import date, datetime
from decimal import Decimal

from bankstmt.accounts import (
    AccountSettings,
    load_accounts,
    lookup_heading_entry,
    normalize_heading,
)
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
)
from bankstmt.parsers.afcu_tokens import (
    AMOUNTISH,
    card_lag_floor,
    header_label,
    parse_amount,
    parse_period,
    require_amount,
    row_date,
)
from bankstmt.parsers.afcu_tokens import (
    CARD_DATE_LAG_DAYS as CARD_DATE_LAG_DAYS,  # re-exported (shared constant)
)
from bankstmt.parsers.chase_business import ParseError
from bankstmt.reconcile import ReconciliationError, ReconciliationFailure
from bankstmt.words import Line, Word

LAYOUT_ID = "afcu.combined"
BANK = "afcu"
SECTION = "transactions"
SECTION_TITLE = "Transactions"

AFCU_DEPOSIT_SUMMARY_KEYS = (
    "beginning_balance",
    "ending_balance",
    "dividends_period",
    "dividends_ytd",
)
# One key per equation-box term (BEGINNING BALANCE - PAYMENTS - OTHER CREDITS +
# PURCHASES + CASH ADVANCES + OTHER DEBITS + TOTAL INTEREST CHARGE = ENDING BALANCE).
AFCU_CARD_SUMMARY_KEYS = (
    "beginning_balance",
    "payments",
    "other_credits",
    "purchases",
    "cash_advances",
    "other_debits",
    "interest_charge",
    "ending_balance",
)
AFCU_LOAN_SUMMARY_KEYS = (
    "beginning_balance",
    "ending_balance",
    "interest_charge",
    "principal_paid",
)
AFCU_CREDIT_SUMMARY_KEYS = frozenset(
    {"dividends_period", "dividends_ytd", "payments", "other_credits", "principal_paid"}
)
AFCU_SUMMARY_KEYS = tuple(
    dict.fromkeys(AFCU_DEPOSIT_SUMMARY_KEYS + AFCU_CARD_SUMMARY_KEYS + AFCU_LOAN_SUMMARY_KEYS)
)
SUMMARY_CROSSCHECK = "summary_crosscheck"  # page-1 summary value != block value

# ----------------------------------------------------------------------------- furniture

_ACCT_LABEL = "Account" + " Number"  # printed label (built so no literal label+digits)
_MASKED_NO = r"X+\d{4}"  # masked account number: only the shape
_CID_LINE = re.compile(r"^\(cid:\d+\)(?: ?\(cid:\d+\))*$")
_PAGE_HEADER = re.compile(
    rf"^.+ {_ACCT_LABEL} - {_MASKED_NO} [A-Z][a-z]+ \d{{1,2}}, \d{{4}} Page - \d+ of \d+$"
)
_BACK_PAGE = (
    re.compile(
        r"^SENDCORRESPONDENCETO:P\.O\.BOX\d+,[A-Z]+,[A-Z]{2}\d{5} · AMERICAFIRST\.COM"
        r" · TOLL-FREE:[\d-]+$"
    ),
    re.compile(
        r"^THOSEWITHHEARINGORSPEECHIMPAIRMENTSCANDIAL\d+"
        r"ORUSEPREFERREDTELECOMMUNICATIONRELAYSERVICES\.$"
    ),
)

_FM_BANK = re.compile(r"^AmericaFirstFederalCreditUnion·[\d-]+·americafirst\.com$")
_FM_POBOX = re.compile(r"^P\.O\.Box\d+,[A-Za-z]+,[A-Z]{2}\d{5}$")
_FM_STMT_DATE = re.compile(r"^\d+ \d+ Statement Date: ([A-Z][a-z]+ \d{1,2}, \d{4})$")
_FM_TAG = re.compile(r"^#[A-Z0-9]+$")
_FM_ACCOUNT = re.compile(rf"^#[A-Z0-9]+# {_ACCT_LABEL}: {_MASKED_NO}$")
_FM_PAGE = re.compile(r"^Page Number \d+ of \d+$")
_FM_ADDRESS_MAX = 5
FYI = "fyi for your information"

SUMMARY_ANCHOR = "A Summary of Your Accounts A Summary of Your Loans"
_SUM_H1 = re.compile(r"^Ending \d{4}Dividends Ending Total Next \d{4}$")
_SUM_H2 = "Balance Balance AmountDue Payment Interest"
_SUM_LEFT = ("ending_balance", "dividends_ytd")
_SUM_RIGHT = ("ending_balance", "total_amount_due", "next_payment", "interest_ytd")

REWARDS = (
    "America First Rewards Summary",
    "REDEEMABLE REWARDS EARNED REWARDS USED EXPIRING EXPIRATION",
    "REWARDS POINTS LAST PERIOD LAST PERIOD REWARDS POINTS DATE",
)
_REWARDS_VALUES = re.compile(r"^(?:[\d,]+ ){3}[\d,]+(?: \d\d/\d\d/\d{4})?$")
_REWARDS_NOTES = (
    re.compile(
        r"^Rewards Points displayed are as of the \d+(?:st|nd|rd|th) of the previous month"
        r" and may not reflect your actual current balance\.$"
    ),
    re.compile(
        r"^Unredeemed Rewards Points expire five years from the end of the billing cycle"
        r" in which they were earned\.$"
    ),
)

# ----------------------------------------------------------------------------- blocks

_PERIOD_LINE = re.compile(r"^Statement Period: ")
_CONTINUED = re.compile(r"^(.*?),? Continued$")
_BEGIN = re.compile(r"^BEGINNING BALANCE (\S+)$")
_END = re.compile(r"^ENDING BALANCE (\S+)$")

_EQ_H1 = "BEGINNING OTHER CASH OTHER TOTALINTEREST ENDING"
_EQ_H2 = "BALANCE - PAYMENTS - CREDITS + PURCHASES + ADVANCES + DEBITS + CHARGE = BALANCE"
_PAY_H1 = "PAYMENT SCHEDULED PAST DUE TOTAL CREDIT DAILY VARIABLE ANNUAL"
_PAY_H2 = "DUE DATE PAYMENT AMOUNT AMOUNT DUE LIMIT PERIODIC RATE PERCENTAGE RATE"
# Payment-box columns, keyed by the header-line-1 word groups they sit under.
_PAY_COLS = (
    ("payment_due_date", ("PAYMENT",)),
    ("scheduled_payment", ("SCHEDULED",)),
    ("past_due_amount", ("PAST", "DUE")),
    ("total_amount_due", ("TOTAL",)),
    ("credit_limit", ("CREDIT",)),
    ("daily_periodic_rate", ("DAILY",)),
    ("annual_percentage_rate", ("VARIABLE", "ANNUAL")),
)
_PAY_VALUE = re.compile(r"^(?:\d\d/\d\d/\d{4}|\d+\.\d+%|[\d,]*\.\d\d-?)$")
_YTD_H = "Year-to-Date Fee and Interest Totals"
_YTD_FEES = re.compile(r"^\*Total fees charged in \d{4} (\S+)$")
_YTD_INTEREST = re.compile(r"^Total interest charged in \d{4} (\S+)$")
_YTD_NOTE = "*May not reflect fee reversals or waivers."
_RATE_NOTE = re.compile(
    r"^YourAnnualPercentageRateisfixedat \d+\.\d+%effectivethrough\d\d/\d\d/\d{4},"
    r"thereaftertheRatewillbevariablebasedontheCreditAgreement\.$"
)

# Prose blocks: anchor prefix -> ignored-section name. Prose lines may carry no
# amount except the exact amount-bearing forms listed in _PROSE_AMOUNT_LINES.
_PROSE_ANCHORS = (
    ("Late Payment Warning:", "late_payment_warning"),
    ("Minimum Payment Warning:", "minimum_payment_warning"),
    ("Average Daily Balance:", "average_daily_balance"),
    ("Daily Balance:", "daily_balance"),
)
_PERCENT = re.compile(r"\d*\.\d+%")
_PROSE_AMOUNT_LINES = (
    re.compile(r"^up to \$[\d,]+\.\d\d\.$"),
    re.compile(r"^payment \d+ month\(s\) [\d,]+\.\d\d$"),
    re.compile(r"^payment \d+ years? [\d,]+\.\d\d$"),
    # 3-year payoff row and its savings note (printed when a balance is carried).
    re.compile(r"^[\d,]+\.\d\d \d+ years? [\d,]+\.\d\d$"),
    re.compile(r"^\(Savings=\$[\d,]+\.\d\d\)$"),
)


@dataclass(frozen=True)
class _Columns:
    kind: AccountKind
    names: tuple[str, ...]
    labels: tuple[str, ...]  # underlined header labels, underscores stripped


# Column header line 1 (exact) -> kind, column names, expected underlined labels.
HEADERS: dict[str, _Columns] = {
    "Post Effective Transaction Account": _Columns(
        "deposit",
        ("post_date", "effective_date", "description", "amount", "balance"),
        ("Date", "Date", "TransactionDescription", "Amount", "Balance"),
    ),
    "Post Effective Check Transaction Account": _Columns(
        "deposit",
        ("post_date", "effective_date", "description", "check_number", "amount", "balance"),
        ("Date", "Date", "TransactionDescription", "Number", "Amount", "Balance"),
    ),
    "Effective Purchase Transaction Loan": _Columns(
        "card",
        ("effective_date", "purchase_date", "description", "amount", "balance"),
        ("Date", "Date", "TransactionDescription", "Amount", "Balance"),
    ),
    "Post Effective Transaction Interest Loan": _Columns(
        "loan",
        (
            "post_date",
            "effective_date",
            "description",
            "amount",
            "interest_charge",
            "principal",
            "balance",
        ),
        ("Date", "Date", "TransactionDescription", "Amount", "Charge", "Principal", "Balance"),
    ),
}
_DATE_COLS = frozenset({"post_date", "effective_date", "purchase_date"})
_MONEY_COLS = frozenset({"amount", "balance", "interest_charge", "principal"})
# Card posting lag: CARD_DATE_LAG_DAYS / card_lag_floor live in afcu_tokens (shared
# with Chase cards); card, effective and purchase dates use the same inclusive floor.
_SECONDARY_DATES = frozenset({"effective_date", "purchase_date"})
_COL_TOL = 8.0  # points a word's center may sit outside its header underline


def norm_heading(text: str) -> str:
    """Heading comparison form (same rule as accounts.normalize_heading)."""
    return normalize_heading(text)


@dataclass
class RawRow:
    """One extracted row: column name -> tokens, plus description lines as printed."""

    line_index: int
    cells: dict[str, list[str]]
    description_lines: list[str]
    wrapped: bool = False


@dataclass
class RawBlock:
    title: str  # heading as printed, ", Continued" removed
    line_index: int
    period: tuple[date, date]
    columns: _Columns | None = None
    spans: tuple[tuple[float, float], ...] = ()
    beginning: Decimal | None = None
    ending: Decimal | None = None
    row_lines: list[tuple[int, Line]] = field(default_factory=list)
    boxes: dict[str, dict[str, str]] = field(default_factory=dict)
    prose: list[str] = field(default_factory=list)


@dataclass(frozen=True)
class SummaryRow:
    side: str  # "accounts" | "loans"
    name: str  # as printed
    line_index: int
    values: dict[str, str]


@dataclass
class RawStatement:
    statement_date: date
    summary: list[SummaryRow]
    totals: dict[str, dict[str, str]]
    blocks: list[RawBlock]
    ignored: set[str]


# ----------------------------------------------------------------------------- helpers


def _text(line: Line) -> str:
    return line.text.strip()


def _is_furniture(line: Line) -> bool:
    t = _text(line)
    if not t or _CID_LINE.match(t):
        return True
    if line.page > 0 and _PAGE_HEADER.match(t):
        return True
    return any(p.match(t) for p in _BACK_PAGE)


def _month_date(text: str) -> date:
    return datetime.strptime(text, "%B %d, %Y").date()


def _center(w: Word) -> float:
    return (w.x0 + w.x1) / 2


def _nearest(x: float, centers: Sequence[float]) -> int:
    return min(range(len(centers)), key=lambda k: abs(centers[k] - x))


# ----------------------------------------------------------------------------- splitter


def _front_matter(lines: Sequence[tuple[int, Line]]) -> tuple[date, int]:
    """Validate page-1 front matter; return (statement date, position of summary anchor)."""
    stmt_date: date | None = None
    mode = ""  # "", "address", "prose"
    address = 0
    for pos, (i, line) in enumerate(lines):
        t = _text(line)
        if t == SUMMARY_ANCHOR:
            if stmt_date is None:
                raise ParseError("front_matter", i, "statement date missing")
            return stmt_date, pos
        if line.page != 0:
            break
        m = _FM_STMT_DATE.match(t)
        if m:
            stmt_date = _month_date(m.group(1))
            continue
        if _FM_BANK.match(t) or _FM_POBOX.match(t) or _FM_TAG.match(t):
            continue
        if _FM_ACCOUNT.match(t):
            mode, address = "address", 0
            continue
        if _FM_PAGE.match(t):
            mode = ""
            continue
        if t == FYI:
            mode = "prose"
            continue
        if mode == "address" and address < _FM_ADDRESS_MAX and not AMOUNTISH.search(t):
            address += 1
            continue
        if mode == "prose" and not AMOUNTISH.search(t):
            continue
        raise ParseError("front_matter", i, "unmatched line")
    raise ParseError("front_matter", lines[-1][0] if lines else 0, "summary anchor missing")


def _summary_side(
    words: Sequence[Word], centers: Sequence[float], keys: Sequence[str], i: int
) -> tuple[str, dict[str, str]]:
    name: list[str] = []
    values: dict[str, str] = {}
    for w in words:
        is_value = parse_amount(w.text) is not None or re.fullmatch(r"\d\d/\d\d/\d{4}", w.text)
        if not is_value:
            if values:
                raise ParseError("summary", i, "text after values")
            name.append(w.text)
            continue
        key = keys[_nearest(_center(w), centers)]
        if key in values:
            raise ParseError("summary", i, "two values in one column")
        values[key] = w.text
    return " ".join(name), values


def _summary(
    lines: Sequence[tuple[int, Line]], pos: int
) -> tuple[list[SummaryRow], dict[str, dict[str, str]], int]:
    i0, _anchor = lines[pos]
    if pos + 2 >= len(lines):
        raise ParseError("summary", i0, "truncated")
    i1, h1 = lines[pos + 1]
    i2, h2 = lines[pos + 2]
    if not _SUM_H1.match(_text(h1)):
        raise ParseError("summary", i1, "unexpected header")
    if _text(h2) != _SUM_H2:
        raise ParseError("summary", i2, "unexpected header")
    hw = h1.words
    # Loan names start right after the accounts table's last column (YYYYDividends).
    split_x = hw[1].x1 + 4
    left_c = [_center(hw[0]), _center(hw[1])]
    right_c = [_center(w) for w in hw[2:6]]
    rows: list[SummaryRow] = []
    totals: dict[str, dict[str, str]] = {}
    p = pos + 3
    while p < len(lines):
        i, line = lines[p]
        p += 1
        left = [w for w in line.words if w.x0 < split_x]
        right = [w for w in line.words if w.x0 >= split_x]
        lname, lvals = _summary_side(left, left_c, _SUM_LEFT, i)
        rname, rvals = _summary_side(right, right_c, _SUM_RIGHT, i)
        if lname == "Total:" or rname == "Total:":
            if (left and lname != "Total:") or (right and rname != "Total:"):
                raise ParseError("summary", i, "malformed total line")
            totals = {"accounts": lvals, "loans": rvals}
            return rows, totals, p
        for side, nm, vals, words in (
            ("accounts", lname, lvals, left),
            ("loans", rname, rvals, right),
        ):
            if not words:
                continue
            if not nm or "ending_balance" not in vals:
                raise ParseError("summary", i, "malformed summary row")
            rows.append(SummaryRow(side, nm, i, vals))
    raise ParseError("summary", i0, "total line missing")


def _heading_positions(lines: Sequence[tuple[int, Line]]) -> set[int]:
    return {
        p
        for p in range(len(lines) - 1)
        if _PERIOD_LINE.match(_text(lines[p + 1][1])) and not _PERIOD_LINE.match(_text(lines[p][1]))
    }


def prose_has_amount(text: str) -> bool:
    """A money amount in a notice paragraph (rates such as "4.49%" are not amounts)."""
    if not AMOUNTISH.search(_PERCENT.sub("", text)):
        return False
    return not any(rx.match(text) for rx in _PROSE_AMOUNT_LINES)


def _is_structural(t: str) -> bool:
    return bool(
        t in HEADERS
        or _BEGIN.match(t)
        or _END.match(t)
        or t in (_EQ_H1, _PAY_H1, _YTD_H, FYI)
        or _RATE_NOTE.match(t)
        or any(t.startswith(a) for a, _ in _PROSE_ANCHORS)
    )


def _prose_name(t: str) -> str | None:
    if t == FYI:
        return "fyi"
    for anchor, name in _PROSE_ANCHORS:
        if t.startswith(anchor):
            return name
    return None


def _money_tokens(line: Line, section: str, i: int, n: int) -> list[str]:
    toks = [w.text for w in line.words]
    if len(toks) != n:
        raise ParseError(section, i, "unexpected value count")
    for tok in toks:
        require_amount(tok, section, i)
    return toks


def _pay_box(h1: Line, values: Line, i: int) -> dict[str, str]:
    groups: list[float] = []
    for _, words in _PAY_COLS:
        ws = [w for w in h1.words if w.text in words]
        groups.append((min(w.x0 for w in ws) + max(w.x1 for w in ws)) / 2)
    out: dict[str, str] = {}
    for w in values.words:
        if not _PAY_VALUE.match(w.text):
            raise ParseError("payment_box", i, "bad value")
        key = _PAY_COLS[_nearest(_center(w), groups)][0]
        if key in out:
            raise ParseError("payment_box", i, "two values in one column")
        out[key] = w.text
    return out


def split_blocks(lines: Sequence[Line]) -> RawStatement:
    """Furniture + allowlist pass producing raw generic blocks; any unmatched line exits 3."""
    body = [(i, ln) for i, ln in enumerate(lines) if not _is_furniture(ln)]
    stmt_date, pos = _front_matter(body)
    summary, totals, p = _summary(body, pos)
    ignored: set[str] = set()
    heads = _heading_positions(body)

    # Rewards box (optional) and anything else before the first block heading.
    while p < len(body) and p not in heads:
        i, line = body[p]
        t = _text(line)
        if t == REWARDS[0]:
            if p + 3 >= len(body):
                raise ParseError("rewards", i, "truncated")
            if _text(body[p + 1][1]) != REWARDS[1] or _text(body[p + 2][1]) != REWARDS[2]:
                raise ParseError("rewards", i, "unexpected header")
            if not _REWARDS_VALUES.match(_text(body[p + 3][1])):
                raise ParseError("rewards", body[p + 3][0], "unexpected values")
            ignored.add("rewards_summary")
            p += 4
            continue
        if any(rx.match(t) for rx in _REWARDS_NOTES):
            p += 1
            continue
        raise ParseError("pre_block", i, "unmatched line")

    blocks: list[RawBlock] = []
    cur: RawBlock | None = None
    in_rows = False
    while p < len(body):
        i, line = body[p]
        t = _text(line)
        if p in heads:
            period = parse_period(_text(body[p + 1][1]))
            if period is None:
                raise ParseError("block", body[p + 1][0], "bad statement period")
            m = _CONTINUED.match(t)
            if m:
                if cur is None or norm_heading(m.group(1)) != norm_heading(cur.title):
                    raise ParseError("block", i, "continued heading without its block")
                if period != cur.period:
                    raise ParseError("block", body[p + 1][0], "period differs across pages")
            else:
                if any(norm_heading(b.title) == norm_heading(t) for b in blocks):
                    raise ParseError("block", i, "duplicate heading")
                cur = RawBlock(title=t, line_index=i, period=period)
                blocks.append(cur)
                in_rows = False
            p += 2
            continue
        if cur is None:
            raise ParseError("block", i, "unmatched line")
        sec = "block"
        if t in HEADERS:
            cols = HEADERS[t]
            if p + 1 >= len(body):
                raise ParseError(sec, i, "header without underline")
            ui, under = body[p + 1]
            labels = tuple(header_label(w.text) for w in under.words)
            if labels != cols.labels:
                raise ParseError(sec, ui, "unexpected column header")
            spans = tuple((w.x0, w.x1) for w in under.words)
            if cur.columns is not None and cur.columns != cols:
                raise ParseError(sec, i, "column header changed within block")
            cur.columns, cur.spans = cols, spans
            p += 2
            continue
        m = _BEGIN.match(t)
        if m:
            if cur.beginning is not None or cur.columns is None:
                raise ParseError(sec, i, "unexpected beginning balance")
            cur.beginning = require_amount(m.group(1), sec, i)
            in_rows = True
            p += 1
            continue
        m = _END.match(t)
        if m:
            if not in_rows:
                raise ParseError(sec, i, "unexpected ending balance")
            cur.ending = require_amount(m.group(1), sec, i)
            in_rows = False
            p += 1
            continue
        if t == _EQ_H1:
            if p + 2 >= len(body) or _text(body[p + 1][1]) != _EQ_H2:
                raise ParseError("equation_box", i, "unexpected header")
            vi, vline = body[p + 2]
            toks = _money_tokens(vline, "equation_box", vi, len(AFCU_CARD_SUMMARY_KEYS))
            cur.boxes["equation"] = dict(zip(AFCU_CARD_SUMMARY_KEYS, toks, strict=True))
            p += 3
            continue
        if t == _PAY_H1:
            if p + 2 >= len(body) or _text(body[p + 1][1]) != _PAY_H2:
                raise ParseError("payment_box", i, "unexpected header")
            cur.boxes["payment"] = _pay_box(line, body[p + 2][1], body[p + 2][0])
            p += 3
            continue
        if t == _YTD_H:
            if p + 3 >= len(body):
                raise ParseError("ytd_box", i, "truncated")
            fees = _YTD_FEES.match(_text(body[p + 1][1]))
            interest = _YTD_INTEREST.match(_text(body[p + 2][1]))
            if not fees or not interest or _text(body[p + 3][1]) != _YTD_NOTE:
                raise ParseError("ytd_box", i, "unexpected line")
            require_amount(fees.group(1), "ytd_box", body[p + 1][0])
            require_amount(interest.group(1), "ytd_box", body[p + 2][0])
            cur.boxes["ytd"] = {"ytd_fees": fees.group(1), "ytd_interest": interest.group(1)}
            p += 4
            continue
        if _RATE_NOTE.match(t):
            ignored.add("rate_disclosure")
            p += 1
            continue
        name = _prose_name(t)
        if name is not None and not in_rows:
            ignored.add(name)
            cur.prose.append(name)
            p += 1
            while p < len(body) and p not in heads:
                pt = _text(body[p][1])
                if _is_structural(pt):
                    break
                if prose_has_amount(pt):
                    raise ParseError(name, body[p][0], "amount in prose")
                p += 1
            continue
        if in_rows:
            cur.row_lines.append((i, line))
            p += 1
            continue
        raise ParseError(sec, i, "unmatched line")
    for b in blocks:
        if b.columns is None or b.beginning is None or b.ending is None:
            raise ParseError("block", b.line_index, "incomplete block")
    return RawStatement(stmt_date, summary, totals, blocks, ignored)


# ----------------------------------------------------------------------------- rows


def _column_of(w: Word, spans: Sequence[tuple[float, float]]) -> int | None:
    c = _center(w)
    for k, (x0, x1) in enumerate(spans):
        if x0 - _COL_TOL <= c <= x1 + _COL_TOL:
            return k
    return None


def extract_rows(block: RawBlock, section: str = "rows") -> list[RawRow]:
    """Column-position rows. Wrapped rows (spec rule #8): amount/balance may sit on a
    continuation line only if it has no date and the dated line has no amounts;
    amounts on both lines exit 3. Description-column numbers are never amounts."""
    assert block.columns is not None
    names = block.columns.names
    rows: list[RawRow] = []
    pending = False  # last row still waits for its amounts
    for i, line in block.row_lines:
        cells: dict[str, list[str]] = {}
        desc: list[str] = []
        for w in line.words:
            k = _column_of(w, block.spans)
            if k is None:
                raise ParseError(section, i, "word outside columns")
            col = names[k]
            if col == "description":
                desc.append(w.text)
                continue
            if col in _DATE_COLS and not re.fullmatch(r"\d\d/\d\d", w.text):
                raise ParseError(section, i, "bad date")
            if col in _MONEY_COLS:
                require_amount(w.text, section, i)
            if col == "check_number" and not w.text.isdigit():
                raise ParseError(section, i, "bad check number")
            if col in cells:
                raise ParseError(section, i, "two tokens in one column")
            cells[col] = [w.text]
        dated = any(c in cells for c in _DATE_COLS)
        has_money = any(c in cells for c in _MONEY_COLS)
        if dated:
            if pending:
                raise ParseError(section, i, "previous row has no amount")
            rows.append(RawRow(i, cells, [" ".join(desc)] if desc else []))
            pending = not has_money
        else:
            if not rows:
                raise ParseError(section, i, "continuation before first row")
            row = rows[-1]
            if has_money:
                if not pending:
                    raise ParseError(section, i, "amounts on both lines")
                if "check_number" in cells and "check_number" in row.cells:
                    raise ParseError(section, i, "two check numbers")
                row.cells.update(cells)
                row.wrapped = True
                pending = False
            elif cells:
                raise ParseError(section, i, "continuation with non-description cells")
            if desc:
                row.description_lines.append(" ".join(desc))
        if not has_money and not dated and not desc:
            raise ParseError(section, i, "empty line")
    if pending:
        raise ParseError(section, rows[-1].line_index, "row has no amount")
    for r in rows:
        if "amount" not in r.cells or "balance" not in r.cells:
            raise ParseError(section, r.line_index, "row without amount and balance")
        if not r.description_lines:
            raise ParseError(section, r.line_index, "row without description")
    return rows


# ----------------------------------------------------------------------------- assembly


def _direction(kind: AccountKind, amount: Decimal) -> Direction:
    """Trailing minus: deposit -> debit; card/loan -> credit (payment/credit)."""
    if kind == "deposit":
        return "debit" if amount < 0 else "credit"
    return "credit" if amount < 0 else "debit"


def _transactions(block: RawBlock, rows: Sequence[RawRow]) -> tuple[Transaction, ...]:
    assert block.columns is not None
    kind = block.columns.kind
    start, end = block.period
    out: list[Transaction] = []
    for r in rows:

        def d(col: str, r: RawRow = r, strict: bool = False) -> date | None:
            if col not in r.cells:
                return None
            if (
                col in _SECONDARY_DATES and not strict
            ):  # may precede the period (e.g. effective before post)
                v = row_date(r.cells[col][0], card_lag_floor(start), end)
            else:
                v = row_date(r.cells[col][0], start, end)
            if v is None:
                raise ParseError("rows", r.line_index, "date outside statement period")
            return v

        amount = require_amount(r.cells["amount"][0], "rows", r.line_index)
        balance = require_amount(r.cells["balance"][0], "rows", r.line_index)
        if amount == 0:
            # A zero row (e.g. a card's "INTEREST CHARGE 0.00" line) moves no money
            # and leaves the running balance unchanged; it is not a transaction.
            continue
        transaction_date: date | None = None
        if kind == "card":
            posted = d("effective_date")  # card posting date; may precede the period start
            purchase = d("purchase_date")
            if posted is None:
                raise ParseError("rows", r.line_index, "row without effective date")
            if purchase is not None and purchase != posted:
                transaction_date = purchase
            effective = None
        else:
            posted = d("post_date")
            if posted is None:
                raise ParseError("rows", r.line_index, "row without post date")
            effective = d("effective_date")
        out.append(
            Transaction(
                date=posted,
                amount=abs(amount),
                direction=_direction(kind, amount),
                description_lines=tuple(r.description_lines),
                section=SECTION,
                effective_date=effective,
                check_number=r.cells["check_number"][0] if "check_number" in r.cells else None,
                running_balance=balance,
                transaction_date=transaction_date,
            )
        )
    return tuple(out)


def _pair(summary: Sequence[SummaryRow], blocks: Sequence[RawBlock]) -> dict[int, SummaryRow]:
    """Block index -> summary row by longest unique heading prefix, one-to-one."""
    out: dict[int, SummaryRow] = {}
    used: set[int] = set()
    for bi, b in enumerate(blocks):
        h = norm_heading(b.title)
        cands = [
            (len(norm_heading(s.name)), si)
            for si, s in enumerate(summary)
            if h == norm_heading(s.name) or h.startswith(norm_heading(s.name) + " ")
        ]
        if not cands:
            raise ParseError("pairing", b.line_index, "block has no summary row")
        cands.sort(reverse=True)
        if len(cands) > 1 and cands[0][0] == cands[1][0]:
            raise ParseError("pairing", b.line_index, "ambiguous summary row")
        si = cands[0][1]
        if si in used:
            raise ParseError("pairing", b.line_index, "summary row paired twice")
        used.add(si)
        out[bi] = summary[si]
    for si, s in enumerate(summary):
        if si not in used:
            raise ParseError("pairing", s.line_index, "summary row has no block")
    return out


def _dec(text: str, section: str, i: int) -> Decimal:
    return require_amount(text, section, i)


def _crosscheck(raw: RawStatement, pairs: Mapping[int, SummaryRow]) -> list[ReconciliationFailure]:
    fails: list[ReconciliationFailure] = []

    def bad(idx: int) -> None:
        fails.append(ReconciliationFailure(SUMMARY_CROSSCHECK, idx))

    for bi, b in enumerate(raw.blocks):
        assert b.columns is not None and b.ending is not None
        s = pairs[bi]
        want_side = "accounts" if b.columns.kind == "deposit" else "loans"
        if s.side != want_side:
            raise ParseError("pairing", b.line_index, "summary row on the wrong side")
        if _dec(s.values["ending_balance"], "summary", s.line_index) != b.ending:
            bad(s.line_index)
        pay = b.boxes.get("payment", {})
        ytd = b.boxes.get("ytd", {})
        for skey, bval in (
            ("total_amount_due", pay.get("total_amount_due")),
            ("interest_ytd", ytd.get("ytd_interest")),
        ):
            if skey in s.values:
                sval = _dec(s.values[skey], "summary", s.line_index)
                if bval is None:
                    # A paid-off card or idle line prints no YTD box (or a blank
                    # payment box); only a zero summary figure agrees with that.
                    if sval != 0:
                        bad(s.line_index)
                elif sval != _dec(bval, "summary", s.line_index):
                    bad(s.line_index)
        if "next_payment" in s.values and (s.values["next_payment"] or None) != (
            pay.get("payment_due_date") or None
        ):
            bad(s.line_index)
        eq = b.boxes.get("equation")
        if eq is not None:
            if _dec(eq["beginning_balance"], "equation_box", b.line_index) != b.beginning:
                bad(b.line_index)
            if _dec(eq["ending_balance"], "equation_box", b.line_index) != b.ending:
                bad(b.line_index)
    for side in ("accounts", "loans"):
        tot = raw.totals.get(side, {})
        for key, text in tot.items():
            got = sum(
                (
                    _dec(s.values[key], "summary", s.line_index)
                    for s in raw.summary
                    if s.side == side and key in s.values and key != "next_payment"
                ),
                Decimal(0),
            )
            if key != "next_payment" and got != _dec(text, "summary", 0):
                bad(0)
    return fails


def _summary_model(b: RawBlock, s: SummaryRow, txns: Sequence[Transaction]) -> Summary:
    assert b.columns is not None
    lines: list[SummaryLine] = []
    kind = b.columns.kind

    def add(key: str, amount: Decimal) -> None:
        direction: Direction = "credit" if key in AFCU_CREDIT_SUMMARY_KEYS else "debit"
        lines.append(SummaryLine(key, key, None, abs(amount), direction))

    if kind == "deposit" and "dividends_ytd" in s.values:
        add("dividends_ytd", _dec(s.values["dividends_ytd"], "summary", s.line_index))
    if kind == "card":
        eq = b.boxes.get("equation")
        if eq is None:
            raise ParseError("equation_box", b.line_index, "card block without equation box")
        for key in AFCU_CARD_SUMMARY_KEYS[1:-1]:
            add(key, _dec(eq[key], "equation_box", b.line_index))
    sections = (SectionTotal(SECTION, len(txns)),)
    return Summary(b.beginning, b.ending, tuple(lines), sections=sections)


def _terms(b: RawBlock) -> tuple[tuple[str, str], ...] | None:
    assert b.columns is not None
    if b.columns.kind == "deposit":
        return None
    merged = {**b.boxes.get("payment", {}), **b.boxes.get("ytd", {})}
    return tuple(sorted(merged.items()))


_MEMBER = re.compile(r"accountnumber:x*(\d{4})")


def membership_last4(lines: Sequence[Line]) -> str | None:
    """Last 4 of the masked membership number on page 1 ("Account Number:
    XXXXXX1234"); None when absent or not exactly one."""
    found = {
        m.group(1)
        for ln in lines
        if ln.page == 0
        for m in [_MEMBER.search("".join(ln.text.split()).lower())]
        if m
    }
    return found.pop() if len(found) == 1 else None


def parse_lines(
    lines: Sequence[Line], accounts: Mapping[str, AccountSettings] | None = None
) -> Statement:
    raw = split_blocks(lines)
    settings = dict(load_accounts() if accounts is None else accounts)
    periods = {b.period for b in raw.blocks}
    if not raw.blocks:
        raise ParseError("block", 0, "no account blocks")
    if len(periods) != 1:  # the statement prints no separate header period
        raise ParseError("block", raw.blocks[0].line_index, "block periods differ")
    start, end = raw.blocks[0].period
    if raw.statement_date < end:
        raise ParseError("front_matter", 0, "statement date before period end")
    pairs = _pair(raw.summary, raw.blocks)
    fails = _crosscheck(raw, pairs)
    if fails:
        raise ReconciliationError(fails)
    member = membership_last4(lines)
    out: list[AccountStatement] = []
    for bi, b in enumerate(raw.blocks):
        assert b.columns is not None
        # unmapped -> UnmappedHeadingError (exit 3)
        st, by_member = lookup_heading_entry(settings, BANK, b.title, member)
        assert st.key is not None
        txns = _transactions(b, extract_rows(b))
        out.append(
            AccountStatement(
                account=Account(
                    product=b.title,
                    kind=b.columns.kind,
                    account_key=st.key,
                    # A membership entry's last4 is shared by the membership's
                    # other accounts; the distinct key identifies this section.
                    number_last4=None if by_member else st.last4,
                ),
                period=Period(start, end),
                summary=_summary_model(b, pairs[bi], txns),
                sections=(Section(SECTION, SECTION_TITLE, "mixed"),),
                transactions=txns,
                terms=_terms(b),
            )
        )
    return Statement(
        bank=BANK,
        layout=LAYOUT_ID,
        statement_period=Period(start, end),
        accounts=tuple(out),
        ignored_sections=tuple(sorted(raw.ignored)),
    )


__all__ = (
    "AFCU_CARD_SUMMARY_KEYS",
    "AFCU_DEPOSIT_SUMMARY_KEYS",
    "AFCU_LOAN_SUMMARY_KEYS",
    "HEADERS",
    "LAYOUT_ID",
    "RawBlock",
    "extract_rows",
    "norm_heading",
    "parse_lines",
    "split_blocks",
)
