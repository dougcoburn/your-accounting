"""Frozen transaction_id (= OFX FITID) rule for ``bank-statement/1.0.0``.

Canonical inputs:

* ``amount``: positive magnitude rendered by :func:`canonical_amount` -- plain
  decimal digits, no sign, no exponent, no thousands separators, exactly two
  fractional digits (e.g. ``"1234.50"``). Values with sub-cent precision are
  rejected, never rounded.
* ``description``: :func:`normalize_description` -- the description lines
  joined with single spaces, then every run of whitespace (``str.split()``
  semantics, i.e. Unicode whitespace) collapsed to one space and the ends
  trimmed. Case and punctuation are preserved. When the parser moved a
  leading ``MM/DD`` into ``description_date``, :func:`id_description` drops
  that token (spec section 4).
* ``date``: ISO ``YYYY-MM-DD`` posted date.
* ``dup_seq``: 0-based ordinal among earlier transactions *of the same account*
  with an identical ``(date, direction, amount, description)`` tuple, in
  statement order.

``transaction_id = sha256("bank|layout|account_key|date|direction|amount|description|dup_seq")
[:32]`` over the UTF-8 bytes. Changing any of this is a major schema bump.
"""

from __future__ import annotations

import hashlib
import re
from collections.abc import Iterable
from decimal import Decimal

CENT = Decimal("0.01")


def canonical_amount(value: Decimal) -> str:
    """Positive magnitude as a 2-decimal string (``^\\d+\\.\\d{2}$``)."""
    if value < 0:
        raise ValueError("amount must be a non-negative magnitude")
    if value != value.quantize(CENT):
        raise ValueError("amount has sub-cent precision")
    return f"{value.quantize(CENT):f}"


def canonical_balance(value: Decimal) -> str:
    """Signed balance as a 2-decimal string (``^-?\\d+\\.\\d{2}$``); never ``-0.00``."""
    sign = "-" if value < 0 else ""
    return sign + canonical_amount(abs(value))


def normalize_description(lines: Iterable[str]) -> str:
    return " ".join(" ".join(lines).split())


def id_description(lines: Iterable[str], has_description_date: bool) -> str:
    """`description` for JSON and transaction_id: normalized text, minus the
    leading MM/DD token when it was moved to description_date."""
    text = normalize_description(lines)
    if not has_description_date:
        return text
    first, _, rest = text.partition(" ")
    if not re.fullmatch(r"\d{2}/\d{2}", first) or not rest:
        raise ValueError("description_date without a leading MM/DD token")
    return rest


def transaction_id(
    bank: str,
    layout: str,
    account_key: str,
    date: str,
    direction: str,
    amount: str,
    description: str,
    dup_seq: int,
) -> str:
    parts = (bank, layout, account_key, date, direction, amount, description, str(dup_seq))
    return hashlib.sha256("|".join(parts).encode("utf-8")).hexdigest()[:32]


class DupCounter:
    """Assigns ``dup_seq`` within one account."""

    def __init__(self) -> None:
        self._seen: dict[tuple[str, str, str, str], int] = {}

    def next(self, date: str, direction: str, amount: str, description: str) -> int:
        key = (date, direction, amount, description)
        seq = self._seen.get(key, 0)
        self._seen[key] = seq + 1
        return seq
