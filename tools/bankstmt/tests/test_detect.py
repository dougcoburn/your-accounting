from __future__ import annotations

from pathlib import Path

import pytest
from reportlab.pdfgen import canvas

from bankstmt.cli import main
from bankstmt.detect import (
    AFCU_COMBINED,
    CHASE_BUSINESS_CHECKING,
    CHASE_CONSUMER_CHECKING,
    CHASE_CREDIT_CARD,
    UnsupportedLayoutError,
    detect_layout,
    matching_layouts,
)
from tests.synth import lines_of

BUSINESS = (
    "JPMorgan Chase Bank, N.A.",
    "CHECKING SUMMARY Chase Business Complete Checking",
    "*start*deposits and additions",
    "*end*deposits and additions",
)
CONSUMER = (
    "JPMorgan Chase Bank, N.A.",
    "CHECKING SUMMARY Chase Total Checking",
    "*start*transaction detail",
)
CREDIT = (
    "Opening/Closing Date 01/01/30 - 01/31/30",
    "Previous Balance $1.00",
    "New Balance $1.00",
    "ACCOUNT ACTIVITY",
    "Date of Transaction Merchant Name or Transaction Description $ Amount",
)
AFCU = ("America First Federal Credit Union", "Share Savings", "Classic Checking")


@pytest.mark.parametrize(
    ("texts", "layout"),
    [
        (BUSINESS, CHASE_BUSINESS_CHECKING),
        (CONSUMER, CHASE_CONSUMER_CHECKING),
        (CREDIT, CHASE_CREDIT_CARD),
        (AFCU, AFCU_COMBINED),
    ],
)
def test_each_layout(texts: tuple[str, ...], layout: str) -> None:
    assert detect_layout(lines_of(*texts)) == layout


def test_glued_words_still_match() -> None:
    lines = lines_of("JPMorganChaseBank", "CHECKINGSUMMARY", "*start*electronic withdrawal")
    assert detect_layout(lines) == CHASE_BUSINESS_CHECKING


def test_none_raises() -> None:
    with pytest.raises(UnsupportedLayoutError) as exc:
        detect_layout(lines_of("Some other bank", "Statement"))
    assert exc.value.matches == ()
    assert "no known layout" in str(exc.value)


def test_ambiguous_raises() -> None:
    lines = lines_of(*CREDIT, *AFCU)
    assert matching_layouts(lines) == (CHASE_CREDIT_CARD, AFCU_COMBINED)
    with pytest.raises(UnsupportedLayoutError) as exc:
        detect_layout(lines)
    assert "ambiguous" in str(exc.value)
    assert "Share" not in str(exc.value)


def test_business_and_consumer_are_exclusive() -> None:
    assert matching_layouts(lines_of(*BUSINESS, "*start*transaction detail")) == ()


def _pdf(path: Path, texts: tuple[str, ...]) -> Path:
    c = canvas.Canvas(str(path), invariant=1)
    for i, t in enumerate(texts):
        c.drawString(72, 720 - 14 * i, t)
    c.showPage()
    c.save()
    return path


@pytest.mark.parametrize("cmd", ["extract", "validate"])
def test_cli_unknown_layout_exits_3(
    cmd: str, text_pdf: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    assert main([cmd, str(text_pdf)]) == 3
    err = capsys.readouterr().err
    assert "unsupported layout" in err
    assert "Synthetic" not in err


def test_cli_ambiguous_exits_3(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    pdf = _pdf(tmp_path / "amb.pdf", CREDIT + AFCU)
    assert main(["extract", str(pdf)]) == 3
    assert "ambiguous layout" in capsys.readouterr().err


def test_cli_detected_layout_then_parse(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    pdf = _pdf(tmp_path / "biz.pdf", BUSINESS)
    out = tmp_path / "biz.json"
    assert main(["--debug", "extract", str(pdf), "-o", str(out)]) == 3  # header only: parse error
    assert f"layout: {CHASE_BUSINESS_CHECKING}" in capsys.readouterr().err
    assert not out.exists()


def test_cli_consumer_layout_is_parsed(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    pdf = _pdf(tmp_path / "consumer.pdf", CONSUMER)
    assert (
        main(["validate", str(pdf)]) == 3
    )  # detector text only: parse error, not "not implemented"
    err = capsys.readouterr().err
    assert "not implemented" not in err and "warning: layout" in err


def test_cli_afcu_layout_is_parsed(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    pdf = _pdf(tmp_path / "afcu.pdf", AFCU)
    assert main(["validate", str(pdf)]) == 3  # detector text only: unmatched line
    assert "not implemented" not in capsys.readouterr().err


def test_cli_card_layout_is_parsed(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    pdf = _pdf(tmp_path / "card.pdf", CREDIT)
    assert main(["validate", str(pdf)]) == 3  # detector text only: parse error
    assert "not implemented" not in capsys.readouterr().err


def test_card_layout_excludes_checking_markers() -> None:
    assert CHASE_CREDIT_CARD not in matching_layouts(lines_of(*CREDIT, "*start*transaction detail"))
