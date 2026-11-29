"""Canonical JSON ``schema_version 1.0.0`` (docs/spec.md section 5, docs/schema.md).

Built directly from :class:`bankstmt.model.Statement`; :func:`load_statement`
is the inverse used by ``validate OUT.json`` to re-run reconciliation.
"""

from __future__ import annotations

import dataclasses
import datetime as dt
import json
from decimal import Decimal
from typing import Any, cast

from bankstmt import __version__
from bankstmt.fitid import (
    DupCounter,
    canonical_amount,
    canonical_balance,
    id_description,
    transaction_id,
)
from bankstmt.model import (
    Account,
    AccountStatement,
    DailyBalance,
    Direction,
    FeeWaiver,
    Period,
    Section,
    SectionDirection,
    SectionTotal,
    Statement,
    Summary,
    SummaryLine,
    Transaction,
)

# Emission switch (single place): the schema_version ``build_document`` writes by
# default. Readers accept every version in ``schema.SCHEMA_VERSIONS``. Flip to
# "1.1.0" together with Backend (needed once rows carry ``transaction_date``).
EMIT_SCHEMA_VERSION = "1.1.0"
SCHEMA_VERSION = EMIT_SCHEMA_VERSION  # backwards-compatible alias
EMITTABLE_VERSIONS = ("1.0.0", "1.1.0")
JSON = dict[str, Any]
FIXED_SUMMARY_KEYS = frozenset(
    {"beginning_balance", "ending_balance", "lowest_daily_balance", "sections"}
)


def summary_vocab(layout: str) -> tuple[str, ...]:
    """Closed per-layout summary vocabulary, owned by the layout's parser."""
    from bankstmt.parsers import afcu, chase_business, chase_card, chase_consumer

    vocabs = {
        afcu.LAYOUT_ID: afcu.AFCU_SUMMARY_KEYS,
        chase_business.LAYOUT_ID: chase_business.CHASE_BUSINESS_SUMMARY_KEYS,
        chase_consumer.LAYOUT_ID: chase_consumer.CHASE_CONSUMER_SUMMARY_KEYS,
        chase_card.LAYOUT_ID: chase_card.CHASE_CARD_SUMMARY_KEYS,
    }
    if layout in vocabs:
        return vocabs[layout]
    from bankstmt.parsers import registry

    m5 = registry.summary_keys(layout)
    if m5 is not None:
        return m5
    return _TEST_LAYOUTS.get(layout, ())


def production_layouts() -> frozenset[str]:
    """The real layout ids validate/export/verify accept (parser-owned constants)."""
    from bankstmt.parsers import afcu, chase_business, chase_card, chase_consumer, registry

    return frozenset(
        {afcu.LAYOUT_ID, chase_business.LAYOUT_ID, chase_consumer.LAYOUT_ID, chase_card.LAYOUT_ID}
        | set(registry.BY_LAYOUT)
    )


# Test-only hook: synthetic fixture layouts (layout id -> summary vocabulary). Empty in
# production; nothing in the CLI, env or config writes it. Tests register entries through
# the ``fixture_layouts`` pytest fixture (tests/conftest.py), which restores it afterwards.
_TEST_LAYOUTS: dict[str, tuple[str, ...]] = {}


def accepted_layout(layout: str) -> bool:
    """True for a production layout id or one registered through the test-only hook."""
    return layout in production_layouts() or layout in _TEST_LAYOUTS


# AFCU (afcu.AFCU_CREDIT_SUMMARY_KEYS) and Chase card credit-side keys are listed here to keep
# this module free of a parser import at load time.
CREDIT_SUMMARY_KEYS = frozenset(
    {
        "deposits_and_additions",
        "dividends_period",
        "dividends_ytd",
        "payments",
        "other_credits",
        "payments_and_credits",
        "principal_paid",
    }
)
# Layouts whose transaction section is one mixed-direction list.
MIXED_SECTION_LAYOUTS = frozenset({"chase.consumer_checking", "afcu.combined"})


def _period(p: Period) -> JSON:
    return {"start": p.start.isoformat(), "end": p.end.isoformat()}


