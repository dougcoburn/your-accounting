"""M5 layout registry: one module per institution statement format.

Each module exports ``LAYOUT_ID``, ``SUMMARY_KEYS`` (closed summary vocabulary),
``CREDIT_KEYS`` (summary keys that lower a card/loan balance or raise a deposit
balance), ``ANCHORS`` / ``NONE_OF`` (detection, matched against whitespace-free
lowercased document text), ``DEDUPE`` (read de-duplicated glyphs) and
``parse_lines(lines) -> Statement``.
"""

from __future__ import annotations

from types import ModuleType

from bankstmt.parsers import (
    amex_card,
    citi_card,
    elan_card,
    fidelity_report,
    healthequity_hsa,
    kasteel_owner,
    morgan_stanley_client,
    mrcooper_mortgage,
    paypal_account,
    phh_mortgage,
    rocket_mortgage,
)

MODULES: tuple[ModuleType, ...] = (
    elan_card,
    citi_card,
    amex_card,
    morgan_stanley_client,
    fidelity_report,
    healthequity_hsa,
    paypal_account,
    phh_mortgage,
    mrcooper_mortgage,
    rocket_mortgage,
    kasteel_owner,
)
BY_LAYOUT: dict[str, ModuleType] = {m.LAYOUT_ID: m for m in MODULES}


def summary_keys(layout: str) -> tuple[str, ...] | None:
    m = BY_LAYOUT.get(layout)
    return None if m is None else tuple(m.SUMMARY_KEYS)


def credit_keys() -> frozenset[str]:
    return frozenset(k for m in MODULES for k in m.CREDIT_KEYS)


def matching(blob: str) -> tuple[str, ...]:
    """Layouts whose anchors all appear in ``blob`` (normalized document text)."""
    out = []
    for m in MODULES:
        if all(a in blob for a in m.ANCHORS) and not any(a in blob for a in m.NONE_OF):
            out.append(m.LAYOUT_ID)
    return tuple(out)
