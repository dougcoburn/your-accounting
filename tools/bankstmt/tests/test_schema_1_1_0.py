"""schema 1.1.0: transaction_date, AFCU summary keys, version dispatch, emission switch."""

from __future__ import annotations

import copy
import dataclasses
import json
from datetime import date
from pathlib import Path
from typing import Any

import jsonschema
import pytest

from bankstmt import output
from bankstmt.cli import main
from bankstmt.output import EMIT_SCHEMA_VERSION, build_document, dumps, load_statement
from bankstmt.schema import SCHEMA_VERSIONS, load_schema, schema_errors
from tests.contract_synth import FAKE_SHA, chase_statement, doc_of, multi_statement
from tests.test_output_contract import MULTI_KEYS, strict, validate

AFCU_KEYS = (  # union of the documented AFCU vocabularies (card names provisional)
    "beginning_balance",
    "ending_balance",
    "dividends_period",
    "dividends_ytd",
    "interest_charge",
    "principal_paid",
    "new_balance",
)


def _v11(doc: dict[str, Any]) -> dict[str, Any]:
    out = copy.deepcopy(doc)
    out["schema_version"] = "1.1.0"
    return out


def _doc11() -> dict[str, Any]:
    out: dict[str, Any] = json.loads(
        dumps(
            build_document(
                multi_statement(), source_sha256=FAKE_SHA, pages=2, schema_version="1.1.0"
            )
        )
    )
    return out


def test_default_emission_is_1_1_0() -> None:
    # Flipped with the AFCU card parser (rows carry transaction_date).
    assert EMIT_SCHEMA_VERSION == "1.1.0"
    assert doc_of(chase_statement())["schema_version"] == "1.1.0"
    assert SCHEMA_VERSIONS == ("1.0.0", "1.1.0")


def test_1_0_0_file_unchanged_by_1_1_0() -> None:
    a, b = load_schema("1.0.0"), load_schema("1.1.0")
    assert "transaction_date" not in a["$defs"]["transaction"]["properties"]
    assert "transaction_date" in b["$defs"]["transaction"]["properties"]
    assert "effective_date" in b["$defs"]["transaction"]["properties"]


def test_1_1_0_documents_validate_published_and_strict() -> None:
    doc = _doc11()
    doc["accounts"][1]["transactions"][0]["transaction_date"] = "2026-09-04"
    validate(doc, load_schema("1.1.0"))
    validate(doc, strict(load_schema("1.1.0"), MULTI_KEYS))
    assert schema_errors(doc) == []
    with pytest.raises(jsonschema.ValidationError):  # 1.0.0 pins its own version
        validate(doc, load_schema("1.0.0"))


def test_afcu_summary_keys_signed_and_unsigned() -> None:
    doc = _doc11()
    summary = doc["accounts"][0]["summary"]
    for k in AFCU_KEYS:
        summary[k] = "-1.00" if k.endswith("_balance") else "1.00"
    validate(doc, load_schema("1.1.0"))
    validate(doc, strict(load_schema("1.1.0"), AFCU_KEYS + MULTI_KEYS))
    for k in AFCU_KEYS:
        if not k.endswith("_balance"):
            bad = copy.deepcopy(doc)
            bad["accounts"][0]["summary"][k] = "-1.00"
            with pytest.raises(jsonschema.ValidationError):
                validate(bad, load_schema("1.1.0"))


def test_card_terms_string_map() -> None:
    doc = _doc11()
    doc["accounts"][1]["terms"] = {"credit_limit": "5000.00", "payment_due_date": "2026-10-25"}
    validate(doc, strict(load_schema("1.1.0"), MULTI_KEYS))
    doc["accounts"][1]["terms"]["credit_limit"] = 5000
    with pytest.raises(jsonschema.ValidationError):
        validate(doc, load_schema("1.1.0"))


@pytest.mark.parametrize("value", [None, "2026-9-4", "2026-02-30x"])
def test_transaction_date_null_or_bad_rejected(value: Any) -> None:
    doc = _doc11()
    doc["accounts"][1]["transactions"][0]["transaction_date"] = value
    with pytest.raises(jsonschema.ValidationError):
        validate(doc, load_schema("1.1.0"))


@dataclasses.dataclass(frozen=True)
class _Row:
    """Stand-in for a model row once Backend adds ``transaction_date``."""

    inner: Any
    transaction_date: date | None

    def __getattr__(self, name: str) -> Any:
        return getattr(self.inner, name)


def test_transaction_date_emitted_and_id_unchanged(monkeypatch: pytest.MonkeyPatch) -> None:
    stmt = multi_statement()
    base = build_document(stmt, source_sha256=FAKE_SHA, pages=2, schema_version="1.1.0")
    card = stmt.accounts[1]
    rows = (_Row(card.transactions[0], date(2026, 9, 4)), *card.transactions[1:])
    with_date = dataclasses.replace(card, transactions=rows)
    stmt2 = dataclasses.replace(stmt, accounts=(stmt.accounts[0], with_date, stmt.accounts[2]))
    doc = build_document(stmt2, source_sha256=FAKE_SHA, pages=2, schema_version="1.1.0")
    t0, b0 = doc["accounts"][1]["transactions"][0], base["accounts"][1]["transactions"][0]
    assert t0["transaction_date"] == "2026-09-04"
    assert t0["transaction_id"] == b0["transaction_id"]
    assert "transaction_date" not in b0  # None/absent is omitted, never null
    validate(json.loads(dumps(doc)), strict(load_schema("1.1.0"), MULTI_KEYS))
    with pytest.raises(ValueError, match="1.1.0"):
        build_document(stmt2, source_sha256=FAKE_SHA, pages=2, schema_version="1.0.0")
    load_statement(json.loads(dumps(doc)))  # reader tolerates the field


def test_emission_switch_constant(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(output, "EMIT_SCHEMA_VERSION", "1.1.0")
    doc = build_document(chase_statement(), source_sha256=FAKE_SHA, pages=2)
    assert doc["schema_version"] == "1.1.0"
    with pytest.raises(ValueError):
        build_document(chase_statement(), source_sha256=FAKE_SHA, pages=2, schema_version="9.9.9")


@pytest.mark.parametrize(("version", "code"), [("1.0.0", 0), ("1.1.0", 0), ("1.2.0", 3), (None, 3)])
def test_validate_dispatches_on_version(
    tmp_path: Path, capsys: pytest.CaptureFixture[str], version: Any, code: int
) -> None:
    doc = json.loads(dumps(doc_of(chase_statement("basic"))))
    if version is None:
        del doc["schema_version"]
    else:
        doc["schema_version"] = version
    src = tmp_path / "s.json"
    src.write_text(json.dumps(doc), "utf-8")
    assert main(["validate", str(src)]) == code
    if code == 3:
        assert "schema_version" in capsys.readouterr().err