def _txn(bank: str, layout: str, key: str, i: int, t: Transaction, dup: DupCounter) -> JSON:
    day = t.date.isoformat()
    amount = canonical_amount(t.amount)
    desc = id_description(t.description_lines, t.description_date is not None)
    seq = dup.next(day, t.direction, amount, desc)
    out: JSON = {
        "index": i,
        "transaction_id": transaction_id(bank, layout, key, day, t.direction, amount, desc, seq),
        "section": t.section,
        "date": day,
        "description": desc,
        "description_lines": list(t.description_lines),
        "amount": amount,
        "direction": t.direction,
    }
    if t.description_date is not None:
        out["description_date"] = t.description_date.isoformat()
    if t.effective_date is not None:
        out["effective_date"] = t.effective_date.isoformat()
    # 1.1.0 field; getattr keeps this working before the model gains the attribute.
    tdate: dt.date | None = getattr(t, "transaction_date", None)
    if tdate is not None:
        out["transaction_date"] = tdate.isoformat()
    if t.check_number is not None:
        out["check_number"] = t.check_number
    if t.running_balance is not None:
        out["running_balance"] = canonical_balance(t.running_balance)
    return out


def _summary(acct: AccountStatement) -> JSON:
    """Summary keys -> canonical strings: ``*_balance`` signed, activity totals unsigned."""
    s = acct.summary
    out: JSON = {}
    if s.beginning_balance is not None:
        out["beginning_balance"] = canonical_balance(s.beginning_balance)
    if s.ending_balance is not None:
        out["ending_balance"] = canonical_balance(s.ending_balance)
    if s.lowest_daily_balance is not None:
        out["lowest_daily_balance"] = canonical_balance(s.lowest_daily_balance)
    for line in s.lines:
        if line.name in out or line.name == "sections":
            raise ValueError("summary key collision")
        out[line.name] = canonical_amount(line.amount)
    sections: list[JSON] = []
    for t in s.sections:
        entry: JSON = {"name": t.name, "count": t.count}
        if t.printed_total is not None:
            entry["printed_total"] = canonical_amount(t.printed_total)
        sections.append(entry)
    out["sections"] = sections
    return out


def _account(bank: str, layout: str, acct: AccountStatement) -> JSON:
    a = acct.account
    ident: JSON = {"product": a.product, "kind": a.kind, "account_key": a.account_key}
    if a.number_last4 is not None:
        if len(a.number_last4) != 4 or not a.number_last4.isdigit():
            raise ValueError("number_last4 must be exactly 4 digits")
        ident["number_last4"] = a.number_last4
    dup = DupCounter()
    out: JSON = {
        "account": ident,
        "period": _period(acct.period),
        "summary": _summary(acct),
        "transactions": [
            _txn(bank, layout, a.account_key, i, t, dup) for i, t in enumerate(acct.transactions)
        ],
    }
    if acct.daily_balances is not None:
        out["daily_balances"] = [
            {"date": d.date.isoformat(), "balance": canonical_balance(d.balance)}
            for d in acct.daily_balances
        ]
    if acct.fee_waiver is not None:
        fw: JSON = {}
        if acct.fee_waiver.waived is not None:
            fw["waived"] = acct.fee_waiver.waived
        if acct.fee_waiver.fee_amount is not None:
            fw["fee_amount"] = canonical_amount(acct.fee_waiver.fee_amount)
        out["fee_waiver"] = fw
    if acct.terms is not None:
        out["terms"] = dict(acct.terms)
    return out


def build_document(
    stmt: Statement, *, source_sha256: str, pages: int, schema_version: str | None = None
) -> JSON:
    """``schema_version`` defaults to ``EMIT_SCHEMA_VERSION``; 1.0.0 cannot carry
    ``transaction_date`` (ValueError rather than silently dropping it)."""
    version = EMIT_SCHEMA_VERSION if schema_version is None else schema_version
    if version not in EMITTABLE_VERSIONS:
        raise ValueError("unsupported schema_version for emission")
    keys = [a.account.account_key for a in stmt.accounts]
    if len(set(keys)) != len(keys):
        raise ValueError("duplicate account_key on one statement")
    accounts = [_account(stmt.bank, stmt.layout, a) for a in stmt.accounts]
    if version == "1.0.0" and any(
        "transaction_date" in t for a in accounts for t in a["transactions"]
    ):
        raise ValueError("transaction_date needs schema_version 1.1.0")
    return {
        "schema_version": version,
        "parser_version": __version__,
        "bank": stmt.bank,
        "layout": stmt.layout,
        "source": {"sha256": source_sha256, "pages": pages},
        "statement_period": _period(stmt.statement_period),
        "accounts": accounts,
        "ignored_sections": sorted(stmt.ignored_sections),
    }


def dumps(doc: JSON) -> str:
    """Canonical serialization: sorted keys, fixed separators, UTF-8, trailing newline."""
    return (
        json.dumps(doc, sort_keys=True, ensure_ascii=False, indent=2, separators=(",", ": ")) + "\n"
    )


