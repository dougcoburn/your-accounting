"""Synthetic Chase-business-checking-style statements (FAKE data only).

One ``Statement`` model drives both the coordinate word list and the reportlab
PDF, so expected values are known exactly. PDFs are only ever written to a
caller-supplied path (pytest ``tmp_path``); never commit them.
"""

from __future__ import annotations

from dataclasses import dataclass, replace
from datetime import date
from decimal import Decimal
from pathlib import Path
from typing import Literal

from reportlab.pdfbase.pdfmetrics import stringWidth
from reportlab.pdfgen import canvas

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
from bankstmt.words import Word

FONT = "Helvetica"
SIZE = 8.0
PAGE_W, PAGE_H = 612.0, 792.0
TOP_MARGIN = 60.0
LINE_H = 12.0
X_DATE, X_DESC, X_AMT_RIGHT = 40.0, 90.0, 560.0
X_DESC_CONT = 100.0
X_ACCT_LABEL, X_ACCT_NUM = 400.0, 470.0

DEP = "DEPOSITS AND ADDITIONS"
ELEC = "ELECTRONIC WITHDRAWALS"
FEES = "FEES"
TITLE_KIND: dict[str, Direction] = {DEP: "credit", ELEC: "debit", FEES: "debit"}
SUMMARY_LABEL = {DEP: "Deposits and Additions", ELEC: "Electronic Withdrawals", FEES: "Fees"}

D = Decimal


ACCOUNT_DIGITS = "000000001234"  # fake
LAST4 = ACCOUNT_DIGITS[-4:]
ACCOUNT = Account(
    product="Chase Business Checking", kind="deposit", account_key=LAST4, number_last4=LAST4
)


# ----------------------------------------------------------------- model build
def build(
    start: date,
    end: date,
    beginning: Decimal,
    rows: dict[str, list[Transaction]],
    *,
    lowest: bool = True,
) -> Statement:
    """Build a self-consistent statement from rows (summary/totals/dailies derived)."""
    sections: list[Section] = []
    totals: list[SectionTotal] = []
    summary: list[SummaryLine] = []
    txs: list[Transaction] = []
    for title in (DEP, ELEC, FEES):
        direction = TITLE_KIND[title]
        name = section_name(title)
        rs = [replace(r, section=name, direction=direction) for r in rows.get(title, [])]
        total = sum((r.amount for r in rs), D(0))
        label = SUMMARY_LABEL[title]
        summary.append(SummaryLine(section_name(label), label, len(rs), total, direction))
        if rs:
            sections.append(Section(name, title, direction))
            totals.append(SectionTotal(name, len(rs), total))
            txs += rs
    net: dict[date, Decimal] = {}
    for r in txs:
        sign = 1 if r.direction == "credit" else -1
        net[r.date] = net.get(r.date, D(0)) + sign * r.amount
    bal = beginning
    dailies: list[DailyBalance] = []
    for day in sorted(net):
        bal += net[day]
        dailies.append(DailyBalance(day, bal))
    low = min([beginning, *(d.balance for d in dailies)]) if lowest else None
    period = Period(start, end)
    acct = AccountStatement(
        account=ACCOUNT,
        period=period,
        summary=Summary(beginning, bal, tuple(summary), len(txs), tuple(totals), low),
        sections=tuple(sections),
        transactions=tuple(txs),
        daily_balances=tuple(dailies) or None,  # no section printed when empty
    )
    return Statement("chase", "chase.business_checking", period, (acct,))


def acct_of(stmt: Statement) -> AccountStatement:
    (acct,) = stmt.accounts
    return acct


def tx(posted: date, amount: str, *desc: str) -> Transaction:
    # section/direction are filled in by build()
    return Transaction(posted, D(amount), "credit", tuple(desc), "")


