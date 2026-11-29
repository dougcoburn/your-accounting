"""Synthetic model statements for output-contract tests (made-up banks and text).

Chase documents come from the DS fixtures in ``tests.chase_synth`` (they reconcile);
``multi_statement`` is a fake credit-union deposit + card + loan for OFX coverage.
"""

from __future__ import annotations

from datetime import date
from decimal import Decimal
from pathlib import Path
from typing import Any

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
from bankstmt.output import build_document
from tests.chase_synth import FIXTURES

FAKE_SHA = "0" * 63 + "1"
P = Period(date(2026, 9, 1), date(2026, 9, 30))


def chase_statement(name: str = "wrapped_descriptions") -> Statement:
    return FIXTURES[name]()


def doc_of(stmt: Statement, pages: int = 2) -> dict[str, Any]:
    return build_document(stmt, source_sha256=FAKE_SHA, pages=pages)


def _t(sec: str, d: int, lines: tuple[str, ...], amt: str, direction: Direction) -> Transaction:
    return Transaction(date(2026, 9, d), Decimal(amt), direction, lines, sec)


def _acct(
    product: str,
    kind: Any,
    key: str,
    begin: str,
    end: str,
    txns: tuple[Transaction, ...],
    last4: str | None = None,
    terms: tuple[tuple[str, str], ...] | None = None,
) -> AccountStatement:
    names = list(dict.fromkeys(t.section for t in txns))
    secs = tuple(Section(n, n, next(t.direction for t in txns if t.section == n)) for n in names)
    lines = tuple(
        SummaryLine(
            n,
            n,
            sum(1 for t in txns if t.section == n),
            sum((t.amount for t in txns if t.section == n), Decimal(0)),
            s.direction,
        )
        for n, s in zip(names, secs, strict=True)
    )
    totals = tuple(SectionTotal(x.name, x.count or 0, x.amount) for x in lines)
    return AccountStatement(
        account=Account(product, kind, key, last4),
        period=P,
        summary=Summary(Decimal(begin), Decimal(end), lines, sections=totals),
        sections=secs,
        transactions=txns,
        terms=terms,
    )


def multi_statement(lines: tuple[str, ...] = ("Coffee  Shop", "  Downtown ")) -> Statement:
    deposit = _acct(
        "Share Draft",
        "deposit",
        "fakecu-checking",
        "-10.00",
        "1489.50",
        (
            _t("deposits", 3, ("Payroll Acme Widgets",), "1500.00", "credit"),
            _t("withdrawals", 4, lines, "0.25", "debit"),
            _t("withdrawals", 4, lines, "0.25", "debit"),
            _t("checks_paid", 8, ("Check",), "0.00", "debit"),
        ),
    )
    deposit = AccountStatement(
        **{
            **deposit.__dict__,
            "transactions": (
                *deposit.transactions[:3],
                Transaction(
                    date(2026, 9, 8),
                    Decimal("0.00"),
                    "debit",
                    ("Check",),
                    "checks_paid",
                    check_number="1001",
                ),
            ),
        }
    )
    card = _acct(
        "Fake Visa",
        "card",
        "fakecu-visa",
        "100.00",
        "1234567.89",
        (
            _t("purchases", 5, ("Big & <Tiny> Store",), "1234500.00", "debit"),
            _t("payments", 6, ("Payment Thank You",), "100.00", "credit"),
            _t("returns", 6, ("Refund",), "0.00", "credit"),
            _t("fees", 7, ("Late fee",), "67.89", "debit"),
            _t("interest_charged", 30, ("Interest on purchases",), "0.00", "debit"),
        ),
        last4="4242",
        terms=(("apr_purchases", "19.99"),),
    )
    loan = _acct(
        "Fake HELOC",
        "loan",
        "fakecu-heloc",
        "5000.00",
        "4900.00",
        (_t("payments", 9, ("Secret loan memo",), "100.00", "credit"),),
    )
    return Statement(
        "fakecu", "fakecu.combined", P, (deposit, card, loan), ("Rewards", "Disclosures")
    )


FAKE_BANK_ID = "999999999"  # placeholder; real values live only in local/accounts.toml


def fake_bank_ids(doc: dict[str, Any]) -> dict[str, str]:
    """Placeholder bank_id map covering every account in ``doc``."""
    return {f"{doc['bank']}:{a['account']['account_key']}": FAKE_BANK_ID for a in doc["accounts"]}


def write_accounts_toml(path: Path, doc: dict[str, Any]) -> Path:
    """Synthetic local/accounts.toml under ``path`` (a tmp dir) for ``doc``."""
    f = path / "local" / "accounts.toml"
    f.parent.mkdir(parents=True, exist_ok=True)
    body = "".join(
        f'[accounts."{ref}"]\nbank_id = "{v}"\n\n' for ref, v in fake_bank_ids(doc).items()
    )
    f.write_text(body, "utf-8")
    return f