# --------------------------------------------------------------------------- JSON -> model


def _date(s: str) -> dt.date:
    return dt.date.fromisoformat(s)


def _opt_dec(v: Any) -> Decimal | None:
    return None if v is None else Decimal(cast(str, v))


def _load_account(a: JSON, mixed: bool = False) -> AccountStatement:
    """``mixed``: the layout's transaction sections hold both directions."""
    s = a["summary"]
    totals = tuple(
        SectionTotal(sec["name"], sec["count"], _opt_dec(sec.get("printed_total")))
        for sec in s.get("sections", [])
    )
    counts = {t.name: t.count for t in totals}

    from bankstmt.parsers import registry

    credit_keys = CREDIT_SUMMARY_KEYS | registry.credit_keys()

    def direction(name: str) -> Direction:
        return "credit" if name in credit_keys else "debit"

    # JSON carries no separate printed summary count; extract only writes documents
    # whose printed counts reconciled, so the section row count stands in for it.
    lines = tuple(
        SummaryLine(k, k, counts.get(k), Decimal(v), direction(k))
        for k, v in s.items()
        if k not in FIXED_SUMMARY_KEYS and isinstance(v, str)
    )
    txns = tuple(
        _with_transaction_date(
            Transaction(
                date=_date(t["date"]),
                amount=Decimal(t["amount"]),
                direction=t["direction"],
                description_lines=tuple(t["description_lines"]),
                section=t["section"],
                description_date=_date(t["description_date"]) if "description_date" in t else None,
                effective_date=_date(t["effective_date"]) if "effective_date" in t else None,
                check_number=t.get("check_number"),
                running_balance=_opt_dec(t.get("running_balance")),
            ),
            t,
        )
        for t in a["transactions"]
    )
    seen: dict[str, set[Direction]] = {}
    for t in txns:
        seen.setdefault(t.section, set()).add(t.direction)

    def section_direction(name: str) -> SectionDirection:
        dirs = seen.get(name, set())
        if mixed or len(dirs) > 1:
            return "mixed"
        return next(iter(dirs)) if dirs else direction(name)

    sections = tuple(
        Section(name=x.name, title=x.name, direction=section_direction(x.name)) for x in totals
    )
    fw = a.get("fee_waiver")
    ident = a["account"]
    return AccountStatement(
        account=Account(
            product=ident["product"],
            kind=ident["kind"],
            account_key=ident["account_key"],
            number_last4=ident.get("number_last4"),
        ),
        period=Period(_date(a["period"]["start"]), _date(a["period"]["end"])),
        summary=Summary(
            beginning_balance=_opt_dec(s.get("beginning_balance")),
            ending_balance=_opt_dec(s.get("ending_balance")),
            lines=lines,
            sections=totals,
            lowest_daily_balance=_opt_dec(s.get("lowest_daily_balance")),
        ),
        sections=sections,
        transactions=txns,
        daily_balances=None
        if "daily_balances" not in a
        else tuple(
            DailyBalance(_date(d["date"]), Decimal(d["balance"])) for d in a["daily_balances"]
        ),
        fee_waiver=None
        if fw is None
        else FeeWaiver(
            waived=fw.get("waived"),
            fee_amount=_opt_dec(fw.get("fee_amount")),
        ),
        terms=None if "terms" not in a else tuple(sorted(a["terms"].items())),
    )


def _with_transaction_date(txn: Transaction, raw: JSON) -> Transaction:
    """Carry 1.1.0 ``transaction_date`` into the model once it has that field."""
    if "transaction_date" in raw and "transaction_date" in {
        f.name for f in dataclasses.fields(Transaction)
    }:
        extra: dict[str, Any] = {"transaction_date": _date(raw["transaction_date"])}
        return dataclasses.replace(txn, **extra)
    return txn


def load_statement(doc: JSON) -> Statement:
    """Rebuild the model from a schema-valid document (titles become names)."""
    sp = doc["statement_period"]
    return Statement(
        bank=doc["bank"],
        layout=doc["layout"],
        statement_period=Period(_date(sp["start"]), _date(sp["end"])),
        accounts=tuple(
            _load_account(a, doc["layout"] in MIXED_SECTION_LAYOUTS) for a in doc["accounts"]
        ),
        ignored_sections=tuple(doc.get("ignored_sections", [])),
    )


__all__ = (
    "EMIT_SCHEMA_VERSION",
    "SCHEMA_VERSION",
    "build_document",
    "dumps",
    "load_statement",
    "summary_vocab",
)
