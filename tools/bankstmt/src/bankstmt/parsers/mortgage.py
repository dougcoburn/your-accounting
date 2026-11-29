"""Shared mortgage-statement model (PHH, Mr. Cooper).

A mortgage statement becomes two accounts: the loan principal (kind ``loan``,
balance owed, rises on debits) and its escrow sub-account (kind ``deposit``,
``account_key`` ``<last4>-escrow``). Rows are the per-transaction Principal and
Escrow column figures; interest and fees are carried in the row description
because they move no balance. Servicers print only the closing principal and
escrow balances, so the opening balances are derived (closing minus this
statement's activity) and ``terms`` says so: the real check is that a derived
opening equals the previous statement's printed closing (chain check done by the
importer/report, not inside one statement).
"""

from __future__ import annotations

from datetime import date
from decimal import Decimal

from bankstmt.model import Period
from bankstmt.parsers.common import AccountBuilder


def builders(
    product: str,
    last4: str,
    period: Period,
    principal_end: Decimal,
    escrow_end: Decimal | None,
    rows: list[tuple[date, str, Decimal, Decimal, str]],
) -> list[AccountBuilder]:
    """``rows``: (date, description, principal, escrow, note); principal > 0 pays the
    loan down, < 0 adds to it; escrow > 0 is paid into escrow, < 0 is paid out."""
    loan = AccountBuilder(product, "loan", last4, period)
    loan.ending = principal_end
    sec = loan.section("Transaction Activity")
    for day, desc, principal, _escrow, note in rows:
        if principal:
            loan.add(sec, day, principal, "credit" if principal > 0 else "debit", [desc, note])
    owed_change = sum(
        (-r.amount if r.direction == "credit" else r.amount for r in loan.rows), Decimal(0)
    )
    loan.beginning = principal_end - owed_change
    loan.terms.append(("beginning_balance", "derived"))
    out = [loan]
    if escrow_end is not None:
        esc = AccountBuilder(
            product + " escrow", "deposit", last4, period, account_key=f"{last4}-escrow"
        )
        esc.ending = escrow_end
        esec = esc.section("Escrow Activity")
        for day, desc, _principal, escrow, note in rows:
            if escrow:
                esc.add(esec, day, escrow, "credit" if escrow > 0 else "debit", [desc, note])
        net = sum(
            (r.amount if r.direction == "credit" else -r.amount for r in esc.rows), Decimal(0)
        )
        esc.beginning = escrow_end - net
        esc.terms.append(("beginning_balance", "derived"))
        out.append(esc)
    return out
