"""Checking reconcilers (business; consumer via check_consumer).

Failures name only the check and an index; never amounts or descriptions.
"""

from __future__ import annotations

import sys
from dataclasses import dataclass
from datetime import date
from decimal import Decimal

from bankstmt.exitcodes import EXIT_OK, EXIT_RECONCILIATION_FAILED
from bankstmt.model import AccountStatement, Statement

BALANCE_EQUATION = "balance_equation"
SECTION_COUNT = "section_count"  # rows vs summary item count
SECTION_TOTAL = "section_total"  # rows vs section Total line
SUMMARY_MISSING = "summary_missing"
SUMMARY_TOTAL = "summary_total"  # section Total line vs summary amount
DAILY_CHAIN = "daily_chain"
DAILY_ENDING = "daily_ending"
LOWEST_BALANCE = "lowest_balance"
ENDING_COUNT = "ending_count"  # summary Ending Balance instances vs transaction count
RUNNING_BALANCE = "running_balance"  # consumer: row balance != previous + amount
TRANSACTION_SUM = "transaction_sum"  # consumer: beginning + sum(rows) != ending
DATE_RANGE = "date_range"  # card row dated more than CARD_DATE_LAG_DAYS before opening
CONSUMER_LAYOUT = "chase.consumer_checking"
CARD_LAYOUT = "chase.credit_card"
AFCU_LAYOUT = "afcu.combined"


@dataclass(frozen=True)
class ReconciliationFailure:
    check: str
    index: int

    def __str__(self) -> str:
        return f"reconciliation failed: {self.check} at index {self.index}"


class ReconciliationError(Exception):
    def __init__(self, failures: list[ReconciliationFailure]) -> None:
        self.failures = failures
        super().__init__("; ".join(str(f) for f in failures))


def _signed(direction: str, amount: Decimal) -> Decimal:
    return amount if direction == "credit" else -amount


def check(acct: AccountStatement) -> list[ReconciliationFailure]:
    """Return every failure, in check order (empty list = reconciles)."""
    out: list[ReconciliationFailure] = []
    beginning, ending = acct.summary.beginning_balance, acct.summary.ending_balance
    if beginning is None or ending is None:
        return [ReconciliationFailure(BALANCE_EQUATION, 0)]
    dailies = acct.daily_balances or ()

    # 1. beginning + deposits - withdrawals == ending (from the summary block)
    net = sum((_signed(s.direction, s.amount) for s in acct.summary.lines), Decimal(0))
    if beginning + net != ending:
        out.append(ReconciliationFailure(BALANCE_EQUATION, 0))

    # 2. per-section: rows vs Total line vs summary
    summary = {s.name: s for s in acct.summary.lines}
    totals = {t.name: t for t in acct.summary.sections}
    for i, sec in enumerate(acct.sections):
        rows = acct.rows(sec)
        row_total = sum((r.amount for r in rows), Decimal(0))
        line = summary.get(sec.name)
        printed = totals.get(sec.name)
        if printed is None or printed.count != len(rows):
            out.append(ReconciliationFailure(SECTION_COUNT, i))
        # Total line: checked only when printed (printed_total absent -> skip).
        if printed is not None and printed.printed_total is not None:
            if row_total != printed.printed_total:
                out.append(ReconciliationFailure(SECTION_TOTAL, i))
        if line is None:
            # Absent summary key counts as 0 only if the section has no rows.
            if rows:
                out.append(ReconciliationFailure(SUMMARY_MISSING, i))
            continue
        if len(rows) != line.count:
            out.append(ReconciliationFailure(SECTION_COUNT, i))
        if row_total != line.amount:
            out.append(ReconciliationFailure(SUMMARY_TOTAL, i))
    # Converse: a nonzero summary key whose section is absent or has no rows.
    rows_by_name = {s.name: len(acct.rows(s)) for s in acct.sections}
    for i, line in enumerate(acct.summary.lines):
        if not rows_by_name.get(line.name) and (line.count or line.amount):
            out.append(ReconciliationFailure(SUMMARY_MISSING, i))

    if acct.summary.ending_count is not None and acct.summary.ending_count != len(
        acct.transactions
    ):
        out.append(ReconciliationFailure(ENDING_COUNT, 0))

    # 3. daily ending balance chain
    activity: dict[date, Decimal] = {}
    for r in acct.transactions:
        activity[r.date] = activity.get(r.date, Decimal(0)) + _signed(r.direction, r.amount)
    prev = beginning
    prev_day: date | None = None
    for i, db in enumerate(dailies):
        day_net = sum(
            (v for d, v in activity.items() if (prev_day is None or d > prev_day) and d <= db.date),
            Decimal(0),
        )
        if prev + day_net != db.balance:
            out.append(ReconciliationFailure(DAILY_CHAIN, i))
        prev, prev_day = db.balance, db.date
    if dailies and dailies[-1].balance != ending:
        out.append(ReconciliationFailure(DAILY_ENDING, len(dailies) - 1))
    if not dailies and activity:
        out.append(ReconciliationFailure(DAILY_CHAIN, 0))

    # 4. printed lowest daily balance == min(beginning, every listed daily balance);
    # days before the first posting carry the beginning balance.
    printed_low = acct.summary.lowest_daily_balance
    if printed_low is not None:
        low = min([beginning, *(d.balance for d in dailies)])
        if printed_low != low:
            out.append(ReconciliationFailure(LOWEST_BALANCE, 0))
    return out


