"""bank-statement/1.0.0 JSON contract and frozen transaction_id rule."""

from __future__ import annotations

import copy
import json
import os
import subprocess
import sys
from datetime import date
from decimal import Decimal
from pathlib import Path
from typing import Any

import jsonschema
import pytest

from bankstmt.fitid import (
    canonical_amount,
    canonical_balance,
    normalize_description,
    transaction_id,
)
from bankstmt.output import EMIT_SCHEMA_VERSION, build_document, dumps, load_statement
from bankstmt.parsers.chase_business import CHASE_BUSINESS_SUMMARY_KEYS
from bankstmt.reconcile import check_all
from bankstmt.schema import load_schema
from tests.chase_synth import FIXTURES, _base_rows
from tests.chase_synth import build as _build
from tests.contract_synth import chase_statement, doc_of, multi_statement


def build(beginning: Decimal, *, lowest: bool) -> Any:
    return _build(date(2026, 3, 1), date(2026, 3, 31), beginning, _base_rows(), lowest=lowest)


D = Decimal

MULTI_KEYS = (
    "beginning_balance",
    "ending_balance",
    "deposits",
    "withdrawals",
    "checks_paid",
    "purchases",
    "payments",
    "returns",
    "fees",
    "interest_charged",
)

ROOT = Path(__file__).resolve().parents[1]


def strict(schema: Any, vocab: tuple[str, ...] = CHASE_BUSINESS_SUMMARY_KEYS) -> Any:
    """Derived strict variant (tests only, never published).

    additionalProperties false on every object, and the summary enumerates exactly
    the layout's closed vocabulary: ``*_balance`` signed, everything else unsigned.
    """
    schema = copy.deepcopy(schema)
    summary = schema["$defs"]["account"]["properties"]["summary"]
    summary.pop("patternProperties")
    summary.pop("propertyNames")
    for k in vocab:
        kind = "balance" if k.endswith("_balance") else "amount"
        summary["properties"][k] = {"$ref": f"#/$defs/{kind}"}

    def close(node: Any) -> Any:
        if isinstance(node, dict):
            out = {k: close(v) for k, v in node.items()}
            if (out.get("type") == "object" or "properties" in out) and (
                "additionalProperties" not in out
            ):
                out["additionalProperties"] = False
            return out
        if isinstance(node, list):
            return [close(v) for v in node]
        return node

    return close(schema)


def validate(doc: Any, schema: Any) -> None:
    jsonschema.Draft202012Validator.check_schema(schema)
    jsonschema.Draft202012Validator(
        schema, format_checker=jsonschema.Draft202012Validator.FORMAT_CHECKER
    ).validate(doc)


@pytest.mark.parametrize("name", list(FIXTURES))
def test_chase_fixtures_valid_strict_and_reconcile_from_json(name: str) -> None:
    doc = json.loads(dumps(doc_of(FIXTURES[name]())))
    validate(doc, load_schema(EMIT_SCHEMA_VERSION))
    validate(doc, strict(load_schema(EMIT_SCHEMA_VERSION)))
    assert check_all(load_statement(doc)) == []


def test_multi_valid_strict() -> None:
    doc = json.loads(dumps(doc_of(multi_statement())))
    validate(doc, load_schema(EMIT_SCHEMA_VERSION))
    validate(doc, strict(load_schema(EMIT_SCHEMA_VERSION), MULTI_KEYS))


def _chase_doc() -> Any:
    return json.loads(dumps(doc_of(chase_statement("negative_daily"))))


@pytest.mark.parametrize("key", ["beginning_balance", "ending_balance", "lowest_daily_balance"])
def test_negative_summary_balances_validate(key: str) -> None:
    doc = _chase_doc()
    doc["accounts"][0]["summary"][key] = "-12.34"
    validate(doc, load_schema(EMIT_SCHEMA_VERSION))
    validate(doc, strict(load_schema(EMIT_SCHEMA_VERSION)))


@pytest.mark.parametrize(
    "key", [k for k in CHASE_BUSINESS_SUMMARY_KEYS if not k.endswith("_balance")]
)
def test_negative_summary_total_rejected(key: str) -> None:
    doc = _chase_doc()
    doc["accounts"][0]["summary"][key] = "-1.00"
    with pytest.raises(jsonschema.ValidationError):
        validate(doc, load_schema(EMIT_SCHEMA_VERSION))
    with pytest.raises(jsonschema.ValidationError):
        validate(doc, strict(load_schema(EMIT_SCHEMA_VERSION)))


