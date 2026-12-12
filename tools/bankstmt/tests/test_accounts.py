"""local/accounts.toml: afcu:<heading> entries, chase:<last4>, bank_id resolution (synthetic)."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from bankstmt.accounts import (
    AccountSettings,
    AccountsFileError,
    UnmappedHeadingError,
    bank_ids,
    load_accounts,
    lookup_heading,
    normalize_heading,
)
from bankstmt.cli import main
from bankstmt.output import build_document, dumps, load_statement
from bankstmt.parsers import afcu
from tests.contract_synth import FAKE_BANK_ID, doc_of, multi_statement

AFCU_TOML = """
[accounts."afcu:Share   SAVINGS"]
key = "savings"
last4 = "0001"
bank_id = "999999999"

[accounts."afcu:fake visa"]
key = "visa"

[accounts."chase:1234"]
bank_id = "888888888"
"""


def _write(tmp_path: Path, body: str) -> Path:
    f = tmp_path / "accounts.toml"
    f.write_text(body, "utf-8")
    return f


def test_normalize_heading() -> None:
    assert normalize_heading("  Share\tSAVINGS \n") == "share savings"


def test_heading_lookup_and_bank_ids(tmp_path: Path) -> None:
    s = load_accounts(_write(tmp_path, AFCU_TOML))
    hit = lookup_heading(s, "afcu", "SHARE savings")
    assert (hit.key, hit.last4, hit.bank_id) == ("savings", "0001", FAKE_BANK_ID)
    assert lookup_heading(s, "afcu", "Fake  Visa").last4 is None
    assert bank_ids(s) == {"afcu:savings": FAKE_BANK_ID, "chase:1234": "888888888"}


def test_unmapped_heading_names_heading_only(tmp_path: Path) -> None:
    s = load_accounts(_write(tmp_path, AFCU_TOML))
    with pytest.raises(UnmappedHeadingError) as exc:
        lookup_heading(s, "afcu", "Money  Market")
    msg = str(exc.value)
    assert '"afcu:money market"' in msg and "key" in msg
    assert not any(ch.isdigit() for ch in msg)


@pytest.mark.parametrize(
    "body",
    [
        '[accounts."afcu:x"]\nlast4 = "0001"\n',  # heading entry without key
        '[accounts."afcu:x"]\nkey = "a"\nlast4 = "001"\n',
        '[accounts."afcu:x"]\nkey = "a"\nlast4 = "12ab"\n',
        '[accounts."afcu:x"]\nkey = ""\n',
        '[accounts."afcu:x"]\nkey = "a"\n[accounts."afcu:X "]\nkey = "b"\n',  # dup heading
        '[accounts."afcu:x"]\nkey = "a"\nbank_id = "1"\n'
        '[accounts."afcu:y"]\nkey = "a"\nbank_id = "2"\n',  # two headings, one key
        '[accounts."chase:1234"]\nbank_id = "12x"\n',
    ],
)
def test_malformed_entries_rejected_without_values(tmp_path: Path, body: str) -> None:
    with pytest.raises(AccountsFileError) as exc:
        bank_ids(load_accounts(_write(tmp_path, body)))
    assert "0001" not in str(exc.value) and "12x" not in str(exc.value)


def _afcu_doc(tmp_path: Path) -> Path:
    doc: dict[str, Any] = json.loads(dumps(doc_of(multi_statement())))
    doc["bank"] = "afcu"
    doc["accounts"][0]["account"]["account_key"] = "savings"
    doc = json.loads(dumps(build_document(load_statement(doc), source_sha256="0" * 64, pages=2)))
    src = tmp_path / "a.json"
    src.write_text(json.dumps(doc), "utf-8")
    return src


@pytest.mark.usefixtures("fixture_layouts")
def test_export_afcu_bank_id_from_heading_entry(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(
        "bankstmt.cli.reconcile_exit_code", lambda _s: 0
    )  # OFX-shape fixture; not balanced
    src, ofx = _afcu_doc(tmp_path), tmp_path / "a.ofx"
    (tmp_path / "local").mkdir()
    toml = tmp_path / "local/accounts.toml"
    toml.write_text('[accounts."afcu:share savings"]\nkey = "savings"\n', "utf-8")
    assert main(["export", "--ofx", str(src), "-o", str(ofx)]) == 3
    assert "add bank_id for this account" in capsys.readouterr().err
    assert not ofx.exists()
    toml.write_text(AFCU_TOML, "utf-8")
    assert main(["export", "--ofx", str(src), "-o", str(ofx)]) == 0
    text = ofx.read_text("utf-8")
    assert f"<BANKID>{FAKE_BANK_ID}</BANKID>" in text and "<CCSTMTTRNRS>" in text
    err = capsys.readouterr().err
    assert "skipped card" not in err
    assert "skipped loan Fake HELOC ...fakecu-heloc" in err
    assert "1234567" not in err and "Secret" not in err


MEMBER_TOML = """
[accounts."afcu:share savings"]
key = "share-savings"