def _accounts(stmt: Statement | AccountStatement) -> tuple[AccountStatement, ...]:
    return stmt.accounts if isinstance(stmt, Statement) else (stmt,)


def check_consumer(acct: AccountStatement) -> list[ReconciliationFailure]:
    """Consumer checking (spec section 6): one mixed-direction detail section.

    beginning + summary activity = ending; beginning + sum(signed rows) = ending;
    each running balance = previous + amount; credit/debit row sums equal the
    credit/debit summary totals, with the absent-key rule and its converse at the
    credit/debit level; printed count; lowest daily balance if printed.
    """
    s = acct.summary
    if s.beginning_balance is None or s.ending_balance is None:
        return [ReconciliationFailure(BALANCE_EQUATION, 0)]
    beginning, ending = s.beginning_balance, s.ending_balance
    out: list[ReconciliationFailure] = []
    if beginning + sum((_signed(x.direction, x.amount) for x in s.lines), Decimal(0)) != ending:
        out.append(ReconciliationFailure(BALANCE_EQUATION, 0))
    rows = acct.transactions
    if beginning + sum((_signed(r.direction, r.amount) for r in rows), Decimal(0)) != ending:
        out.append(ReconciliationFailure(TRANSACTION_SUM, 0))
    prev = beginning
    day_end: dict[date, Decimal] = {}
    for i, r in enumerate(rows):
        expected = prev + _signed(r.direction, r.amount)
        if r.running_balance is None or r.running_balance != expected:
            out.append(ReconciliationFailure(RUNNING_BALANCE, i))
        prev = r.running_balance if r.running_balance is not None else expected
        day_end[r.date] = prev
    if rows and prev != ending:
        out.append(ReconciliationFailure(RUNNING_BALANCE, len(rows)))
    for j, direction in enumerate(("credit", "debit")):
        row_sum = sum((r.amount for r in rows if r.direction == direction), Decimal(0))
        keys = [x for x in s.lines if x.direction == direction]
        key_sum = sum((x.amount for x in keys), Decimal(0))
        if (row_sum and not keys) or (key_sum and not row_sum):
            out.append(ReconciliationFailure(SUMMARY_MISSING, j))
        elif row_sum != key_sum:
            out.append(ReconciliationFailure(SUMMARY_TOTAL, j))
    for i, t in enumerate(s.sections):
        if t.count != sum(1 for r in rows if r.section == t.name):
            out.append(ReconciliationFailure(SECTION_COUNT, i))
        if t.printed_total is not None:
            out.append(ReconciliationFailure(SECTION_TOTAL, i))  # layout prints none
    if s.ending_count is not None and s.ending_count != len(rows):
        out.append(ReconciliationFailure(ENDING_COUNT, 0))
    if s.lowest_daily_balance is not None:
        if s.lowest_daily_balance != min([beginning, *day_end.values()]):
            out.append(ReconciliationFailure(LOWEST_BALANCE, 0))
    return out


