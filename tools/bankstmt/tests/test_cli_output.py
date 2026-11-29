"""CLI extract / validate JSON / export --ofx / verify on synthetic data only."""

from __future__ import annotations

import hashlib
import json
import logging
from decimal import Decimal
from pathlib import Path

import pytest

from bankstmt.cli import main
from bankstmt.ofx import to_ofx
from bankstmt.output import dumps
from tests.chase_synth import FIXTURES, to_pdf
from tests.contract_synth import (
    chase_statement,
    doc_of,
    fake_bank_ids,
    multi_statement,
    write_accounts_toml,
)


def _extract(tmp_path: Path, name: str = "wrapped_descriptions") -> tuple[Path, Path]:
    pdf = to_pdf(FIXTURES[name](), tmp_path / f"{name}.pdf")
    out = tmp_path / f"{name}.json"
    assert main(["extract", str(pdf), "-o", str(out)]) == 0
    return pdf, out


def test_extract_writes_private_json(tmp_path: Path, caplog: pytest.LogCaptureFixture) -> None:
    with caplog.at_level(logging.INFO):
        pdf, out = _extract(tmp_path)
    doc = json.loads(out.read_text("utf-8"))
    assert doc["source"]["sha256"] == hashlib.sha256(pdf.read_bytes()).hexdigest()
    assert doc["source"]["pages"] >= 1
    assert (out.stat().st_mode & 0o777) == 0o600
    assert str(tmp_path) not in out.read_text("utf-8")
    info = " ".join(r.getMessage() for r in caplog.records if r.levelno >= logging.INFO)
    for t in doc["accounts"][0]["transactions"]:
        assert t["description_lines"][0] not in info
    assert main(["validate", str(out)]) == 0


