"""PDF helpers. Never prints PDF text."""

from __future__ import annotations

import os
import sys
from pathlib import Path

import pdfplumber

from bankstmt.exitcodes import EXIT_UNSUPPORTED


class NoTextLayerError(Exception):
    """The PDF has no extractable text (e.g. a scanned image)."""


def has_text_layer(pdf_path: str | os.PathLike[str]) -> bool:
    with pdfplumber.open(Path(pdf_path)) as pdf:
        for page in pdf.pages:
            if page.extract_words():
                return True
    return False


def require_text_layer(pdf_path: str | os.PathLike[str]) -> None:
    """Exit with code 3 if no page has extractable words."""
    if not has_text_layer(pdf_path):
        print("error: no text layer (scanned PDF not supported)", file=sys.stderr)
        raise SystemExit(EXIT_UNSUPPORTED)
