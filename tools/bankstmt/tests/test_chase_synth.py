from __future__ import annotations

from pathlib import Path

import pdfplumber
import pytest

from bankstmt.parsers.chase_business import parse_words
from bankstmt.words import Word
from tests.chase_synth import FIXTURES, acct_of, layout, money, to_pdf, to_words


def extract_words(path: Path) -> list[Word]:
    out: list[Word] = []
    with pdfplumber.open(path) as pdf:
        for n, page in enumerate(pdf.pages):
            for w in page.extract_words():
                out.append(Word(w["text"], w["x0"], w["x1"], w["top"], w["bottom"], n))
    return out


@pytest.mark.parametrize("name", sorted(FIXTURES))
def test_pdf_matches_word_list(name: str, tmp_path: Path) -> None:
    stmt = FIXTURES[name]()
    pdf = to_pdf(stmt, tmp_path / f"{name}.pdf")
    got = [(w.page, w.text) for w in extract_words(pdf)]
    want = [(w.page, w.text) for w in to_words(stmt)]
    assert got == want
    # coordinates line up with the PDF within a point
    for g, e in zip(extract_words(pdf), to_words(stmt), strict=True):
        assert abs(g.x0 - e.x0) < 1.0 and abs(g.top - e.top) < 2.0


@pytest.mark.parametrize("name", sorted(FIXTURES))
def test_word_list_round_trips_model(name: str) -> None:
    stmt = acct_of(FIXTURES[name]())
    texts = " ".join(w.text for w in to_words(FIXTURES[name]()))
    assert "*start*summary" in texts and "*end*summary" in texts
    assert stmt.summary.beginning_balance is not None and stmt.summary.ending_balance is not None
    assert money(stmt.summary.beginning_balance, True) in texts
    assert money(stmt.summary.ending_balance, True) in texts
    for sec in stmt.sections:
        key = sec.title.lower()
        assert f"*start*{key}" in texts and f"*end*{key}" in texts
        (tot,) = [t for t in stmt.summary.sections if t.name == sec.name]
        assert tot.printed_total is not None and money(tot.printed_total, True) in texts
        assert tot.count == len(stmt.rows(sec))
        for r in stmt.rows(sec):
            assert money(r.amount) in texts
            for d in r.description_lines:
                assert d in texts
    for db in stmt.daily_balances or ():
        assert money(db.balance) in texts


def test_page_break_has_continued_header(tmp_path: Path) -> None:
    stmt = FIXTURES["page_break"]()
    pages = layout(stmt)
    assert len(pages) >= 2
    with pdfplumber.open(to_pdf(stmt, tmp_path / "p.pdf")) as pdf:
        assert len(pdf.pages) == len(pages)
        assert "DEPOSITS AND ADDITIONS (continued)" in (pdf.pages[1].extract_text() or "")


def test_edge_case_properties() -> None:
    f = {k: acct_of(v()) for k, v in FIXTURES.items()}
    wrapped = f["wrapped_descriptions"].transactions
    assert any(len(r.description_lines) >= 3 for r in wrapped)
    assert f["no_transactions"].sections == () and f["no_transactions"].daily_balances is None
    dj = f["dec_jan"]
    assert dj.period.start.year + 1 == dj.period.end.year
    assert {r.date.year for r in dj.transactions} == {2025, 2026}
    assert any(r.amount >= 1_000_000 for r in f["million"].transactions)
    assert "1,250,000.00" in " ".join(w.text for w in to_words(FIXTURES["million"]()))
    assert any(d.balance < 0 for d in f["negative_daily"].daily_balances or ())
    two = f["two_dates"]
    assert "/" in two.rows(two.sections[1])[0].description_lines[0]


@pytest.mark.parametrize("name", sorted(FIXTURES))
def test_parser_round_trips_fixture(name: str) -> None:
    """Backend parser on DS's synthetic word list reproduces the model exactly."""
    stmt = FIXTURES[name]()
    assert parse_words(to_words(stmt)) == stmt


@pytest.mark.parametrize("name", ["basic", "page_break", "dec_jan"])
def test_parser_round_trips_fixture_pdf(name: str, tmp_path: Path) -> None:
    stmt = FIXTURES[name]()
    words = extract_words(to_pdf(stmt, tmp_path / f"{name}.pdf"))
    assert parse_words(words) == stmt
