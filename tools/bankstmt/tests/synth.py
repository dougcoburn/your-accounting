"""Synthetic coordinate word builders for tests (no real data)."""

from __future__ import annotations

from bankstmt.words import Line, Word, group_lines

CHAR_W = 5.0


def w(text: str, x0: float, top: float, page: int = 0, width: float | None = None) -> Word:
    wd = width if width is not None else CHAR_W * len(text)
    return Word(text=text, x0=x0, x1=x0 + wd, top=top, bottom=top + 8.0, page=page)


def row(texts: list[tuple[str, float]], top: float, page: int = 0) -> list[Word]:
    return [w(t, x, top, page) for t, x in texts]


def phrase(text: str, x0: float, top: float, page: int = 0) -> list[Word]:
    out: list[Word] = []
    x = x0
    for tok in text.split():
        out.append(w(tok, x, top, page))
        x += CHAR_W * len(tok) + 3.0
    return out


def lines_of(*texts: str) -> list[Line]:
    words: list[Word] = []
    for i, t in enumerate(texts):
        words += phrase(t, 40.0, 50.0 + 12.0 * i)
    return group_lines(words)
