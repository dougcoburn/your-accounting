from __future__ import annotations

from pathlib import Path

import pytest
from reportlab.pdfgen import canvas


@pytest.fixture
def text_pdf(tmp_path: Path) -> Path:
    path = tmp_path / "text.pdf"
    c = canvas.Canvas(str(path), invariant=1)
    c.drawString(72, 720, "Synthetic statement")
    c.showPage()
    c.save()
    return path


@pytest.fixture
def blank_pdf(tmp_path: Path) -> Path:
    path = tmp_path / "blank.pdf"
    c = canvas.Canvas(str(path), invariant=1)
    c.rect(72, 72, 200, 200)
    c.showPage()
    c.save()
    return path


# Synthetic fixture layouts registered through output._TEST_LAYOUTS (the test-only hook;
# the production CLI path never writes it). Vocabulary = every key the synthetic docs use.
FIXTURE_LAYOUTS: dict[str, tuple[str, ...]] = {
    "fakecu.combined": (
        "deposits",
        "withdrawals",
        "checks_paid",
        "purchases",
        "payments",
        "returns",
        "fees",
        "interest_charged",
    ),
}


@pytest.fixture
def fixture_layouts(monkeypatch: pytest.MonkeyPatch) -> dict[str, tuple[str, ...]]:
    """Register the synthetic fixture layouts for one test (restored afterwards)."""
    from bankstmt import output

    monkeypatch.setattr(output, "_TEST_LAYOUTS", dict(FIXTURE_LAYOUTS))
    return output._TEST_LAYOUTS
