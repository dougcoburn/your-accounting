"""printed_total is optional: absent when no Total line, never null (spec feaa8d4, c2c2220)."""

from __future__ import annotations

import json
from dataclasses import replace
from decimal import Decimal

from bankstmt.model import AccountStatement, Statement
from bankstmt.output import build_document, dumps
from bankstmt.parsers.chase_business import parse_amount
from bankstmt.reconcile import SECTION_COUNT, SUMMARY_MISSING, check_all, reconcile_exit_code
from tests.chase_synth import FIXTURES, acct_of


def _without_totals(stmt: Statement) -> Statement:
    acct = acct_of(stmt)
    secs = tuple(replace(t, printed_total=None) for t in acct.summary.sections)
    acct = replace(acct, summary=replace(acct.summary, sections=secs))
    return replace(stmt, accounts=(acct,))


def _with(stmt: Statement, acct: AccountStatement) -> Statement:
    return replace(stmt, accounts=(acct,))


def _has_null(v: object) -> bool:
    if v is None:
        return True
    if isinstance(v, dict):
        return any(_has_null(x) for x in v.values())
    if isinstance(v, list):
        return any(_has_null(x) for x in v)
    return False


def test_absent_printed_total_skips_total_check() -> None:
    stmt = _without_totals(FIXTURES["basic"]())
    assert check_all(stmt) == []
    assert reconcile_exit_code(stmt) == 0


def test_serialized_section_without_total_has_no_key_and_no_null() -> None:
    stmt = _without_totals(FIXTURES["basic"]())
    text = dumps(build_document(stmt, source_sha256="0" * 64, pages=1))
    doc = json.loads(text)
    for sec in doc["accounts"][0]["summary"]["sections"]:
        assert "printed_total" not in sec
    assert not _has_null(doc)
    assert "null" not in text


def test_serialized_fixtures_never_contain_null() -> None:
    for make in FIXTURES.values():
        doc = json.loads(dumps(build_document(make(), source_sha256="0" * 64, pages=1)))
        assert not _has_null(doc)


def test_converse_nonzero_key_with_empty_section_exits_2() -> None:
    stmt = FIXTURES["basic"]()
    acct = acct_of(stmt)
    sec = acct.sections[0]
    txs = tuple(t for t in acct.transactions if t.section != sec.name)
    totals = tuple(
        replace(t, count=0, printed_total=None) if t.name == sec.name else t
        for t in acct.summary.sections
    )
    bad = replace(acct, transactions=txs, summary=replace(acct.summary, sections=totals))
    checks = {f.check for f in check_all(bad)}
    assert SUMMARY_MISSING in checks
    assert reconcile_exit_code(_with(stmt, bad)) == 2


def test_converse_nonzero_key_with_absent_section_exits_2() -> None:
    stmt = FIXTURES["basic"]()
    acct = acct_of(stmt)
    sec = acct.sections[0]
    bad = replace(
        acct,
        sections=acct.sections[1:],
        transactions=tuple(t for t in acct.transactions if t.section != sec.name),
        summary=replace(
            acct.summary,
            sections=tuple(t for t in acct.summary.sections if t.name != sec.name),
        ),
    )
    assert SUMMARY_MISSING in {f.check for f in check_all(bad)}


def test_absent_key_with_rows_exits_2_and_without_rows_is_zero() -> None:
    stmt = FIXTURES["basic"]()
    acct = acct_of(stmt)
    sec = acct.sections[0]
    lines = tuple(x for x in acct.summary.lines if x.name != sec.name)
    bad = replace(acct, summary=replace(acct.summary, lines=lines))
    assert SUMMARY_MISSING in {f.check for f in check_all(bad)}
    assert reconcile_exit_code(_with(stmt, bad)) == 2
    # empty section, no key: counts as 0, no SUMMARY_MISSING for it
    empty = replace(
        bad,
        transactions=tuple(t for t in acct.transactions if t.section != sec.name),
        summary=replace(
            bad.summary,
            sections=tuple(
                replace(t, count=0, printed_total=None) if t.name == sec.name else t
                for t in acct.summary.sections
            ),
        ),
    )
    fails = check_all(empty)
    assert not [f for f in fails if f.check in (SUMMARY_MISSING, SECTION_COUNT) and f.index == 0]


def test_minus_zero_normalizes() -> None:
    v = parse_amount("-0.00")
    assert v == Decimal("0.00") and not v.is_signed() and str(v) == "0.00"
    assert str(parse_amount("0.00-")) == "0.00"
