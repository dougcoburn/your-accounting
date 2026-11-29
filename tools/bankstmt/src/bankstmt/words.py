"""Word and line layer.

Words come from pdfplumber; grouping is pure so it can be tested with synthetic
coordinate lists. Nothing here prints PDF text.
"""

from __future__ import annotations

import os
from collections.abc import Iterable, Sequence
from dataclasses import dataclass
from pathlib import Path

import pdfplumber

DEFAULT_Y_TOLERANCE = 3.0
# pdfplumber's own char->word y tolerance. Kept tight so tiny hidden marker text
# (e.g. Chase ``*end*`` markers) is not interleaved char-by-char with a visible
# row printed at nearly the same baseline.
PDF_WORD_Y_TOLERANCE = 0.5


@dataclass(frozen=True, slots=True)
class Word:
    text: str
    x0: float
    x1: float
    top: float
    bottom: float
    page: int  # 0-based


@dataclass(frozen=True, slots=True)
class Line:
    page: int
    top: float
    words: tuple[Word, ...]  # sorted by x0

    @property
    def text(self) -> str:
        return " ".join(w.text for w in self.words)

    @property
    def bottom(self) -> float:
        return max(w.bottom for w in self.words)

    @property
    def x0(self) -> float:
        return self.words[0].x0

    @property
    def x1(self) -> float:
        return max(w.x1 for w in self.words)


def extract_words(
    pdf_path: str | os.PathLike[str],
    word_y_tolerance: float = PDF_WORD_Y_TOLERANCE,
    *,
    dedupe: bool = False,
) -> list[Word]:
    """Extract every word of every page with its coordinates.

    ``dedupe`` drops overlapping duplicate glyphs (bold overprint) first; only the
    card layout uses it, so checking layouts read exactly the same words as before.
    """
    out: list[Word] = []
    with pdfplumber.open(Path(pdf_path)) as pdf:
        for page_no, raw_page in enumerate(pdf.pages):
            page = raw_page.dedupe_chars() if dedupe else raw_page
            for w in page.extract_words(y_tolerance=word_y_tolerance):
                out.append(
                    Word(
                        text=str(w["text"]),
                        x0=float(w["x0"]),
                        x1=float(w["x1"]),
                        top=float(w["top"]),
                        bottom=float(w["bottom"]),
                        page=page_no,
                    )
                )
    return out


def group_lines(words: Iterable[Word], y_tolerance: float = DEFAULT_Y_TOLERANCE) -> list[Line]:
    """Group words into lines by page and ``top``.

    A word joins the current line when its ``top`` is within ``y_tolerance`` of
    the line's first (topmost) word. Lines are ordered by (page, top); words
    within a line by ``x0``.
    """
    if y_tolerance < 0:
        raise ValueError("y_tolerance must be >= 0")
    ordered = sorted(words, key=lambda w: (w.page, w.top, w.x0))
    lines: list[Line] = []
    current: list[Word] = []
    for w in ordered:
        if current and w.page == current[0].page and w.top - current[0].top <= y_tolerance:
            current.append(w)
            continue
        if current:
            lines.append(_make_line(current))
        current = [w]
    if current:
        lines.append(_make_line(current))
    return lines


def _make_line(words: Sequence[Word]) -> Line:
    return Line(
        page=words[0].page,
        top=words[0].top,
        words=tuple(sorted(words, key=lambda w: (w.x0, w.top))),
    )


def extract_lines(
    pdf_path: str | os.PathLike[str],
    y_tolerance: float = DEFAULT_Y_TOLERANCE,
    *,
    dedupe: bool = False,
) -> list[Line]:
    return group_lines(extract_words(pdf_path, dedupe=dedupe), y_tolerance)