def test_extract_default_dir(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    pdf = to_pdf(FIXTURES["basic"](), tmp_path / "b.pdf")
    monkeypatch.chdir(tmp_path)
    assert main(["extract", str(pdf)]) == 0
    assert (tmp_path / "local/out/b.json").exists()
    assert ((tmp_path / "local/out").stat().st_mode & 0o777) == 0o700


def test_extract_deterministic(tmp_path: Path) -> None:
    _, a = _extract(tmp_path)
    pdf = tmp_path / "wrapped_descriptions.pdf"
    b = tmp_path / "again.json"
    assert main(["extract", str(pdf), "-o", str(b)]) == 0
    assert a.read_bytes() == b.read_bytes()


def test_validate_json_tampered_exits_2(tmp_path: Path) -> None:
    _, out = _extract(tmp_path, "basic")
    doc = json.loads(out.read_text("utf-8"))
    doc["accounts"][0]["summary"]["ending_balance"] = "1.00"
    out.write_text(json.dumps(doc), "utf-8")
    assert main(["validate", str(out)]) == 2


def test_validate_json_schema_error_no_values(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    _, out = _extract(tmp_path, "basic")
    doc = json.loads(out.read_text("utf-8"))
    doc["accounts"][0]["summary"]["ending_balance"] = "SECRET-12.3"
    out.write_text(json.dumps(doc), "utf-8")
    assert main(["validate", str(out)]) == 3
    assert "SECRET" not in capsys.readouterr().err


def test_validate_json_unreadable_exit_1(tmp_path: Path) -> None:
    bad = tmp_path / "x.json"
    bad.write_text("{not json", "utf-8")
    assert main(["validate", str(bad)]) == 1


@pytest.mark.usefixtures("fixture_layouts")
def test_export_ofx(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    src = tmp_path / "s.json"
    src.write_text(dumps(doc_of(multi_statement())), "utf-8")
    doc = json.loads(src.read_text("utf-8"))
    write_accounts_toml(tmp_path, doc)
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(
        "bankstmt.cli.reconcile_exit_code", lambda _s: 0
    )  # OFX-shape fixture; not balanced
    out = tmp_path / "s.ofx"
    assert main(["export", "--ofx", str(src), "-o", str(out)]) == 0
    assert out.read_text("utf-8") == to_ofx(doc, fake_bank_ids(doc))
    assert (out.stat().st_mode & 0o777) == 0o600
    assert main(["export", str(src)]) == 1


def _oracle_csv(doc: dict, path: Path) -> Path:  # type: ignore[type-arg]
    rows = ["Posting Date,Description,Amount"]
    for t in doc["accounts"][0]["transactions"]:
        sign = "" if t["direction"] == "credit" else "-"
        d = t["date"]
        desc = " ".join(t["description_lines"]).replace(",", " ")
        rows.append(f"{d[5:7]}/{d[8:10]}/{d[:4]},{desc},{sign}{t['amount']}")
    path.write_text("\n".join(rows) + "\n", "utf-8")
    return path


def test_verify_csv_and_mutations(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    _, out = _extract(tmp_path, "basic")
    doc = json.loads(out.read_text("utf-8"))
    csv = _oracle_csv(doc, tmp_path / "o.csv")
    assert main(["verify", str(out), "--oracle", str(csv)]) == 0
    assert "ok" in capsys.readouterr().out
    lines = csv.read_text("utf-8").splitlines()
    assert len(lines) >= 4  # header + 3 rows: delete an interior row (coverage window, spec 8)
    deleted = lines[:2] + lines[3:]
    for mutated in (deleted, lines + [lines[-1]], [*lines[:-1], lines[-1][:-1] + "9"]):
        csv.write_text("\n".join(mutated) + "\n", "utf-8")
        assert main(["verify", str(out), "--oracle", str(csv)]) == 2
    bogus = tmp_path / "o.txt"
    bogus.write_text("x", "utf-8")
    assert main(["verify", str(out), "--oracle", str(bogus)]) == 3
    assert main(["verify", str(out), "--oracle", str(csv), "--account", "nope"]) == 1


def test_export_missing_bank_id_exit_3(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.chdir(tmp_path)  # no local/accounts.toml here
    _, out = _extract(tmp_path, "basic")  # extract does not need bank_id
    doc = json.loads(out.read_text("utf-8"))
    ofx = tmp_path / "b.ofx"
    assert main(["export", "--ofx", str(out), "-o", str(ofx)]) == 3
    err = capsys.readouterr().err
    assert "add bank_id for this account" in err
    assert doc["accounts"][0]["account"]["account_key"][-4:] in err
    assert not ofx.exists()
    write_accounts_toml(tmp_path, doc)
    assert main(["export", "--ofx", str(out), "-o", str(ofx)]) == 0
    assert "<BANKID>999999999</BANKID>" in ofx.read_text("utf-8")


def test_export_malformed_accounts_toml_exit_3(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.chdir(tmp_path)
    _, out = _extract(tmp_path, "basic")
    (tmp_path / "local").mkdir(exist_ok=True)
    (tmp_path / "local/accounts.toml").write_text('[accounts."x"]\nbank_id = 12\n', "utf-8")
    assert main(["export", "--ofx", str(out), "-o", str(tmp_path / "b.ofx")]) == 3
    assert "12" not in capsys.readouterr().err


def test_export_and_validate_agree_on_transaction_id_mismatch(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    doc = json.loads(dumps(doc_of(chase_statement())))
    doc["accounts"][0]["transactions"][0]["transaction_id"] = "0" * 32
    src = tmp_path / "t.json"
    src.write_text(json.dumps(doc), "utf-8")
    write_accounts_toml(tmp_path, doc)
    monkeypatch.chdir(tmp_path)
    assert main(["validate", str(src)]) == 3
    assert main(["export", "--ofx", str(src), "-o", str(tmp_path / "t.ofx")]) == 3
    assert not (tmp_path / "t.ofx").exists()
    assert "transaction_id mismatch at account 0 transaction 0" in capsys.readouterr().err


@pytest.mark.parametrize(
    ("argv", "kind"),
    [
        (["extract", "{m}.pdf"], "input PDF"),
        (["validate", "{m}.pdf"], "input PDF"),
        (["validate", "{m}.json"], "input JSON"),
        (["export", "--ofx", "{m}.json"], "input JSON"),
        (["verify", "{m}.json", "--oracle", "{m}.csv"], "input JSON"),
        (["verify", "{g}", "--oracle", "{m}.csv"], "oracle"),
    ],
)
def test_missing_input_exit_1(
    tmp_path: Path, argv: list[str], kind: str, capsys: pytest.CaptureFixture[str]
) -> None:
    good = tmp_path / "g.json"
    good.write_text("{}", "utf-8")
    m = str(tmp_path / "nope")
    assert main([a.format(m=m, g=good) for a in argv]) == 1
    err = capsys.readouterr().err
    assert f"{kind} path is missing or unreadable" in err
    assert "nope" not in err and str(tmp_path) not in err


@pytest.mark.parametrize(("edit", "code"), [("id", 3), ("amount", 2)])
def test_verify_runs_validate_checks(
    tmp_path: Path, edit: str, code: int, capsys: pytest.CaptureFixture[str]
) -> None:
    doc = json.loads(dumps(doc_of(chase_statement())))
    csv = _oracle_csv(doc, tmp_path / "o.csv")
    t = doc["accounts"][0]["transactions"][0]
    if edit == "id":
        t["transaction_id"] = "0" * 32
    else:
        t["amount"] = str(Decimal(t["amount"]) + Decimal("0.01"))
    src = tmp_path / "e.json"
    src.write_text(json.dumps(doc), "utf-8")
    assert main(["validate", str(src)]) == code
    assert main(["verify", str(src), "--oracle", str(csv)]) == code
    assert "verify: account" not in capsys.readouterr().out