def test_summary_vocabulary_open_in_published_closed_in_strict() -> None:
    doc = _chase_doc()
    doc["accounts"][0]["summary"]["future_total"] = "1.00"
    doc["accounts"][0]["summary"]["future_balance"] = "-1.00"
    validate(doc, load_schema(EMIT_SCHEMA_VERSION))
    with pytest.raises(jsonschema.ValidationError):
        validate(doc, strict(load_schema(EMIT_SCHEMA_VERSION)))
    doc["accounts"][0]["summary"]["Bad Key"] = "1.00"
    with pytest.raises(jsonschema.ValidationError):
        validate(doc, load_schema(EMIT_SCHEMA_VERSION))


def test_published_schema_allows_unknown_fields() -> None:
    doc = json.loads(dumps(doc_of(multi_statement())))
    doc["future_field"] = 1
    doc["accounts"][0]["transactions"][0]["future"] = "x"
    validate(doc, load_schema(EMIT_SCHEMA_VERSION))
    with pytest.raises(jsonschema.ValidationError):
        validate(doc, strict(load_schema(EMIT_SCHEMA_VERSION), MULTI_KEYS))
    assert 'additionalProperties": false' not in json.dumps(load_schema(EMIT_SCHEMA_VERSION))
    assert "enum" not in json.dumps(
        load_schema(EMIT_SCHEMA_VERSION)["$defs"]["account"]["properties"]["summary"]
    )


@pytest.mark.parametrize(
    "path,value",
    [
        (("accounts", 0, "transactions", 0, "amount"), 1.0),
        (("accounts", 0, "transactions", 0, "amount"), "-1.00"),
        (("accounts", 0, "transactions", 0, "amount"), "1.5"),
        (("accounts", 0, "transactions", 0, "direction"), "in"),
        (("accounts", 0, "summary", "ending_balance"), "1,000.00"),
        (("accounts", 0, "account", "kind"), "savings"),
        (("accounts", 0, "account", "number_last4"), "12345"),
        (("schema_version",), "bank-statement/1.0.0"),
        (("accounts", 0, "summary", "ending_balance"), "-0.00"),
        (("accounts", 0, "summary", "sections", 0, "printed_total"), "-1.00"),
        (("accounts", 0, "summary", "deposits_and_additions"), 5),
    ],
)
def test_schema_rejects(path: tuple[Any, ...], value: Any) -> None:
    doc = _chase_doc()
    bad = copy.deepcopy(doc)
    node: Any = bad
    for p in path[:-1]:
        node = node[p]
    node[path[-1]] = value
    with pytest.raises(jsonschema.ValidationError):
        validate(bad, load_schema(EMIT_SCHEMA_VERSION))


def test_chase_document_shape() -> None:
    doc = doc_of(chase_statement("wrapped_descriptions"))
    assert doc["schema_version"] == EMIT_SCHEMA_VERSION
    assert doc["bank"] == "chase" and doc["layout"] == "chase.business_checking"
    (acct,) = doc["accounts"]
    assert acct["account"] == {
        "product": "Chase Business Checking",
        "kind": "deposit",
        "account_key": "1234",
        "number_last4": "1234",
    }
    assert [t["index"] for t in acct["transactions"]] == list(range(len(acct["transactions"])))
    wrapped = [t for t in acct["transactions"] if len(t["description_lines"]) > 1]
    assert wrapped and all(
        t["description"] == " ".join(" ".join(t["description_lines"]).split()) for t in wrapped
    )
    s = acct["summary"]
    assert set(s) - {"sections"} <= set(CHASE_BUSINESS_SUMMARY_KEYS)
    assert {x["name"] for x in s["sections"]} <= set(s)
    assert "fee_waiver" not in acct or set(acct["fee_waiver"]) <= {"waived", "fee_amount"}
    assert "null" not in json.dumps({k: v for k, v in acct.items() if k != "summary"})


def test_serialization_rules() -> None:
    text = dumps(doc_of(multi_statement()))
    assert text.endswith("}\n") and not text.endswith("\n\n")
    doc = json.loads(text)
    assert text == json.dumps(doc, sort_keys=True, ensure_ascii=False, indent=2) + "\n"
    assert "/" not in doc["source"]["sha256"]
    assert str(ROOT) not in text and "/tmp" not in text
    assert doc["ignored_sections"] == ["Disclosures", "Rewards"]


def test_canonical_forms() -> None:
    assert canonical_amount(Decimal("1234567.8")) == "1234567.80"
    assert canonical_amount(Decimal("0")) == "0.00"
    assert canonical_amount(Decimal("1E+2")) == "100.00"
    assert canonical_balance(Decimal("-0.00")) == "0.00"
    assert canonical_balance(Decimal("-5.1")) == "-5.10"
    with pytest.raises(ValueError):
        canonical_amount(Decimal("-1"))
    with pytest.raises(ValueError):
        canonical_amount(Decimal("1.005"))
    assert normalize_description(["  a\tb ", "", "c\u00a0 d\n"]) == "a b c d"