def _base_rows(y: int = 2026, m: int = 3) -> dict[str, list[Transaction]]:
    return {
        DEP: [
            tx(date(y, m, 2), "1250.00", "Remote Online Deposit 1"),
            tx(date(y, m, 9), "430.15", "Orig CO Name:Fake Payments Inc Descr:Settle"),
            tx(date(y, m, 20), "2000.00", "Deposit"),
        ],
        ELEC: [
            tx(date(y, m, 5), "312.40", "Orig CO Name:Example Utility Co Descr:Bill Pay"),
            tx(date(y, m, 20), "99.99", "Online Payment To Test Vendor LLC"),
        ],
        FEES: [tx(date(y, m, 28), "15.00", "Monthly Service Fee")],
    }


def fixture_basic() -> Statement:
    return build(date(2026, 3, 1), date(2026, 3, 31), D("5000.00"), _base_rows())


def fixture_page_break() -> Statement:
    deps = [
        tx(date(2026, 4, 1 + i % 28), f"{100 + i}.25", f"Fake Deposit {i:02d}") for i in range(70)
    ]
    return build(date(2026, 4, 1), date(2026, 4, 30), D("1000.00"), {DEP: deps})


def fixture_wrapped_descriptions() -> Statement:
    rows = _base_rows(2026, 5)
    rows[ELEC] = [
        tx(
            date(2026, 5, 7),
            "842.10",
            "Orig CO Name:Acme Test Supply Descr:Payment Sec:CCD",
            "Trace#:000000000000001 Eed:260507 Ind ID:Testid0001",
            "Ind Name:ACME TEST LLC Trn: 0000000001Tc",
            "Additional Info:Synthetic Wrap Line Four",
        ),
        tx(date(2026, 5, 12), "20.00", "Short One", "Wrap Two", "Wrap Three"),
    ]
    return build(date(2026, 5, 1), date(2026, 5, 31), D("7500.00"), rows)


def fixture_two_dates() -> Statement:
    rows = _base_rows(2026, 6)
    rows[ELEC] = [
        tx(date(2026, 6, 2), "64.12", "Card Purchase 05/30 Fake Diner Testville ST Card 0000"),
        tx(date(2026, 6, 15), "18.75", "Card Purchase With Pin 06/13 Example Mart Card 0000"),
    ]
    return build(date(2026, 6, 1), date(2026, 6, 30), D("3000.00"), rows)


def fixture_no_transactions() -> Statement:
    return build(date(2026, 2, 1), date(2026, 2, 28), D("812.33"), {})


def fixture_dec_jan() -> Statement:
    rows = {
        DEP: [
            tx(date(2025, 12, 18), "500.00", "Deposit"),
            tx(date(2026, 1, 3), "750.00", "Deposit"),
        ],
        ELEC: [
            tx(date(2025, 12, 31), "125.00", "Online Payment To Test Vendor LLC"),
            tx(date(2026, 1, 14), "60.00", "Card Purchase 01/12 Fake Diner Card 0000"),
        ],
    }
    return build(date(2025, 12, 16), date(2026, 1, 15), D("2000.00"), rows)


def fixture_million() -> Statement:
    rows = {
        DEP: [tx(date(2026, 7, 8), "1250000.00", "Fedwire Credit Via: Fake Bank Of Test")],
        ELEC: [
            tx(date(2026, 7, 9), "1000000.01", "Online Domestic Wire Transfer To ACME TEST LLC")
        ],
    }
    return build(date(2026, 7, 1), date(2026, 7, 31), D("2345678.90"), rows)


def fixture_negative_daily() -> Statement:
    rows = {
        DEP: [tx(date(2026, 8, 12), "900.00", "Deposit")],
        ELEC: [tx(date(2026, 8, 4), "450.00", "Online Payment To Test Vendor LLC")],
        FEES: [tx(date(2026, 8, 5), "34.00", "Insufficient Funds Fee")],
    }
    return build(date(2026, 8, 1), date(2026, 8, 31), D("200.00"), rows)


FIXTURES = {
    "basic": fixture_basic,
    "page_break": fixture_page_break,
    "wrapped_descriptions": fixture_wrapped_descriptions,
    "two_dates": fixture_two_dates,
    "no_transactions": fixture_no_transactions,
    "dec_jan": fixture_dec_jan,
    "million": fixture_million,
    "negative_daily": fixture_negative_daily,
}


