"""Unverified-layout warning registry (spec section 8), synthetic data only."""

from __future__ import annotations

from pathlib import Path

import pytest

import bankstmt.cli as cli
from bankstmt.detect import CHASE_BUSINESS_CHECKING, CHASE_CONSUMER_CHECKING
from bankstmt.output import build_document, dumps
from bankstmt.verified import REQUIRED_MONTHS, VERIFIED_MONTHS, is_verified
from bankstmt.words import group_lines
from tests.test_chase_consumer import doc

ROOT = Path(__file__).resolve().parents[1]


def test_both_checking_layouts_are_unverified_for_now() -> None:
    assert not is_verified(CHASE_BUSINESS_CHECKING)
    assert not is_verified(CHASE_CONSUMER_CHECKING)


def test_three_distinct_months_clear_the_warning() -> None:
    assert REQUIRED_MONTHS == 3
    assert not is_verified("x", {"x": ("2026-01", "2026-02")})
    assert not is_verified("x", {"x": ("2026-01", "2026-01", "2026-02")})
    assert is_verified("x", {"x": ("2026-01", "2026-02", "2026-03")})


def test_registry_entries_are_months_only() -> None:
    for months in VERIFIED_MONTHS.values():
        assert all(len(m) == 7 and m[4] == "-" and m.replace("-", "").isdigit() for m in months)


@pytest.mark.parametrize("layout", [CHASE_BUSINESS_CHECKING, CHASE_CONSUMER_CHECKING])
def test_cli_warns_for_unverified_layout(
    layout: str, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    lines = group_lines(doc())
    monkeypatch.setattr(cli, "require_text_layer", lambda _p: None)
    monkeypatch.setattr(cli, "extract_lines", lambda _p: lines)
    monkeypatch.setattr(cli, "detect_layout", lambda _l: layout)
    cli._parse_pdf("x.pdf", debug=False)
    assert f"warning: layout {layout} is verified on fewer than" in capsys.readouterr().err


def test_cli_no_warning_once_verified(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    lines = group_lines(doc())
    monkeypatch.setattr(cli, "require_text_layer", lambda _p: None)
    monkeypatch.setattr(cli, "extract_lines", lambda _p: lines)
    monkeypatch.setattr(cli, "detect_layout", lambda _l: CHASE_CONSUMER_CHECKING)
    monkeypatch.setattr(cli, "is_verified", lambda _l: True)
    assert not isinstance(cli._parse_pdf("x.pdf", debug=False), int)
    assert "warning" not in capsys.readouterr().err


_LOCAL = [(lay, m) for lay, months in sorted(VERIFIED_MONTHS.items()) for m in months]


def check_verified_month(layout: str, month: str, root: Path = ROOT) -> None:
    """A registered month must have its local golden and sample, and re-extract byte-identical.

    Missing files are a failure, never a skip: listing a month in verified.py is a claim.
    """
    import hashlib

    import pdfplumber

    from bankstmt.detect import detect_layout
    from bankstmt.words import extract_lines

    golden = root / "local" / "goldens" / layout / f"{month}.json"
    assert golden.exists(), f"verified.py lists {layout} {month} but its local golden is missing"
    pdfs = sorted((root / "samples").glob(f"*{month}*.pdf"))
    assert pdfs, f"verified.py lists {layout} {month} but no sample for that month exists"
    for pdf in pdfs:
        if detect_layout(extract_lines(str(pdf))) != layout:
            continue
        stmt = cli._parse_pdf(str(pdf), debug=False)
        assert not isinstance(stmt, int)
        with pdfplumber.open(str(pdf)) as d:
            pages = len(d.pages)
        sha = hashlib.sha256(pdf.read_bytes()).hexdigest()
        assert dumps(build_document(stmt, source_sha256=sha, pages=pages)) == golden.read_text()
        return
    pytest.fail(f"verified.py lists {layout} {month} but no sample of that layout exists")


@pytest.mark.local
@pytest.mark.parametrize(("layout", "month"), _LOCAL)
def test_verified_month_matches_local_golden(layout: str, month: str) -> None:
    """Empty registry: no cases (pytest skips the empty set); otherwise every month must hold."""
    check_verified_month(layout, month)


def test_listed_month_without_golden_fails(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    import bankstmt.verified as verified

    monkeypatch.setattr(verified, "VERIFIED_MONTHS", {"chase.x": ("2026-01", "2026-02", "2026-03")})
    for month in verified.VERIFIED_MONTHS["chase.x"]:
        with pytest.raises(AssertionError, match="local golden is missing"):
            check_verified_month("chase.x", month, root=tmp_path)


def test_listed_month_without_sample_fails(tmp_path: Path) -> None:
    g = tmp_path / "local" / "goldens" / "chase.x"
    g.mkdir(parents=True)
    (g / "2026-01.json").write_text("{}")
    with pytest.raises(AssertionError, match="no sample"):
        check_verified_month("chase.x", "2026-01", root=tmp_path)
