from __future__ import annotations

import re
from decimal import Decimal

import pytest

from bankstmt.exitcodes import EXIT_OK, EXIT_RECONCILIATION_FAILED
from bankstmt.reconcile import (
    BALANCE_EQUATION,
    DAILY_CHAIN,
    ENDING_COUNT,
    LOWEST_BALANCE,
    SECTION_COUNT,
    SECTION_TOTAL,
    ReconciliationError,
    check_all,
    reconcile,
    reconcile_exit_code,
)
from tests.chase_synth import FIXTURES, MutationKind, acct_of, mutate

MUTABLE = [n for n in sorted(FIXTURES) if acct_of(FIXTURES[n]()).sections]


@pytest.mark.parametrize("name", sorted(FIXTURES))
def test_fixture_reconciles(name: str) -> None:
    stmt = FIXTURES[name]()
    assert check_all(stmt) == []
    reconcile(stmt)
    assert reconcile_exit_code(stmt) == EXIT_OK


@pytest.mark.parametrize("name", MUTABLE)
@pytest.mark.parametrize(
    ("kind", "first"),
    [
        ("alter_amount", SECTION_TOTAL),
        ("delete_row", SECTION_COUNT),
        ("duplicate_row", SECTION_COUNT),
    ],
)
def test_mutation_rejected(
    name: str, kind: MutationKind, first: str, capsys: pytest.CaptureFixture[str]
) -> None:
    stmt = FIXTURES[name]()
    sec = len(acct_of(stmt).sections) - 1
    bad = mutate(stmt, kind, section=sec, row=0)
    failures = check_all(bad)
    assert failures[0].check == first and failures[0].index == sec
    assert any(f.check == DAILY_CHAIN for f in failures)
    with pytest.raises(ReconciliationError):
        reconcile(bad)
    assert reconcile_exit_code(bad) == EXIT_RECONCILIATION_FAILED
    err = capsys.readouterr().err
    # privacy: only check names and integer indexes, never amounts/descriptions
    for line in err.splitlines():
        assert re.fullmatch(r"error: reconciliation failed: [a-z_]+ at index \d+", line)
    for r in acct_of(stmt).transactions:
        assert f"{r.amount:,.2f}" not in err and str(r.amount) not in err
        assert all(d not in err for d in r.description_lines)


def test_balance_equation_and_lowest() -> None:
    from dataclasses import replace

    stmt = acct_of(FIXTURES["basic"]())
    assert stmt.summary.beginning_balance is not None
    summ = replace(stmt.summary, beginning_balance=stmt.summary.beginning_balance + Decimal("1"))
    bad = replace(stmt, summary=summ)
    assert BALANCE_EQUATION in {f.check for f in check_all(bad)}

    def low(v: Decimal | None) -> object:
        return replace(stmt, summary=replace(stmt.summary, lowest_daily_balance=v))

    assert [f.check for f in check_all(low(Decimal("-1")))] == [LOWEST_BALANCE]
    assert check_all(low(None)) == []


def test_ending_count() -> None:
    from dataclasses import replace

    stmt = acct_of(FIXTURES["basic"]())
    bad = replace(stmt, summary=replace(stmt.summary, ending_count=99))
    assert [f.check for f in check_all(bad)] == [ENDING_COUNT]


def _lowest_case(beginning: str, dailies: list[str], printed: str) -> list[str]:
    from dataclasses import replace
    from datetime import date

    from bankstmt.model import DailyBalance

    acct = acct_of(FIXTURES["no_transactions"]())
    days = tuple(DailyBalance(date(2026, 3, 2 + i), Decimal(b)) for i, b in enumerate(dailies))
    summ = replace(
        acct.summary,
        beginning_balance=Decimal(beginning),
        ending_balance=Decimal(dailies[-1]) if dailies else Decimal(beginning),
        lines=(),
        sections=(),
        ending_count=None,
        lowest_daily_balance=Decimal(printed),
    )
    acct = replace(acct, summary=summ, sections=(), transactions=(), daily_balances=days)
    return [f.check for f in check_all(acct) if f.check == LOWEST_BALANCE]


def test_lowest_daily_balance_pass() -> None:
    assert _lowest_case("100.00", ["80.00", "120.00"], "80.00") == []


def test_lowest_daily_balance_mismatch() -> None:
    assert _lowest_case("100.00", ["80.00", "120.00"], "90.00") == [LOWEST_BALANCE]


def test_lowest_daily_balance_beginning_is_minimum() -> None:
    assert _lowest_case("50.00", ["80.00", "120.00"], "50.00") == []
    assert _lowest_case("50.00", ["80.00", "120.00"], "80.00") == [LOWEST_BALANCE]


def test_lowest_daily_balance_mismatch_exits_2() -> None:
    from dataclasses import replace

    from bankstmt.reconcile import reconcile_exit_code

    stmt = FIXTURES["basic"]()
    acct = acct_of(stmt)
    bad = replace(acct, summary=replace(acct.summary, lowest_daily_balance=Decimal("-1")))
    assert reconcile_exit_code(replace(stmt, accounts=(bad,))) == 2