# Loan path is UNVERIFIED (spec 4): the only real HELOC month has no rows, so loan
# running-balance/equation checks are covered by synthetic tests only.
LOAN_PATH_VERIFIED = False


def check_afcu(acct: AccountStatement) -> list[ReconciliationFailure]:
    """AFCU block (spec section 4, M3): signed rows = balance movement; running balances.

    Loan accounts: provisional, synthetic-only (``LOAN_PATH_VERIFIED`` is False).

    Deposit balances rise on credits; card/loan balances (owed) rise on debits. Card:
    the equation box holds (beginning - credits + debits = ending) and the row sums
    by direction equal the box's credit/debit terms. A block with no rows needs
    beginning = ending (falls out of the row-sum check).
    """
    s = acct.summary
    if s.beginning_balance is None or s.ending_balance is None:
        return [ReconciliationFailure(BALANCE_EQUATION, 0)]
    beginning, ending = s.beginning_balance, s.ending_balance
    up = "credit" if acct.account.kind == "deposit" else "debit"

    def delta(direction: str, amount: Decimal) -> Decimal:
        return amount if direction == up else -amount

    out: list[ReconciliationFailure] = []
    rows = acct.transactions
    if beginning + sum((delta(r.direction, r.amount) for r in rows), Decimal(0)) != ending:
        out.append(ReconciliationFailure(TRANSACTION_SUM, 0))
    prev = beginning
    for i, r in enumerate(rows):
        expected = prev + delta(r.direction, r.amount)
        if r.running_balance is None or r.running_balance != expected:
            out.append(ReconciliationFailure(RUNNING_BALANCE, i))
        prev = r.running_balance if r.running_balance is not None else expected
    if acct.account.kind == "card":
        net = sum((delta(x.direction, x.amount) for x in s.lines), Decimal(0))
        if beginning + net != ending:
            out.append(ReconciliationFailure(BALANCE_EQUATION, 0))
        for j, direction in enumerate(("credit", "debit")):
            row_sum = sum((r.amount for r in rows if r.direction == direction), Decimal(0))
            key_sum = sum((x.amount for x in s.lines if x.direction == direction), Decimal(0))
            if row_sum != key_sum:
                out.append(ReconciliationFailure(SUMMARY_TOTAL, j))
    for i, t in enumerate(s.sections):
        if t.count != sum(1 for r in rows if r.section == t.name):
            out.append(ReconciliationFailure(SECTION_COUNT, i))
    return out


# Chase card section -> summary key (spec 4 Chase cards item 2).
CARD_SECTION_KEYS = {
    "payments_and_other_credits": "payments_and_credits",
    "purchase": "purchases",
    "cash_advances": "cash_advances",
    "balance_transfers": "balance_transfers",
    "fees_charged": "fees",
    "interest_charged": "interest_charge",
}


def check_card(acct: AccountStatement) -> list[ReconciliationFailure]:
    """Chase card: roll-forward, each key = its section's rows (absent-key rule), counts.

    beginning + purchases + cash_advances + balance_transfers + fees + interest_charge
    - payments_and_credits = ending. Balances are positive when owed.
    """
    s = acct.summary
    if s.beginning_balance is None or s.ending_balance is None:
        return [ReconciliationFailure(BALANCE_EQUATION, 0)]
    out: list[ReconciliationFailure] = []
    keys = {x.name: x for x in s.lines}
    net = sum((-x.amount if x.direction == "credit" else x.amount for x in s.lines), Decimal(0))
    if s.beginning_balance + net != s.ending_balance:
        out.append(ReconciliationFailure(BALANCE_EQUATION, 0))
    rows = acct.transactions
    for j, (section, key) in enumerate(CARD_SECTION_KEYS.items()):
        mine = [r for r in rows if r.section == section]
        row_sum = sum((r.amount for r in mine), Decimal(0))
        line = keys.get(key)
        if line is None:
            if mine:
                out.append(ReconciliationFailure(SUMMARY_MISSING, j))
        elif line.amount != row_sum:
            out.append(ReconciliationFailure(SUMMARY_TOTAL, j))
    known = set(CARD_SECTION_KEYS)
    for i, r in enumerate(rows):
        if r.section not in known:
            out.append(ReconciliationFailure(SUMMARY_MISSING, i))
    for i, t in enumerate(s.sections):
        mine = [r for r in rows if r.section == t.name]
        if t.count != len(mine):
            out.append(ReconciliationFailure(SECTION_COUNT, i))
        if t.printed_total is not None and t.printed_total != sum(
            (r.amount for r in mine), Decimal(0)
        ):
            out.append(ReconciliationFailure(SECTION_TOTAL, i))
    return out


