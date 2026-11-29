"""The single internal statement model, shaped after ``bank-statement/1.0.0``.

Field names follow docs/spec.md section 5 / docs/schema.md. Derived serialization
fields (``index``, ``transaction_id``, ``source``, versions) are computed by the
serializer, not stored here. Money is ``Decimal``; transaction, section and
summary-line amounts are positive with an explicit ``direction``; balances are
signed. The model is lossless w.r.t. what the parsers read (description lines as
printed, section titles and Total lines, summary rows, daily balances,
fee-waiver figures) so JSON and extended ``DOUG.`` OFX never need the PDF again.
"""

from __future__ import annotations

import datetime as dt
import re
from dataclasses import dataclass
from decimal import Decimal
from typing import Literal

Direction = Literal["credit", "debit"]
# Section-level only, never emitted: "mixed" for a section holding both directions
# (consumer TRANSACTION DETAIL); every row still carries its own Direction.
SectionDirection = Literal["credit", "debit", "mixed"]
AccountKind = Literal["deposit", "loan", "card"]


def section_name(title: str) -> str:
    """Normalized section name: ``"ELECTRONIC WITHDRAWALS"`` -> ``electronic_withdrawals``."""
    return "_".join(re.findall(r"[a-z0-9]+", title.lower()))


@dataclass(frozen=True)
class Period:
    start: dt.date
    end: dt.date


@dataclass(frozen=True)
class Account:
    product: str
    kind: AccountKind
    account_key: str  # Chase: last 4 of the printed account number
    number_last4: str | None = None


@dataclass(frozen=True)
class Transaction:
    date: dt.date  # posted date
    amount: Decimal  # absolute value; the printed sign must agree with direction
    direction: Direction  # from the summary key, never from the printed sign
    description_lines: tuple[str, ...]  # exactly as printed (continuations kept)
    section: str  # normalized section name, see ``section_name``
    description_date: dt.date | None = None  # leading MM/DD inside the description
    effective_date: dt.date | None = None
    check_number: str | None = None
    running_balance: Decimal | None = None
    # Printed purchase/transaction date when it differs from ``date`` (AFCU Visa).
    # Not a transaction_id input; emitted from schema 1.1.0 (Full-stack).
    transaction_date: dt.date | None = None

    @property
    def description(self) -> str:
        """Lines joined by single spaces, whitespace collapsed (FITID input)."""
        return " ".join(" ".join(self.description_lines).split())


@dataclass(frozen=True)
class Section:
    """A printed transaction section; its rows are the transactions with this ``name``.

    The section's printed Total line and row count live in ``Summary.sections``.
    """

    name: str  # normalized, e.g. "deposits_and_additions"
    title: str  # heading as printed, e.g. "DEPOSITS AND ADDITIONS"
    direction: SectionDirection  # internal; not emitted in JSON


@dataclass(frozen=True)
class SectionTotal:
    """``summary.sections[]`` entry: one per printed transaction section."""

    name: str  # equals Section.name
    count: int  # rows parsed in the section
    printed_total: Decimal | None = None  # the section's "Total ..." line; absent if not printed


@dataclass(frozen=True)
class SummaryLine:
    name: str  # per-layout summary key (e.g. CHASE_BUSINESS_SUMMARY_KEYS); = Section.name
    title: str  # label as printed
    count: int | None
    amount: Decimal  # absolute value; the printed sign must agree with direction
    direction: Direction  # from the summary key, never from the printed sign


@dataclass(frozen=True)
class Summary:
    """Deposit-account summary block (checking/savings)."""

    beginning_balance: Decimal | None  # signed, as printed
    ending_balance: Decimal | None  # signed, as printed
    lines: tuple[SummaryLine, ...]  # activity rows (not beginning/ending)
    ending_count: int | None = None  # instance count printed on the Ending Balance row
    sections: tuple[SectionTotal, ...] = ()
    # Printed once, as a summary row; None when not printed.
    lowest_daily_balance: Decimal | None = None  # signed, as printed


@dataclass(frozen=True)
class DailyBalance:
    date: dt.date
    balance: Decimal  # signed


@dataclass(frozen=True)
class FeeWaiver:
    """``waived`` and ``fee_amount`` are None unless the statement prints them.

    The lowest daily balance lives in ``Summary.lowest_daily_balance``.
    """

    waived: bool | None = None
    fee_amount: Decimal | None = None


@dataclass(frozen=True)
class AccountStatement:
    account: Account
    period: Period
    summary: Summary
    sections: tuple[Section, ...]
    transactions: tuple[Transaction, ...]  # statement order
    daily_balances: tuple[DailyBalance, ...] | None = None
    fee_waiver: FeeWaiver | None = None
    terms: tuple[tuple[str, str], ...] | None = None  # card/loan; strings as printed

    def rows(self, section: Section) -> tuple[Transaction, ...]:
        return tuple(t for t in self.transactions if t.section == section.name)


@dataclass(frozen=True)
class Statement:
    bank: str  # "chase", "afcu"
    layout: str  # e.g. "chase.business_checking"
    statement_period: Period
    accounts: tuple[AccountStatement, ...]
    ignored_sections: tuple[str, ...] = ()
