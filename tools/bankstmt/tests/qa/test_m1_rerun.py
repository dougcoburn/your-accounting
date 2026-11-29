"""QA M1 rerun: adversarial summary-block whitelist cases (synthetic only)."""

from __future__ import annotations

import pytest

from bankstmt.parsers.chase_business import ParseError, parse_words
from bankstmt.words import Word
from tests.synth import phrase, w
from tests.test_chase_business import amt, header, marker


def _block(*extra: list[Word], product: bool = True) -> list[Word]:
    words = header() + marker("start", "summary", 275.0)
    if product:
        words += phrase("Chase Platinum Business Checking", 39.0, 281.0)
    words += phrase("CHECKING SUMMARY", 39.0, 287.0)
    words += phrase("Beginning Balance", 39.0, 299.0) + [amt("$1.00", 299.0)]
    top = 311.0
    for e in extra:
        words += [Word(x.text, x.x0, x.x1, top, top + 8.0, x.page) for x in e]
        top += 12.0
    words += phrase("Ending Balance", 39.0, top) + [w("0", 253, top), amt("$1.00", top)]
    return words + marker("end", "summary", top + 12.0)


def test_baseline_block_parses() -> None:
    parse_words(_block())


@pytest.mark.parametrize(
    "text",
    [
        "Chase Business Complete Checking",  # product-name lookalike after rows
        pytest.param("Stray note about your checking summary"),  # F4
        pytest.param("CHECKING SUMMARY"),  # F5 repeated heading after rows
        pytest.param("Amount"),  # F5 column header after rows
    ],
)
def test_stray_line_after_rows_exits_3(text: str) -> None:
    with pytest.raises(ParseError) as e:
        parse_words(_block(phrase(text, 39.0, 0.0)))
    assert e.value.section == "summary"


@pytest.mark.parametrize("label", ["Interest Earned", "Total Withdrawals", "Overdraft Protection"])
def test_unknown_label_with_valid_amount_exits_3(label: str) -> None:
    with pytest.raises(ParseError) as e:
        parse_words(_block(phrase(label, 39.0, 0.0) + [w("1", 253, 0.0), amt("-5.00", 0.0)]))
    assert (e.value.section, e.value.reason) == ("summary", "unknown summary row")


def test_second_product_like_line_before_heading_exits_3() -> None:
    words = header() + marker("start", "summary", 275.0)
    words += phrase("Chase Platinum Business Checking", 39.0, 287.0)
    words += phrase("Another Product Line", 39.0, 299.0)
    words += phrase("CHECKING SUMMARY", 39.0, 311.0)
    words += phrase("Beginning Balance", 39.0, 323.0) + [amt("$1.00", 323.0)]
    words += phrase("Ending Balance", 39.0, 335.0) + [w("0", 253, 335.0), amt("$1.00", 335.0)]
    words += marker("end", "summary", 347.0)
    with pytest.raises(ParseError):
        parse_words(words)
