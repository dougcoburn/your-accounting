"""continued_heading furniture: only an exact known section title + continued (synthetic)."""

from __future__ import annotations

import pytest

from bankstmt.parsers.chase_business import furniture_kind, parse_words
from bankstmt.words import group_lines
from tests.synth import phrase
from tests.test_chase_business import _err, _one_section, tx


@pytest.mark.parametrize(
    "text",
    [
        "Secret stray note (continued)",
        "Secret stray note, continued",
        "Withdrawals (continued)",  # partial title
        "Deposits and Additions (continued)",  # another section's title
    ],
)
def test_stray_continued_line_is_a_parse_error(text: str) -> None:
    rows = tx("09/02", "First", "1.00", 322.0)
    rows += phrase(text, 36.0, 360.0)
    e = _err(_one_section(rows))
    assert (e.section, e.line_index) == ("other withdrawals", 2)
    assert e.reason == "unexpected line in transaction section"
    assert "Secret" not in str(e)


@pytest.mark.parametrize("text", ["OTHER WITHDRAWALS (continued)", "Other Withdrawals, continued"])
def test_real_continued_heading_is_skipped(text: str) -> None:
    rows = tx("09/02", "First", "1.00", 322.0)
    rows += phrase(text, 33.0, 360.0)
    rows += tx("09/03", "Second", "2.00", 380.0)
    (acct,) = parse_words(_one_section(rows)).accounts
    assert [t.description_lines for t in acct.transactions] == [("First",), ("Second",)]


def test_furniture_kind_needs_known_title() -> None:
    (line,) = group_lines(phrase("FEES (continued)", 33.0, 360.0))
    assert furniture_kind(line) is None
    assert furniture_kind(line, ("Fees",)) == "continued_heading"
    assert furniture_kind(line, ("Other Withdrawals",)) is None
