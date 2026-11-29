"""QA M1 sign-off gates (synthetic fixtures only; real-sample tests are not vendored)."""

from __future__ import annotations

import io
import json
import os
import re
import subprocess
import sys
from dataclasses import replace
from datetime import date
from decimal import Decimal
from pathlib import Path
from typing import Any

import jsonschema
import pytest
from ofxtools.Parser import OFXTree

from bankstmt.cli import main
from bankstmt.output import EMIT_SCHEMA_VERSION, dumps
from bankstmt.parsers.chase_business import ParseError, parse_amount, parse_words
from bankstmt.reconcile import LOWEST_BALANCE, check_all
from bankstmt.schema import load_schema
from tests.chase_synth import DEP, ELEC, FIXTURES, acct_of, build, mutate, to_pdf, tx
from tests.contract_synth import doc_of, write_accounts_toml
from tests.synth import phrase, w
from tests.test_chase_business import _one_section, _summary_rows, amt, header, marker
from tests.test_output_contract import strict, validate

ROOT = Path(__file__).resolve().parents[2]
D = Decimal
GOLDEN_BASIC_FIRST = "8f5e4ff11cbeb5c47014019bbf8265cb"


def _json(tmp: Path, stmt: Any, name: str = "s") -> Path:
    p = tmp / f"{name}.json"
    p.write_text(dumps(doc_of(stmt)), "utf-8")
    return p


def _validate(p: Path, doc: Any, capsys: pytest.CaptureFixture[str]) -> tuple[int, str]:
    p.write_text(json.dumps(doc), "utf-8")
    capsys.readouterr()
    rc = main(["validate", str(p)])
    return rc, capsys.readouterr().err


# ---------------------------------------------------------------- 2. mutations
_REC = re.compile(r"reconciliation failed: [a-z_]+ at index \d+")