PRINTED_BALANCE = "printed_balance"  # M5: a printed balance row disagrees with the chain


def check_rollforward(acct: AccountStatement) -> list[ReconciliationFailure]:
    """M5 layouts: beginning + signed rows = ending; summary agrees with rows.

    Deposit balances rise on credits; card and loan balances (amount owed) rise on
    debits. When the statement prints an activity summary: beginning + signed
    summary lines = ending, and per direction the rows sum to the summary lines.
    Printed running balances must chain; printed section totals must equal rows.
    """
    s = acct.summary
    if s.beginning_balance is None or s.ending_balance is None:
        return [ReconciliationFailure(BALANCE_EQUATION, 0)]
    beginning, ending = s.beginning_balance, s.ending_balance
    up = "credit" if acct.account.kind == "deposit" else "debit"

    def delta(direction: str, amount: Decimal) -> Decimal:
        return amount if direction == up else -amount

    out: list[ReconciliationFailure] = []
    rows = acct.transactions
    if beginning + sum((delta(r.direction, r.amount) for r in rows), Decimal(0)) != ending:
        out.append(ReconciliationFailure(TRANSACTION_SUM, 0))
    prev = beginning
    for i, r in enumerate(rows):
        prev = prev + delta(r.direction, r.amount)
        if r.running_balance is not None and r.running_balance != prev:
            out.append(ReconciliationFailure(RUNNING_BALANCE, i))
            prev = r.running_balance
    if s.lines:
        net = sum((delta(x.direction, x.amount) for x in s.lines), Decimal(0))
        if beginning + net != ending:
            out.append(ReconciliationFailure(BALANCE_EQUATION, 0))
        for j, direction in enumerate(("credit", "debit")):
            row_sum = sum((r.amount for r in rows if r.direction == direction), Decimal(0))
            key_sum = sum((x.amount for x in s.lines if x.direction == direction), Decimal(0))
            if row_sum != key_sum:
                out.append(ReconciliationFailure(SUMMARY_TOTAL, j))
    for i, t in enumerate(s.sections):
        mine = [r for r in rows if r.section == t.name]
        if t.count != len(mine):
            out.append(ReconciliationFailure(SECTION_COUNT, i))
        if t.printed_total is not None and t.printed_total != sum(
            (r.amount for r in mine), Decimal(0)
        ):
            out.append(ReconciliationFailure(SECTION_TOTAL, i))
    return out


def check_all(stmt: Statement | AccountStatement) -> list[ReconciliationFailure]:
    from bankstmt.parsers import registry

    if isinstance(stmt, Statement) and stmt.layout in registry.BY_LAYOUT:
        return [f for acct in stmt.accounts for f in check_rollforward(acct)]
    if isinstance(stmt, Statement) and stmt.layout == AFCU_LAYOUT:
        return [f for acct in stmt.accounts for f in check_afcu(acct)]
    if isinstance(stmt, Statement) and stmt.layout == CARD_LAYOUT:
        return [f for acct in stmt.accounts for f in check_card(acct)]
    if isinstance(stmt, Statement) and stmt.layout == CONSUMER_LAYOUT:
        return [f for acct in stmt.accounts for f in check_consumer(acct)]
    return [f for acct in _accounts(stmt) for f in check(acct)]


def reconcile(stmt: Statement | AccountStatement) -> None:
    """Raise ReconciliationError if any check fails."""
    failures = check_all(stmt)
    if failures:
        raise ReconciliationError(failures)


def reconcile_exit_code(stmt: Statement | AccountStatement) -> int:
    """CLI helper: print failures (check + index only) to stderr; 2 on failure."""
    failures = check_all(stmt)
    for f in failures:
        print(f"error: {f}", file=sys.stderr)
    return EXIT_RECONCILIATION_FAILED if failures else EXIT_OK