# ------------------------------------------------------------------ mutations
MutationKind = Literal["alter_amount", "delete_row", "duplicate_row"]


def mutate(stmt: Statement, kind: MutationKind, section: int = 0, row: int = 0) -> Statement:
    """Return a copy with one row changed; summary/Total/dailies are left as printed."""
    acct = acct_of(stmt)
    name = acct.sections[section].name
    idx = [i for i, t in enumerate(acct.transactions) if t.section == name][row]
    txs = list(acct.transactions)
    if kind == "alter_amount":
        txs[idx] = replace(txs[idx], amount=txs[idx].amount + D("0.01"))
    elif kind == "delete_row":
        del txs[idx]
    else:
        txs.insert(idx, txs[idx])
    return replace(stmt, accounts=(replace(acct, transactions=tuple(txs)),))


# ------------------------------------------------------------------- rendering
def money(v: Decimal, dollar: bool = False) -> str:
    s = f"{abs(v):,.2f}"
    if dollar:
        s = "$" + s
    return ("-" + s) if v < 0 else s


@dataclass(frozen=True)
class Item:
    """A piece of text at a position; ``right`` means x is the right edge."""

    text: str
    x: float
    right: bool = False


Layout = list[list[list[Item]]]  # pages -> lines -> items


def _md(d: date) -> str:
    return f"{d.month:02d}/{d.day:02d}"


def layout(statement: Statement, lines_per_page: int = 50) -> Layout:
    stmt = acct_of(statement)
    pages: Layout = [[]]
    current: list[str] = []  # current section title, for continued headers

    def emit(items: list[Item]) -> None:
        if len(pages[-1]) >= lines_per_page:
            pages.append([])
            if current:
                pages[-1].append([Item(f"{current[0]} (continued)", X_DATE)])
        pages[-1].append(items)

    p0, p1 = stmt.period.start, stmt.period.end
    summ = stmt.summary
    assert summ.beginning_balance is not None and summ.ending_balance is not None
    emit([Item("JPMorgan Chase Bank, N.A.", X_DATE)])
    emit([Item("ACME TEST LLC", X_DATE)])
    emit([Item(f"{p0:%B} {p0.day}, {p0.year} through {p1:%B} {p1.day}, {p1.year}", X_DATE)])
    label = Item("Account Number:", X_ACCT_LABEL)
    emit([label, Item(ACCOUNT_DIGITS, X_ACCT_NUM)])
    emit([Item("*start*summary", X_DATE)])
    emit(
        [
            Item("CHECKING SUMMARY", X_DATE),
            Item("INSTANCES", 400, True),
            Item("AMOUNT", X_AMT_RIGHT, True),
        ]
    )
    emit(
        [
            Item("Beginning Balance", X_DATE),
            Item(money(summ.beginning_balance, True), X_AMT_RIGHT, True),
        ]
    )
    for sl in summ.lines:
        signed = sl.amount if sl.direction == "credit" else -sl.amount
        emit(
            [
                Item(sl.title, X_DATE),
                Item(str(sl.count), 400, True),
                Item(money(signed, True), X_AMT_RIGHT, True),
            ]
        )
    n = summ.ending_count
    emit(
        [
            Item("Ending Balance", X_DATE),
            Item(str(n), 400, True) if n is not None else Item("", 400),
            Item(money(summ.ending_balance, True), X_AMT_RIGHT, True),
        ]
    )
    if stmt.summary.lowest_daily_balance is not None:
        emit(
            [
                Item("Lowest Daily Balance", X_DATE),
                Item(money(stmt.summary.lowest_daily_balance, True), X_AMT_RIGHT, True),
            ]
        )
    emit([Item("*end*summary", X_DATE)])

    printed = {t.name: t.printed_total for t in stmt.summary.sections}
    for sec in stmt.sections:
        key = sec.title.lower()
        emit([Item(f"*start*{key}", X_DATE)])
        emit([Item(sec.title, X_DATE)])
        current.append(sec.title)
        emit([Item("DATE", X_DATE), Item("DESCRIPTION", X_DESC), Item("AMOUNT", X_AMT_RIGHT, True)])
        for r in stmt.rows(sec):
            emit(
                [
                    Item(_md(r.date), X_DATE),
                    Item(r.description_lines[0], X_DESC),
                    Item(money(r.amount), X_AMT_RIGHT, True),
                ]
            )
            for cont in r.description_lines[1:]:
                emit([Item(cont, X_DESC_CONT)])
        emit(
            [
                Item(f"Total {sec.title.title()}", X_DATE),
                Item(money(printed.get(sec.name) or D(0), True), X_AMT_RIGHT, True),
            ]
        )
        current.clear()
        emit([Item(f"*end*{key}", X_DATE)])

    if stmt.daily_balances:
        emit([Item("*start*daily ending balance", X_DATE)])
        emit([Item("DAILY ENDING BALANCE", X_DATE)])
        current.append("DAILY ENDING BALANCE")
        emit([Item("DATE", X_DATE), Item("AMOUNT", 300, True)])
        for db in stmt.daily_balances:
            emit([Item(_md(db.date), X_DATE), Item(money(db.balance), 300, True)])
        current.clear()
        emit([Item("*end*daily ending balance", X_DATE)])
    return pages