[accounts."afcu:1111:share savings"]
key = "share-savings-1111"
last4 = "1111"

[accounts."afcu:2222:share savings"]
key = "share-savings-2222"
last4 = "2222"
"""


def test_membership_entry_wins_over_plain_heading(tmp_path: Path) -> None:
    s = load_accounts(_write(tmp_path, MEMBER_TOML))
    assert lookup_heading(s, "afcu", "Share Savings", "1111").key == "share-savings-1111"
    assert lookup_heading(s, "afcu", "Share Savings", "2222").key == "share-savings-2222"
    # fallback: a membership without its own entry, or no membership read
    assert lookup_heading(s, "afcu", "Share Savings", "3333").key == "share-savings"
    assert lookup_heading(s, "afcu", "Share Savings").key == "share-savings"


def test_membership_unmapped_names_plain_ref(tmp_path: Path) -> None:
    s = load_accounts(_write(tmp_path, MEMBER_TOML))
    with pytest.raises(UnmappedHeadingError) as exc:
        lookup_heading(s, "afcu", "Fake Checking", "1111")
    assert '"afcu:fake checking"' in str(exc.value)


def test_afcu_membership_separates_share_savings() -> None:
    from tests.qa import afcu_synth

    accounts = afcu_synth.settings(*afcu_synth.DEFAULT_KEYS)
    accounts = {
        **accounts,
        "afcu:share savings": AccountSettings(key="share-savings"),
        "afcu:1111:share savings": AccountSettings(key="share-savings-1111", last4="1111"),
    }
    got = {}
    for member in ("1111", "2222"):
        stmt = afcu.parse_lines(
            afcu_synth.build(afcu_synth.default_blocks(), member=member), accounts
        )
        savings = next(a for a in stmt.accounts if a.account.product == "Share Savings")
        got[member] = (savings.account.account_key, savings.account.number_last4)
    # The membership entry's last4 is not emitted: ya maps by number_last4
    # first, and the membership's last 4 is shared with its checking.
    assert got == {"1111": ("share-savings-1111", None), "2222": ("share-savings", None)}


def test_afcu_membership_entry_last4_never_becomes_number_last4() -> None:
    """Both memberships' Share Savings keep their own key as the map key even
    when map_heading stored last4, while plain entries still emit last4."""
    from tests.qa import afcu_synth

    accounts = afcu_synth.settings(*afcu_synth.DEFAULT_KEYS)
    accounts = {
        **accounts,
        "afcu:1111:share savings": AccountSettings(key="share-savings-1111", last4="1111"),
        "afcu:2222:share savings": AccountSettings(key="share-savings-2222", last4="2222"),
    }
    for member, key in (("1111", "share-savings-1111"), ("2222", "share-savings-2222")):
        stmt = afcu.parse_lines(
            afcu_synth.build(afcu_synth.default_blocks(), member=member), accounts
        )
        savings = next(a for a in stmt.accounts if a.account.product == "Share Savings")
        assert savings.account.account_key == key
        assert savings.account.number_last4 is None
        others = [a for a in stmt.accounts if a.account.product != "Share Savings"]
        assert others, "fixture has the membership's other accounts"
        for other in others:
            plain = accounts.get(f"afcu:{other.account.product.lower()}".casefold())
            if plain is not None:
                assert other.account.number_last4 == plain.last4


def test_afcu_membership_read_from_page_one() -> None:
    from tests.qa import afcu_synth

    lines = afcu_synth.build(afcu_synth.default_blocks(), member="1111")
    assert afcu.membership_last4(lines) == "1111"