def test_transaction_id_golden() -> None:
    # Frozen in 1.0.0: drift here is a major schema bump.
    tid = transaction_id(
        "fakebank", "fakebank.checking", "9999", "2026-09-02", "credit", "100.00", "Synthetic", 0
    )
    assert tid == "94e9153cde4ddcc1b505d84f6a394ceb"  # printf ... | sha256sum


def test_fitid_whitespace_stable_and_dup_seq() -> None:
    a = doc_of(multi_statement(("Coffee  Shop", "  Downtown ")))
    b = doc_of(multi_statement(("Coffee Shop\t", "Downtown")))
    ta, tb = a["accounts"][0]["transactions"], b["accounts"][0]["transactions"]
    assert [t["transaction_id"] for t in ta] == [t["transaction_id"] for t in tb]
    assert ta[1]["description_lines"] != tb[1]["description_lines"]
    assert ta[1]["transaction_id"] != ta[2]["transaction_id"]
    for i, seq in ((1, 0), (2, 1)):
        assert ta[i]["transaction_id"] == transaction_id(
            "fakecu",
            "fakecu.combined",
            "fakecu-checking",
            "2026-09-04",
            "debit",
            "0.25",
            "Coffee Shop Downtown",
            seq,
        )
    ids = [t["transaction_id"] for acc in a["accounts"] for t in acc["transactions"]]
    assert len(set(ids)) == len(ids)


def test_duplicate_account_key_rejected() -> None:
    st = multi_statement()
    dup = type(st)(**{**st.__dict__, "accounts": (st.accounts[0], st.accounts[0])})
    with pytest.raises(ValueError):
        build_document(dup, source_sha256="0" * 64, pages=1)


def _emit(which: str, fmt: str, seed: str) -> bytes:
    env = {**os.environ, "PYTHONHASHSEED": seed}
    return subprocess.run(
        [sys.executable, "-m", "tests.emit_contract", which, fmt],
        cwd=ROOT,
        env=env,
        check=True,
        capture_output=True,
    ).stdout


@pytest.mark.parametrize("which", ["wrapped_descriptions", "million", "multi"])
@pytest.mark.parametrize("fmt", ["json", "ofx"])
def test_byte_identical_across_hash_seeds(which: str, fmt: str) -> None:
    outs = {_emit(which, fmt, seed) for seed in ("0", "1", "random", "random")}
    assert len(outs) == 1 and next(iter(outs))


@pytest.mark.parametrize(
    "path",
    [
        ("accounts", 0, "summary", "lowest_daily_balance"),
        ("accounts", 0, "fee_waiver", "waived"),
        ("accounts", 0, "fee_waiver", "fee_amount"),
        ("accounts", 0, "transactions", 0, "description_date"),
        ("accounts", 0, "transactions", 0, "check_number"),
        ("accounts", 0, "account", "number_last4"),
        ("accounts", 0, "summary", "sections", 0, "printed_total"),
        ("accounts", 0, "summary", "beginning_balance"),
        ("accounts", 0, "terms", "apr"),
    ],
)
def test_null_rejected_for_optional_fields(path: tuple[Any, ...]) -> None:
    doc = _chase_doc()
    node: Any = doc
    for p in path[:-1]:
        node = node.setdefault(p, {}) if isinstance(node, dict) else node[p]
    node[path[-1]] = None
    for schema in (load_schema(EMIT_SCHEMA_VERSION), strict(load_schema(EMIT_SCHEMA_VERSION))):
        with pytest.raises(jsonschema.ValidationError):
            validate(doc, schema)


def test_printed_total_absent_ok_null_rejected() -> None:
    doc = _chase_doc()
    sec = doc["accounts"][0]["summary"]["sections"][0]
    del sec["printed_total"]
    validate(doc, load_schema(EMIT_SCHEMA_VERSION))
    validate(doc, strict(load_schema(EMIT_SCHEMA_VERSION)))
    assert load_statement(doc).accounts[0].summary.sections[0].printed_total is None
    sec["printed_total"] = None
    for schema in (load_schema(EMIT_SCHEMA_VERSION), strict(load_schema(EMIT_SCHEMA_VERSION))):
        with pytest.raises(jsonschema.ValidationError):
            validate(doc, schema)


def _nulls(node: Any, path: str = "") -> list[str]:
    if isinstance(node, dict):
        return [p for k, v in node.items() for p in _nulls(v, f"{path}/{k}")]
    if isinstance(node, list):
        return [p for i, v in enumerate(node) for p in _nulls(v, f"{path}/{i}")]
    return [path] if node is None else []


@pytest.mark.parametrize("name", list(FIXTURES))
def test_emitter_omits_unprinted_values(name: str) -> None:
    doc = doc_of(FIXTURES[name]())
    assert _nulls(doc_of(build(D("1"), lowest=False))) == []
    assert _nulls(doc) == []
    low = doc_of(build(D("1"), lowest=False))["accounts"][0]["summary"]
    assert "lowest_daily_balance" not in low
