"""Per-account local settings from gitignored ``local/accounts.toml``.

Two entry kinds (docs/spec.md section 4, docs/schema.md ``account_key``)::

    [accounts."chase:1234"]          # bank + printed account_key (Chase: last 4)
    bank_id = "999999999"            # OFX BANKID, export-only

    [accounts."afcu:share savings"]  # AFCU: heading, case-folded, whitespace collapsed
    key = "savings"                  # the emitted account_key
    # [accounts."afcu:0001:share savings"] (membership last 4 first) wins over the
    # plain heading for that membership's statements
    last4 = "0001"                   # optional -> account.number_last4
    bank_id = "999999999"            # optional, export-only

Values never come from code or committed files, and errors never echo them.
"""

from __future__ import annotations

import tomllib
from dataclasses import dataclass
from pathlib import Path

DEFAULT_ACCOUNTS_FILE = Path("local/accounts.toml")
HEADING_BANKS = frozenset({"afcu"})  # banks whose entries are keyed by heading


class AccountsFileError(Exception):
    """local/accounts.toml is unreadable or malformed (message carries no values)."""


class UnmappedHeadingError(Exception):
    """An account heading has no ``<bank>:<heading>`` entry (names the heading only)."""

    def __init__(self, bank: str, heading: str) -> None:
        self.heading = heading
        super().__init__(
            f'add this account to local/accounts.toml: [accounts."{bank}:{heading}"] with key'
        )


@dataclass(frozen=True)
class AccountSettings:
    bank_id: str | None = None
    key: str | None = None  # heading entries only
    last4: str | None = None  # heading entries only


def account_ref(bank: str, account_key: str) -> str:
    return f"{bank}:{account_key}"


def normalize_heading(heading: str) -> str:
    """Case-fold and collapse whitespace (lookup form of an AFCU heading)."""
    return " ".join(heading.split()).casefold()


def heading_ref(bank: str, heading: str) -> str:
    return f"{bank}:{normalize_heading(heading)}"


def _str_field(
    entry: dict[str, object], name: str, fname: str, *, digits: bool, length: int | None = None
) -> str | None:
    """Optional non-empty string field; ``digits`` requires 0-9 only, ``length`` an exact size."""
    v = entry.get(name)
    if v is None:
        return None
    ok = isinstance(v, str) and v != ""
    if ok and digits:
        ok = str(v).isdigit()
    if ok and length is not None:
        ok = len(str(v)) == length
    if not ok:
        rule = "a non-empty string"
        if digits:
            rule = f"a {length}-digit string" if length is not None else "a digit string"
        raise AccountsFileError(f"{fname}: {name} must be {rule}")
    return str(v)


def load_accounts(path: Path = DEFAULT_ACCOUNTS_FILE) -> dict[str, AccountSettings]:
    """Return settings by ref; heading refs are normalized. A missing file is empty."""
    if not path.exists():
        return {}
    try:
        data = tomllib.loads(path.read_text("utf-8"))
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError) as exc:
        raise AccountsFileError(f"cannot read {path.name}: {type(exc).__name__}") from None
    table = data.get("accounts", {})
    if not isinstance(table, dict):
        raise AccountsFileError(f"{path.name}: [accounts] must be a table")
    out: dict[str, AccountSettings] = {}
    for ref, entry in table.items():
        if not isinstance(entry, dict):
            raise AccountsFileError(f"{path.name}: accounts entry must be a table")
        bank, _, rest = ref.partition(":")
        bank_id = _str_field(entry, "bank_id", path.name, digits=True)
        if bank in HEADING_BANKS:
            key = _str_field(entry, "key", path.name, digits=False)
            if key is None:
                raise AccountsFileError(f"{path.name}: {bank} heading entry needs key")
            last4 = _str_field(entry, "last4", path.name, digits=True, length=4)
            norm = heading_ref(bank, rest)
            if norm in out:
                raise AccountsFileError(f"{path.name}: duplicate {bank} heading entry")
            out[norm] = AccountSettings(bank_id=bank_id, key=key, last4=last4)
        else:
            out[ref] = AccountSettings(bank_id=bank_id)
    return out


def lookup_heading(
    settings: dict[str, AccountSettings], bank: str, heading: str, member: str | None = None
) -> AccountSettings:
    """Entry for a printed heading (AFCU parser); unmapped raises (CLI exit 3).

    ``member`` is the membership's printed last 4: ``<bank>:<member>:<heading>``
    is tried first, so two memberships that print the same heading (both have
    "Share Savings") can map to separate accounts; ``<bank>:<heading>`` is the
    fallback. The unmapped message names the plain ref."""
    return lookup_heading_entry(settings, bank, heading, member)[0]


def lookup_heading_entry(
    settings: dict[str, AccountSettings], bank: str, heading: str, member: str | None = None
) -> tuple[AccountSettings, bool]:
    """``lookup_heading`` plus whether the membership-specific entry was used.

    A membership entry's ``last4`` is the membership's, shared by every account
    in it (its checking too), so the parser does not emit it as the section's
    ``number_last4``: ya maps a section by ``number_last4`` when present, else
    by ``account_key``, and emitting it would route the section to whichever
    account is mapped under that last 4."""
    if member is not None:
        found = settings.get(heading_ref(bank, f"{member}:{heading}"))
        if found is not None and found.key is not None:
            return found, True
    found = settings.get(heading_ref(bank, heading))
    if found is None or found.key is None:
        raise UnmappedHeadingError(bank, normalize_heading(heading))
    return found, False


def bank_ids(settings: dict[str, AccountSettings]) -> dict[str, str]:
    """BANKID by ``account_ref(bank, account_key)``.

    Chase-style entries are already keyed that way; heading entries resolve through
    the ``key`` their heading maps to.
    """
    out: dict[str, str] = {}
    for ref, s in settings.items():
        bank = ref.partition(":")[0]
        target = account_ref(bank, s.key) if bank in HEADING_BANKS and s.key else ref
        if s.bank_id is not None:
            if target in out:
                raise AccountsFileError("accounts.toml: two entries map to one account key")
            out[target] = s.bank_id
    return out
