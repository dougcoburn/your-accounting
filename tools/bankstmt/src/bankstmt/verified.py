"""Layouts verified on real statements (spec section 8, "Layouts not yet verified").

A layout stops printing the unverified-layout warning only when a commit lists
here the 3 real statement months it reconciled on (``"YYYY-MM"`` only, never
values) and adds their goldens to the local tests (``local/goldens/<layout>/
<YYYY-MM>.json``, checked by ``tests/test_verified_layouts.py`` marked ``local``).
"""

from __future__ import annotations

REQUIRED_MONTHS = 3

# layout id -> reconciled real statement months. Empty: no layout is verified yet.
VERIFIED_MONTHS: dict[str, tuple[str, ...]] = {}


def is_verified(layout: str, registry: dict[str, tuple[str, ...]] | None = None) -> bool:
    months = (VERIFIED_MONTHS if registry is None else registry).get(layout, ())
    return len(set(months)) >= REQUIRED_MONTHS


__all__ = ("REQUIRED_MONTHS", "VERIFIED_MONTHS", "is_verified")
