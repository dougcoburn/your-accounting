from __future__ import annotations

import pytest

from bankstmt.words import extract_lines, extract_words, group_lines
from tests.synth import w


def test_groups_by_y_with_tolerance_and_sorts_by_x() -> None:
    words = [w("b", 100, 50.0), w("a", 40, 51.5), w("c", 40, 62.0), w("d", 200, 49.0)]
    lines = group_lines(words, y_tolerance=3.0)
    assert [ln.text for ln in lines] == ["a b d", "c"]
    assert lines[0].top == 49.0


def test_tolerance_is_configurable() -> None:
    words = [w("a", 40, 50.0), w("b", 100, 52.0)]
    assert len(group_lines(words, y_tolerance=1.0)) == 2
    assert len(group_lines(words, y_tolerance=2.0)) == 1


def test_pages_never_merge() -> None:
    words = [w("a", 40, 50.0, page=1), w("b", 40, 50.0, page=0)]
    lines = group_lines(words)
    assert [(ln.page, ln.text) for ln in lines] == [(0, "b"), (1, "a")]


def test_line_geometry_and_empty() -> None:
    (line,) = group_lines([w("ab", 10, 5.0), w("cd", 30, 6.0)])
    assert line.x0 == 10 and line.x1 == 40 and line.bottom == 14.0
    assert group_lines([]) == []


def test_negative_tolerance_rejected() -> None:
    with pytest.raises(ValueError):
        group_lines([], y_tolerance=-1)


def test_extract_from_pdf(text_pdf: object) -> None:
    words = extract_words(str(text_pdf))
    assert words and all(x.page == 0 for x in words)
    assert [ln.text for ln in extract_lines(str(text_pdf))] == ["Synthetic statement"]
