"""Header period and account-number fields: anchored; conflicts raise ParseError (synthetic)."""

from __future__ import annotations

from datetime import date

import pytest

from bankstmt.parsers.chase_business import parse_words
from bankstmt.words import Word
from tests.synth import phrase, w
from tests.test_chase_business import _err, _one_section, header, tx


def _rows() -> list[Word]:
    return tx("09/02", "A", "1.00", 322.0)


@pytest.mark.parametrize(
    "text",
    [
        "Rates effective January 1, 2025 through December 31, 2025",
        "January 1, 2025 through December 31, 2025 promotional rate",
    ],
)
def test_period_inside_prose_is_ignored(text: str) -> None:
    st = parse_words(phrase(text, 40.0, 20.0) + _one_section(_rows()))
    assert (st.statement_period.start, st.statement_period.end) == (
        date(2026, 9, 1),
        date(2026, 9, 30),
    )


def test_repeated_identical_period_is_fine() -> None:
    words = _one_section(_rows()) + header(page=1)
    assert parse_words(words).statement_period.end == date(2026, 9, 30)


def test_conflicting_anchored_period_exits_3() -> None:
    words = phrase("January 1, 2025 through December 31, 2025", 40.0, 20.0)
    e = _err(words + _one_section(_rows()))
    assert (e.section, e.line_index, e.reason) == ("header", 1, "conflicting statement period")
    assert "2025" not in str(e)


@pytest.mark.parametrize(
    "period",
    [
        "September 31, 2026 through September 30, 2026",  # no such day
        "September 30, 2026 through September 1, 2026",  # reversed
    ],
)
def test_invalid_anchored_period_exits_3(period: str) -> None:
    e = _err(_one_section(_rows()) + header(period, 1))
    assert (e.section, e.reason) == ("header", "invalid statement period")


def test_missing_anchored_period_exits_3_without_fallback() -> None:
    words = _one_section(_rows())
    words = [x for x in words if x.top != 47.0]  # drop the header period line
    words += phrase("Rates effective September 1, 2026 through September 30, 2026", 40, 20)
    e = _err(words)
    assert (e.section, e.line_index, e.reason) == ("header", 0, "statement period not found")


def test_repeated_identical_account_number_is_fine() -> None:
    words = _one_section(_rows()) + header(page=1)
    assert {a.account.number_last4 for a in parse_words(words).accounts} == {"4321"}


def test_conflicting_account_number_exits_3() -> None:
    other = [w("Account", 362.0, 60.0, 1), w("Number:", 400.0, 60.0, 1)]
    other.append(w("000911112222", 436.0, 69.0, 1))
    e = _err(_one_section(_rows()) + other)
    assert (e.section, e.reason) == ("header", "conflicting account number")
    assert "2222" not in str(e) and "4321" not in str(e)
