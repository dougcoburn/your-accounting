from __future__ import annotations

import os
import stat
from pathlib import Path

import pytest

from bankstmt import io as bio


def test_atomic_write_success(tmp_path: Path) -> None:
    target = tmp_path / "out.json"
    bio.atomic_write(target, "hello")
    assert target.read_text() == "hello"
    assert stat.S_IMODE(target.stat().st_mode) == 0o600
    bio.atomic_write(target, b"bytes")
    assert target.read_bytes() == b"bytes"
    assert stat.S_IMODE(target.stat().st_mode) == 0o600
    assert sorted(os.listdir(tmp_path)) == ["out.json"]


def test_atomic_write_failure_leaves_target(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    target = tmp_path / "out.json"
    target.write_text("original")

    def boom(*_a: object, **_k: object) -> None:
        raise OSError("simulated")

    monkeypatch.setattr(bio.os, "replace", boom)
    with pytest.raises(OSError):
        bio.atomic_write(target, "new")
    assert target.read_text() == "original"
    assert os.listdir(tmp_path) == ["out.json"]


def test_ensure_output_dir_mode(tmp_path: Path) -> None:
    d = bio.ensure_output_dir(tmp_path / "local" / "out")
    assert stat.S_IMODE(d.stat().st_mode) == 0o700


def test_default_output_dir() -> None:
    assert bio.DEFAULT_OUTPUT_DIR == Path("local/out")