def _x0(it: Item) -> float:
    return it.x - stringWidth(it.text, FONT, SIZE) if it.right else it.x


# Section markers are printed in tiny type with word gaps above pdfplumber's x_tolerance,
# so the marker's tail words cluster next to it (as in real Chase statements).
MARKER_SIZE = 1.0
MARKER_GAP = 3.5


def _marker_tokens(it: Item) -> list[tuple[str, float, float]] | None:
    """(token, x0, x1) for a section-marker item, else None."""
    if not it.text.startswith(("*start*", "*end*")):
        return None
    x, out = _x0(it), []
    for tok in it.text.split():
        wdt = stringWidth(tok, FONT, MARKER_SIZE)
        out.append((tok, x, x + wdt))
        x += wdt + MARKER_GAP
    return out


def to_words(stmt: Statement, lines_per_page: int = 50) -> list[Word]:
    """Coordinate word list, roughly what pdfplumber ``extract_words`` returns."""
    out: list[Word] = []
    space = stringWidth(" ", FONT, SIZE)
    for pno, page in enumerate(layout(stmt, lines_per_page)):
        for lno, items in enumerate(page):
            top = TOP_MARGIN + lno * LINE_H
            for it in items:
                x = _x0(it)
                if (mt := _marker_tokens(it)) is not None:
                    mtop = top + (SIZE - MARKER_SIZE) * 0.8  # same baseline as SIZE text
                    for tok, x0, x1 in mt:
                        w = Word(tok, round(x0, 3), round(x1, 3), mtop, mtop + MARKER_SIZE, pno)
                        out.append(w)
                    continue
                for tok in it.text.split(" "):
                    if not tok:
                        x += space
                        continue
                    wdt = stringWidth(tok, FONT, SIZE)
                    out.append(Word(tok, round(x, 3), round(x + wdt, 3), top, top + SIZE, pno))
                    x += wdt + space
    return out


def to_pdf(stmt: Statement, path: Path, lines_per_page: int = 50) -> Path:
    c = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H), invariant=1)
    for page in layout(stmt, lines_per_page):
        c.setFont(FONT, SIZE)
        for lno, items in enumerate(page):
            baseline = PAGE_H - (TOP_MARGIN + lno * LINE_H) - SIZE * 0.8
            for it in items:
                if (mt := _marker_tokens(it)) is not None:
                    c.setFont(FONT, MARKER_SIZE)
                    for tok, x0, _ in mt:
                        c.drawString(x0, baseline, tok)
                    c.setFont(FONT, SIZE)
                    continue
                c.drawString(_x0(it), baseline, it.text)
        c.showPage()
    c.save()
    return path
