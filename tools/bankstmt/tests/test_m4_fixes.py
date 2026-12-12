"""Synthetic regression tests for the M4 QA fixes (F18-F21, verify on cards)."""

from __future__ import annotations

import json
from collections.abc import Callable
from datetime import date, timedelta
from pathlib import Path
from typing import Any

import pytest

from bankstmt.cli import main
from bankstmt.output import dumps
from bankstmt.parsers import chase_card
from bankstmt.parsers.afcu_tokens import CARD_DATE_LAG_DAYS, card_lag_floor, row_date
from bankstmt.parsers.chase_business import ParseError
from tests.card_synth import Card, lines
from tests.contract_synth import chase_statement, doc_of
from tests.qa.test_m4_gates import _lines_with

START, END = date(2026, 9, 1), date(2026, 9, 30)


# ---------------------------------------------------------------- F21


def test_lag_constant_is_62() -> None:
    assert CARD_DATE_LAG_DAYS == 62
    assert card_lag_floor(START) == START - timedelta(days=62)


@pytest.mark.parametrize(("lag", "ok"), [(62, True), (63, False)])
def test_card_lag_boundary_chase(lag: int, ok: bool) -> None:
    d = START - timedelta(days=lag)
    if ok:
        assert chase_card.card_date(d.month, d.day, START, END, 0) == d
    else:
        with pytest.raises(ParseError):
            chase_card.card_date(d.month, d.day, START, END, 0)


@pytest.mark.parametrize(("lag", "ok"), [(62, True), (63, False)])
def test_card_lag_boundary_afcu(lag: int, ok: bool) -> None:
    d = START - timedelta(days=lag)
    got = row_date(f"{d.month:02d}/{d.day:02d}", card_lag_floor(START), END)
    assert (got == d) if ok else got is None


# ---------------------------------------------------------------- F18


def _drop(label: str) -> list[Any]:
    return _lines_with(Card(), lambda t: None if t.startswith(label) else t)


@pytest.mark.parametrize(
    ("label", "key"),
    [("Payment Due Date", "payment_due_date"), ("Minimum Payment Due", "minimum_payment_due")],
)
def test_missing_due_term_is_parse_error(label: str, key: str) -> None:
    src = _drop(label)
    assert label not in " ".join(w.text for ln in src for w in ln.words)
    with pytest.raises(ParseError) as exc:
        chase_card.parse_lines(src)
    assert exc.value.section == "payment_terms"
    assert key in str(exc.value)


# ---------------------------------------------------------------- F19 / F20 other layouts


def _variant(tmp: Path, edit: Callable[[dict[str, Any]], None]) -> Path:
    doc: dict[str, Any] = json.loads(dumps(doc_of(chase_statement())))
    edit(doc)
    p = tmp / "v.json"
    p.write_text(json.dumps(doc), "utf-8")
    return p


def test_unedited_other_layout_validates(tmp_path: Path) -> None:
    assert main(["validate", str(_variant(tmp_path, lambda d: None))]) == 0


def test_other_layout_unknown_zero_key_exits_3(tmp_path: Path) -> None:
    p = _variant(tmp_path, lambda d: d["accounts"][0]["summary"].__setitem__("zzz", "0.00"))
    assert main(["validate", str(p)]) == 3


def test_other_layout_description_forgery_exits_3(tmp_path: Path, capsys: Any) -> None:
    p = _variant(
        tmp_path,
        lambda d: d["accounts"][0]["transactions"][0].__setitem__("description", "FORGED"),
    )
    assert main(["validate", str(p)]) == 3
    err = capsys.readouterr().err
    assert "/accounts/0/transactions/0/description" in err and "FORGED" not in err


def test_other_layout_period_forgery_exits_3(tmp_path: Path) -> None:
    p = _variant(tmp_path, lambda d: d["accounts"][0]["period"].__setitem__("end", "2026-12-31"))
    assert main(["validate", str(p)]) == 3


# ---------------------------------------------------------------- verify on a card


def test_verify_card_account_exits_1(tmp_path: Path, capsys: Any) -> None:
    stmt = chase_card.parse_lines(lines(Card()))
    p = tmp_path / "c.json"
    p.write_text(dumps(doc_of(stmt)), "utf-8")
    key = stmt.accounts[0].account.account_key
    oracle = tmp_path / "o.csv"
    oracle.write_text("Date,Description,Amount\n", "utf-8")
    code = main(["verify", str(p), "--oracle", str(oracle), "--account", key])
    assert code == 1
    assert "card oracle not supported yet" in capsys.readouterr().err


# ---------------------------------------------------------------- F23 layout allow-list


def test_production_registry_hook_is_empty() -> None:
    from bankstmt import output

    assert output._TEST_LAYOUTS == {}
    assert output.production_layouts() == {
        "chase.business_checking",
        "chase.consumer_checking",
        "afcu.combined",
        "chase.credit_card",
        "elan.credit_card",
        "citi.credit_card",
        "amex.credit_card",
        "morgan_stanley.client_statement",
        "fidelity.investment_report",
        "healthequity.hsa",
        "paypal.account",
        "phh.mortgage",
        "mrcooper.mortgage",
        "mrcooper.rocket",
        "kasteel.owner_statement",
    }


