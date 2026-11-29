from __future__ import annotations

from pathlib import Path

import pytest

from bankstmt.cli import EXIT_UNSUPPORTED, main
from bankstmt.pdf import has_text_layer, require_text_layer


def test_text_pdf_passes(text_pdf: Path) -> None:
    assert has_text_layer(text_pdf)
    require_text_layer(text_pdf)


def test_blank_pdf_exits_3(blank_pdf: Path, capsys: pytest.CaptureFixture[str]) -> None:
    with pytest.raises(SystemExit) as exc:
        require_text_layer(blank_pdf)
    assert exc.value.code == 3
    assert "no text layer (scanned PDF not supported)" in capsys.readouterr().err


@pytest.mark.parametrize("cmd", ["extract", "validate"])
def test_pdf_stubs(cmd: str, text_pdf: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert main([cmd, str(text_pdf)]) == EXIT_UNSUPPORTED
    err = capsys.readouterr().err
    assert "unsupported layout" in err
    assert "Synthetic" not in err


@pytest.mark.parametrize("cmd", ["extract", "validate"])
def test_pdf_stubs_blank_exit_3(cmd: str, blank_pdf: Path) -> None:
    with pytest.raises(SystemExit) as exc:
        main(["--debug", cmd, str(blank_pdf)])
    assert exc.value.code == 3


def test_export_missing_input_exit_1(tmp_path: Path) -> None:
    assert main(["export", str(tmp_path / "x.json"), "--ofx"]) == 1


def test_verify_requires_oracle(tmp_path: Path) -> None:
    with pytest.raises(SystemExit):
        main(["verify", str(tmp_path / "x.json"), "--account", "Checking"])