@pytest.mark.parametrize("kind", ["alter_amount", "delete_row", "duplicate_row"])
@pytest.mark.parametrize("name", ["basic", "wrapped_descriptions", "page_break"])
def test_synthetic_mutations_exit_2(
    name: str, kind: Any, tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    pdf = to_pdf(mutate(FIXTURES[name](), kind), tmp_path / "m.pdf")
    capsys.readouterr()
    assert main(["validate", str(pdf)]) == 2
    assert _REC.search(capsys.readouterr().err)


# ----------------------------------------------------------- 3. summary rules
def test_lowest_before_first_posting_passes(tmp_path: Path) -> None:
    rows = {ELEC: [tx(date(2026, 3, 2), "100.00", "x")], DEP: [tx(date(2026, 3, 9), "50.00", "d")]}
    stmt = build(date(2026, 3, 1), date(2026, 3, 31), D("20.00"), rows)
    # low point is the 03/02 balance; also a case where the low is the beginning balance
    up = build(date(2026, 3, 1), date(2026, 3, 31), D("20.00"), {DEP: rows[DEP]})
    for s in (stmt, up):
        pdf = to_pdf(s, tmp_path / "l.pdf")
        assert main(["validate", str(pdf)]) == 0
    assert acct_of(up).summary.lowest_daily_balance == D("20.00")
    bad = acct_of(up)
    bad = replace(bad, summary=replace(bad.summary, lowest_daily_balance=D("70.00")))
    assert [f.check for f in check_all(bad)] == [LOWEST_BALANCE]


def test_section_counts_and_printed_totals(tmp_path: Path) -> None:
    doc = json.loads(_json(tmp_path, FIXTURES["basic"]()).read_text("utf-8"))
    a = doc["accounts"][0]
    for s in a["summary"]["sections"]:
        rows = [t for t in a["transactions"] if t["section"] == s["name"]]
        assert s["count"] == len(rows)
        assert D(s["printed_total"]) == sum((D(t["amount"]) for t in rows), D(0))


def _summary_block(*rows: tuple[str, str, str]) -> list[Any]:
    return _summary_rows(
        ("Beginning Balance", "", "$1.00"), *rows, ("Ending Balance", "0", "$1.00")
    )


@pytest.mark.parametrize(
    "label", ["Interest Paid", "Electronic Withdrawal", "Deposits And Additionss"]
)
def test_summary_label_outside_vocab_exits_3(label: str) -> None:
    with pytest.raises(ParseError) as e:
        parse_words(_summary_block((label, "0", "0.00")))
    assert e.value.reason == "unknown summary row"


# -------------------------------------------------------------- 4. sign rules
def _sign_fixture(beginning: str, rows: dict[str, list[Any]]) -> Any:
    return build(date(2026, 8, 1), date(2026, 8, 31), D(beginning), rows)


NEG = {
    "negative_beginning": ("-50.00", {DEP: [tx(date(2026, 8, 3), "100.00", "d")]}),
    "overdrawn_ending": ("10.00", {ELEC: [tx(date(2026, 8, 3), "60.00", "p")]}),
    "only_lowest_negative": (
        "10.00",
        {
            ELEC: [tx(date(2026, 8, 3), "60.00", "p")],
            DEP: [tx(date(2026, 8, 9), "100.00", "d")],
        },
    ),
}


@pytest.mark.parametrize("name", list(NEG))
def test_negative_balance_fixtures_pass(name: str, tmp_path: Path) -> None:
    stmt = _sign_fixture(*NEG[name])
    pdf = to_pdf(stmt, tmp_path / "n.pdf")  # Chase leading-minus balance rendering
    out = tmp_path / "n.json"
    assert main(["extract", str(pdf), "-o", str(out)]) == 0
    doc = json.loads(out.read_text("utf-8"))
    validate(doc, strict(load_schema(EMIT_SCHEMA_VERSION)))
    s = doc["accounts"][0]["summary"]
    assert any(s[k].startswith("-") for k in s if k.endswith("_balance"))
    for k, v in s.items():
        if k != "sections" and not k.endswith("_balance"):
            assert not v.startswith("-")


def test_minus_zero_stored_as_zero() -> None:
    (acct,) = parse_words(_summary_block(("Fees", "0", "-0.00"))).accounts
    assert acct.summary.lines[0].amount == D("0.00")
    assert str(parse_amount("-0.00")) == "0.00"


@pytest.mark.parametrize(("text", "want"), [("$12.00", "12.00"), ("12.00-", "-12.00")])
def test_defensive_fallback_forms_accepted(text: str, want: str) -> None:
    """Defensive: forms not observed in the sample."""
    assert parse_amount(text) == D(want)


@pytest.mark.parametrize(
    "text",
    [
        "(12.00)",
        "12.00CR",
        "12.00DR",
        "$-12.00",
        pytest.param("-12.00-"),
    ],
)
def test_rejected_amount_forms(text: str) -> None:
    assert parse_amount(text) is None


@pytest.mark.parametrize("text", ["(12.00)", "12.00CR", "$-12.00"])
def test_rejected_form_on_summary_row_is_parse_error(text: str) -> None:
    """A summary row whose amount does not parse must be exit 3, never dropped."""
    with pytest.raises(ParseError):
        parse_words(_summary_block(("Fees", "1", text)))


# ---------------------------------------------------------------- 5. leftovers
@pytest.mark.parametrize(
    "text", ["Page 2 of 3x", "Pages 2 of 3", "JPMorgan Chase Bank N.A.", "Account Numbers:"]
)
def test_near_miss_furniture_exits_3(text: str) -> None:
    rows = [w("09/02", 36.0, 322.0), *phrase("First", 86.0, 322.0), amt("1.00", 322.0)]
    rows += phrase(text, 465.0, 360.0)
    with pytest.raises(ParseError) as e:
        parse_words(_one_section(rows))
    assert e.value.reason == "unexpected line in transaction section"


def test_stray_line_in_summary_exits_3() -> None:
    words = header() + marker("start", "summary", 275.0)
    words += phrase("CHECKING SUMMARY", 39.0, 287.0)
    words += phrase("Beginning Balance", 39.0, 299.0) + [amt("$1.00", 299.0)]
    words += phrase("Stray note", 39.0, 320.0)
    words += phrase("Ending Balance", 39.0, 340.0) + [w("0", 253, 340.0), amt("$1.00", 340.0)]
    words += marker("end", "summary", 352.0)
    with pytest.raises(ParseError):
        parse_words(words)


# ------------------------------------------------------------------- 6. schema
@pytest.mark.parametrize(
    ("path", "value"),
    [
        (("transactions", 0, "amount"), 12.5),
        (("transactions", 0, "amount"), "1.5"),
        (("transactions", 0, "amount"), "-1.00"),
        (("summary", "fees"), "-12.00"),
        (("summary", "sections", 0, "printed_total"), None),
        (("transactions", 0, "description"), None),
        (("summary", "ending_balance"), None),
    ],
)
def test_schema_negatives(path: tuple[Any, ...], value: Any, tmp_path: Path) -> None:
    doc = json.loads(_json(tmp_path, FIXTURES["basic"]()).read_text("utf-8"))
    node = doc["accounts"][0]
    for p in path[:-1]:
        node = node[p]
    node[path[-1]] = value
    for schema in (load_schema(EMIT_SCHEMA_VERSION), strict(load_schema(EMIT_SCHEMA_VERSION))):
        with pytest.raises(jsonschema.ValidationError):
            validate(doc, schema)


def test_published_summary_names_open_pattern() -> None:
    summ = load_schema(EMIT_SCHEMA_VERSION)["$defs"]["account"]["properties"]["summary"]
    assert "enum" not in json.dumps(summ.get("propertyNames", {}))
    assert summ["patternProperties"]


# ----------------------------------------------------------------- 7. detector
# ------------------------------------------------------------- 8. determinism
def _cli(args: list[str], seed: str, cwd: Path) -> None:
    env = {**os.environ, "PYTHONHASHSEED": seed}
    cmd = [sys.executable, "-m", "bankstmt.cli", *args]
    subprocess.run(cmd, cwd=cwd, env=env, check=True, capture_output=True)


def _det(pdf: Path, tmp: Path) -> None:
    outs: set[tuple[bytes, bytes]] = set()
    for seed in ("0", "12345"):
        j, o = tmp / f"{seed}.json", tmp / f"{seed}.ofx"
        _cli(["extract", str(pdf), "-o", str(j)], seed, tmp)
        _cli(["export", str(j), "--ofx", "-o", str(o)], seed, tmp)
        outs.add((j.read_bytes(), o.read_bytes()))
    assert len(outs) == 1


def test_determinism_synthetic(tmp_path: Path) -> None:
    pdf = to_pdf(FIXTURES["wrapped_descriptions"](), tmp_path / "w.pdf")
    doc = doc_of(FIXTURES["wrapped_descriptions"]())
    write_accounts_toml(tmp_path, json.loads(dumps(doc)))
    _det(pdf, tmp_path)


# ------------------------------------------------------------------- 9. FITID
def _ids(stmt: Any) -> list[str]:
    return [t["transaction_id"] for t in doc_of(stmt)["accounts"][0]["transactions"]]


def test_fitid_golden_and_stable() -> None:
    ids = _ids(FIXTURES["basic"]())
    assert ids == _ids(FIXTURES["basic"]())
    assert ids[0] == GOLDEN_BASIC_FIRST


def test_fitid_same_day_duplicates_distinct() -> None:
    dup = [tx(date(2026, 3, 4), "10.00", "Same"), tx(date(2026, 3, 4), "10.00", "Same")]
    ids = _ids(build(date(2026, 3, 1), date(2026, 3, 31), D("5.00"), {DEP: dup}))
    assert len(set(ids)) == 2


# --------------------------------------------------------------------- 10. OFX
def _ofx_check(doc: dict[str, Any], text: str) -> set[str]:
    tree = OFXTree()
    tree.parse(io.BytesIO(text.encode("utf-8")))
    (st,) = list(tree.convert().statements)
    s = doc["accounts"][0]["summary"]
    total = sum((t.trnamt for t in st.transactions), D(0))
    assert total == D(s["ending_balance"]) - D(s["beginning_balance"])
    return {t.fitid for t in st.transactions}


def test_ofx_synthetic_and_missing_bank_id(tmp_path: Path, monkeypatch: Any) -> None:
    monkeypatch.chdir(tmp_path)
    j = _json(tmp_path, FIXTURES["basic"]())
    doc = json.loads(j.read_text("utf-8"))
    assert main(["export", str(j), "--ofx", "-o", "x.ofx"]) == 3  # no account map
    assert not (tmp_path / "x.ofx").exists()
    write_accounts_toml(tmp_path, doc)
    assert main(["export", str(j), "--ofx", "-o", "a.ofx"]) == 0
    assert main(["export", str(j), "--ofx", "-o", "b.ofx"]) == 0
    a = _ofx_check(doc, (tmp_path / "a.ofx").read_text("utf-8"))
    assert a == _ofx_check(doc, (tmp_path / "b.ofx").read_text("utf-8"))
    assert ((tmp_path / "a.ofx").stat().st_mode & 0o777) == 0o600


def test_no_default_bank_id_in_src() -> None:
    src = "".join(p.read_text("utf-8") for p in (ROOT / "src").rglob("*.py"))
    assert "BANKID_BY_LAYOUT" not in src and "000000000" not in src


def test_extract_needs_no_bank_id(tmp_path: Path, monkeypatch: Any) -> None:
    monkeypatch.chdir(tmp_path)
    pdf = to_pdf(FIXTURES["basic"](), tmp_path / "b.pdf")
    assert main(["extract", str(pdf)]) == 0


# ------------------------------------------------------------------ 11. writes
def test_parse_error_message_structure_only(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    stmt = FIXTURES["basic"]()
    a = acct_of(stmt)
    t0 = replace(a.transactions[0], description_lines=("Zqxsecret marker",))
    bad = replace(stmt, accounts=(replace(a, transactions=(t0, *a.transactions[1:])),))
    pdf = to_pdf(bad, tmp_path / "e.pdf")
    capsys.readouterr()
    main(["validate", str(pdf)])
    main(["--debug", "validate", str(pdf)])
    assert "Zqxsecret" not in capsys.readouterr().err