def _fake_doc(tmp: Path, layout: str = "fakecu.combined") -> Path:
    from tests.contract_synth import multi_statement

    doc: dict[str, Any] = json.loads(dumps(doc_of(multi_statement())))
    doc["layout"] = layout
    p = tmp / "f.json"
    p.write_text(json.dumps(doc), "utf-8")
    return p


@pytest.mark.parametrize("cmd", ["validate", "export", "verify"])
def test_unregistered_layout_exits_3(cmd: str, tmp_path: Path, capsys: Any) -> None:
    p = _fake_doc(tmp_path)
    oracle = tmp_path / "o.csv"
    oracle.write_text("Date,Description,Amount\n", "utf-8")
    argv = {
        "validate": ["validate", str(p)],
        "export": ["export", "--ofx", str(p), "-o", str(tmp_path / "o.ofx")],
        "verify": ["verify", str(p), "--oracle", str(oracle)],
    }[cmd]
    assert main(argv) == 3
    assert "unsupported layout at /layout" in capsys.readouterr().err


def test_unknown_layout_rejected_even_when_others_registered(
    tmp_path: Path, fixture_layouts: Any
) -> None:
    assert main(["validate", str(_fake_doc(tmp_path, "nobank.unknown"))]) == 3


def test_registered_fixture_layout_passes_layout_gate(
    tmp_path: Path, fixture_layouts: Any, capsys: Any
) -> None:
    main(["validate", str(_fake_doc(tmp_path))])
    assert "unsupported layout" not in capsys.readouterr().err


# ---------------------------------------------------------------- F24 verify cards, any branch


def test_verify_single_card_doc_without_account_exits_1(tmp_path: Path, capsys: Any) -> None:
    p = tmp_path / "c.json"
    p.write_text(dumps(doc_of(chase_card.parse_lines(lines(Card())))), "utf-8")
    oracle = tmp_path / "o.csv"
    oracle.write_text("Date,Description,Amount\n", "utf-8")
    assert main(["verify", str(p), "--oracle", str(oracle)]) == 1
    assert "card oracle not supported yet" in capsys.readouterr().err


# ---------------------------------------------------------------- F22 row-date windows (JSON)


def _card_json(tmp: Path, days_before_start: int) -> Path:
    doc: dict[str, Any] = json.loads(dumps(doc_of(chase_card.parse_lines(lines(Card())))))
    a = doc["accounts"][0]
    start = date.fromisoformat(a["period"]["start"])
    a["transactions"][0]["date"] = (start - timedelta(days=days_before_start)).isoformat()
    p = tmp / "c.json"
    p.write_text(json.dumps(doc), "utf-8")
    return p


def test_card_json_date_63_days_early_exits_3(tmp_path: Path, capsys: Any) -> None:
    assert main(["validate", str(_card_json(tmp_path, 63))]) == 3
    err = capsys.readouterr().err
    assert "date outside allowed window at /accounts/0/transactions/0/date" in err


def test_card_json_date_62_days_early_passes_window(tmp_path: Path, capsys: Any) -> None:
    main(["validate", str(_card_json(tmp_path, 62))])  # may fail later checks, not the window
    assert "outside allowed window" not in capsys.readouterr().err


def test_card_json_date_after_end_exits_3(tmp_path: Path) -> None:
    doc: dict[str, Any] = json.loads(dumps(doc_of(chase_card.parse_lines(lines(Card())))))
    a = doc["accounts"][0]
    end = date.fromisoformat(a["period"]["end"])
    a["transactions"][0]["date"] = (end + timedelta(days=1)).isoformat()
    p = tmp_path / "c.json"
    p.write_text(json.dumps(doc), "utf-8")
    assert main(["validate", str(p)]) == 3


@pytest.mark.parametrize("delta", [-1, 1])
def test_deposit_json_date_outside_period_exits_3(delta: int, tmp_path: Path) -> None:
    def edit(d: dict[str, Any]) -> None:
        a = d["accounts"][0]
        edge = a["period"]["start"] if delta < 0 else a["period"]["end"]
        a["transactions"][0]["date"] = (
            date.fromisoformat(edge) + timedelta(days=delta)
        ).isoformat()

    assert main(["validate", str(_variant(tmp_path, edit))]) == 3


def test_deposit_json_date_on_period_edges_passes_window(tmp_path: Path, capsys: Any) -> None:
    def edit(d: dict[str, Any]) -> None:
        a = d["accounts"][0]
        a["transactions"][0]["date"] = a["period"]["start"]

    main(["validate", str(_variant(tmp_path, edit))])
    assert "outside allowed window" not in capsys.readouterr().err


def test_loan_json_date_outside_period_exits_3(tmp_path: Path, fixture_layouts: Any) -> None:
    from tests.contract_synth import multi_statement

    doc: dict[str, Any] = json.loads(dumps(doc_of(multi_statement())))
    (li,) = [i for i, a in enumerate(doc["accounts"]) if a["account"]["kind"] == "loan"]
    a = doc["accounts"][li]
    a["transactions"][0]["date"] = (
        date.fromisoformat(a["period"]["start"]) - timedelta(days=1)
    ).isoformat()
    p = tmp_path / "l.json"
    p.write_text(json.dumps(doc), "utf-8")
    assert main(["validate", str(p)]) == 3


# ---------------------------------------------------------------- F25 parser exit 3


def test_chase_card_parser_out_of_window_is_parse_error() -> None:
    d = START - timedelta(days=63)
    with pytest.raises(ParseError):
        chase_card.card_date(d.month, d.day, START, END, 0)
