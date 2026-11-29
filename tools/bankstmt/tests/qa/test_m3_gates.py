"""QA M3 (AFCU) adversarial gates. Synthetic fixtures only (tests/qa/afcu_synth.py);
the real-sample opt-in checks are not vendored into your-accounting. Known defects
are strict xfails (F-numbers in the QA report)."""

from __future__ import annotations

import json
import re
import subprocess
import sys
from datetime import timedelta
from decimal import Decimal as D
from pathlib import Path
from typing import Any

import pytest

from bankstmt import cli
from bankstmt.output import build_document, dumps
from bankstmt.parsers import afcu
from bankstmt.parsers.chase_business import ParseError
from bankstmt.reconcile import ReconciliationError, check_all
from bankstmt.verify import compare_report, read_csv
from tests.qa.afcu_synth import (
    DEFAULT_KEYS,
    P_END,
    P_START,
    Blk,
    Row,
    build,
    default_blocks,
    settings,
)

ROOT = Path(__file__).resolve().parents[2]
KEYS = settings(*DEFAULT_KEYS)


def parse(blocks: list[Blk], **kw: Any) -> Any:
    return afcu.parse_lines(build(blocks, **kw), KEYS)


def blk(blocks: list[Blk], title: str) -> Blk:
    return next(b for b in blocks if b.title == title)


# --- CLI harness


@pytest.fixture
def env(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """tmp cwd with a synthetic accounts.toml and a stub 1-page PDF."""
    from reportlab.pdfgen import canvas

    (tmp_path / "local").mkdir()
    body = "".join(
        f'[accounts."afcu:{t.lower()}"]\nkey = "{k}"\nlast4 = "000{n}"\nbank_id = "999999999"\n\n'
        for n, (t, k) in enumerate(DEFAULT_KEYS)
    )
    (tmp_path / "local" / "accounts.toml").write_text(body)
    c = canvas.Canvas(str(tmp_path / "s.pdf"))
    c.drawString(72, 720, "synthetic")
    c.save()
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(cli, "require_text_layer", lambda p: None)
    return tmp_path


def run_extract(env: Path, monkeypatch: pytest.MonkeyPatch, lines: Any, out: str = "o.json") -> int:
    monkeypatch.setattr(cli, "extract_lines", lambda p: lines)
    return cli.main(["extract", str(env / "s.pdf"), "-o", str(env / out)])


def good_json(env: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    assert run_extract(env, monkeypatch, build(default_blocks())) == 0
    return env / "o.json"


def oracle_csv(rows: list[tuple[str, str, D]]) -> str:
    out = "Account Number,Post Date,Check,Description,Debit,Credit,Status,Balance,Classification\n"
    for d, desc, amt in rows:
        deb, cred = (f"{-amt:.2f}", "") if amt < 0 else ("", f"{amt:.2f}")
        out += f"X0001,{d},,{desc},{deb},{cred},Posted,0.00,x\n"
    return out


CHECKING_ORACLE = [
    ("5/2/2026", "ALPHA DEPOSIT", D("200.00")),
    ("5/3/2026", "BRAVO STORE REF 123", D("-12.34")),
    ("5/10/2026", "CHARLIE FEE", D("-0.57")),
    ("5/20/2026", "DELTA PAY MORE TEXT", D("-50.00")),
]


def verify(env: Path, j: Path, rows: list[tuple[str, str, D]], account: str = "checking") -> int:
    (env / "o.csv").write_text(oracle_csv(rows))
    return cli.main(["verify", str(j), "--oracle", str(env / "o.csv"), "--account", account])


# --- baseline + adaptivity


def test_synthetic_baseline_end_to_end(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    j = good_json(env, monkeypatch)
    assert cli.main(["validate", str(j)]) == 0
    doc = json.loads(j.read_text())
    assert doc["schema_version"] == "1.1.0"
    assert [a["account"]["kind"] for a in doc["accounts"]] == ["deposit", "deposit", "card", "loan"]
    assert [len(a["transactions"]) for a in doc["accounts"]] == [0, 4, 3, 0]


@pytest.mark.parametrize("n", [1, 3])
def test_adaptive_number_of_deposit_accounts(n: int) -> None:
    extra = [Blk(f"Fake Club {k}", "deposit", D("1.00")) for k in range(n)]
    blocks = default_blocks() + extra
    s = afcu.parse_lines(
        build(blocks),
        settings(*DEFAULT_KEYS, *((b.title, f"club{k}") for k, b in enumerate(extra))),
    )
    assert len(s.accounts) == 4 + n and not check_all(s)


def test_adaptive_accounts_removed() -> None:
    blocks = [b for b in default_blocks() if b.kind == "deposit"]
    s = parse(blocks)
    assert [a.account.kind for a in s.accounts] == ["deposit", "deposit"]
    blocks = [b for b in default_blocks() if b.kind != "deposit"]
    assert [a.account.kind for a in parse(blocks).accounts] == ["card", "loan"]


def test_adaptive_two_cards() -> None:
    blocks = default_blocks() + [
        Blk("Fake Second Card", "card", D("3.00"), [Row("05/09", "GOLF", D("1.00"))])
    ]
    s = afcu.parse_lines(build(blocks), settings(*DEFAULT_KEYS, ("Fake Second Card", "card2")))
    assert [a.account.kind for a in s.accounts].count("card") == 2 and not check_all(s)


def test_summary_row_without_block_exit3() -> None:
    with pytest.raises(ParseError):
        parse(default_blocks(), extra_summary=[("accounts", "Ghost Account")])


def test_block_without_summary_row_exit3() -> None:
    blocks = default_blocks()
    blk(blocks, "Fake Checking").summary_name = "Other Thing"
    with pytest.raises(ParseError):
        parse(blocks)


# --- check 3: periods/headings/zero-row


def test_block_period_mismatch_exit3(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    blocks = default_blocks()
    blk(blocks, "Share Savings").period = (P_START, P_END - timedelta(days=1))
    assert run_extract(env, monkeypatch, build(blocks)) == 3
    assert not (env / "o.json").exists()


def test_statement_date_before_period_end_exit3() -> None:
    with pytest.raises(ParseError):
        parse(default_blocks(), stmt_date=P_END - timedelta(days=1))


def test_unmapped_heading_exit3(env: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any) -> None:
    blocks = default_blocks() + [Blk("Fake Unknown Share", "deposit", D("2.00"))]
    assert run_extract(env, monkeypatch, build(blocks)) == 3
    assert "fake unknown share" in capsys.readouterr().err


def test_zero_row_block_reconciles_and_emits_empty() -> None:
    s = parse(default_blocks())
    a = s.accounts[0]
    assert a.transactions == () and a.summary.beginning_balance == a.summary.ending_balance


def test_zero_row_block_with_moved_balance_fails() -> None:
    blocks = default_blocks()
    blk(blocks, "Share Savings").ending = D("6.00")
    s = parse(blocks)
    assert check_all(s)


def test_summary_crosscheck_mismatch_exit2(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    blocks = default_blocks()
    blk(blocks, "Fake Checking").summary_ending = D("999.99")
    assert run_extract(env, monkeypatch, build(blocks)) == 2


def test_summary_total_mismatch_exit2() -> None:
    with pytest.raises(ReconciliationError):
        parse(default_blocks(), totals={"accounts": D("1.23")})


def test_card_equation_value_changed_exit2(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    blocks = default_blocks()
    blk(blocks, "Fake Visa Rebate").eq = {"u": D("27.49")}  # valid token, wrong value
    assert run_extract(env, monkeypatch, build(blocks)) == 2


def test_dropped_row_exit2(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    lines = build(default_blocks())
    drop = next(i for i, ln in enumerate(lines) if "CHARLIE" in ln.text)
    assert run_extract(env, monkeypatch, lines[:drop] + lines[drop + 1 :]) == 2


# --- check 4: card rules


def card(rows: list[Row]) -> list[Blk]:
    blocks = default_blocks()
    blk(blocks, "Fake Visa Rebate").rows = rows
    return blocks


def mmdd(d: Any) -> str:
    return f"{d:%m/%d}"


def test_card_date_is_effective_and_transaction_date_is_purchase() -> None:
    a = parse(default_blocks()).accounts[2]
    t0, t1 = a.transactions[0], a.transactions[1]
    assert str(t0.date) == "2026-04-29" and str(t0.transaction_date) == "2026-04-27"
    assert t1.transaction_date is None  # purchase == effective -> omitted


@pytest.mark.parametrize(("lag", "ok"), [(61, True), (62, True), (63, False)])
def test_card_lag_boundary(lag: int, ok: bool) -> None:
    d = P_START - timedelta(days=lag)
    blocks = card([Row(mmdd(d), "LAGGED BUY", D("5.00"))])
    if ok:
        assert parse(blocks).accounts[2].transactions[0].date == d
    else:
        with pytest.raises(ParseError):
            parse(blocks)


@pytest.mark.parametrize(("lag", "ok"), [(62, True), (63, False)])
def test_card_purchase_date_lag_boundary(lag: int, ok: bool) -> None:
    d = P_START - timedelta(days=lag)
    blocks = card([Row("05/04", "LAGGED BUY", D("5.00"), mmdd(d))])
    if ok:
        assert parse(blocks).accounts[2].transactions[0].transaction_date == d
    else:
        with pytest.raises(ParseError):
            parse(blocks)


def test_card_date_after_period_end_exit3() -> None:
    with pytest.raises(ParseError):
        parse(card([Row(mmdd(P_END + timedelta(days=1)), "LATE", D("5.00"))]))


def test_deposit_post_date_before_period_exit3() -> None:
    blocks = default_blocks()
    blk(blocks, "Fake Checking").rows[0].d1 = mmdd(P_START - timedelta(days=1))
    with pytest.raises(ParseError):
        parse(blocks)


def test_trailing_minus_and_subdollar_amounts() -> None:
    s = parse(card([Row("05/04", "REFUND", D("-0.57")), Row("05/05", "TINY", D("0.07"))]))
    t = s.accounts[2].transactions
    assert (t[0].direction, t[0].amount) == ("credit", D("0.57"))
    assert (t[1].direction, t[1].amount) == ("debit", D("0.07"))
    assert not check_all(s)
    dep = s.accounts[1].transactions[2]
    assert (dep.direction, dep.amount) == ("debit", D("0.57"))


def test_trailing_minus_dropped_fails(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    lines = build(default_blocks())
    from bankstmt.words import Line, Word

    i = next(k for k, ln in enumerate(lines) if "BRAVO" in ln.text)
    ws = tuple(
        Word(
            w.text.rstrip("-") if w.text == "12.34-" else w.text,
            w.x0,
            w.x1,
            w.top,
            w.bottom,
            w.page,
        )
        for w in lines[i].words
    )
    lines[i] = Line(lines[i].page, lines[i].top, ws)
    assert run_extract(env, monkeypatch, lines) == 2


def test_wrapped_rows_join_description() -> None:
    t = parse(default_blocks()).accounts[1].transactions
    assert t[1].description_lines == ("BRAVO STORE", "REF 123")
    assert t[3].description_lines == ("DELTA PAY", "MORE TEXT") and t[3].amount == D("50.00")


def test_card_wrapped_row() -> None:
    s = parse(card([Row("05/04", "LONG MERCHANT", D("9.00"), wrap="CITY ZZ", wrap_money=True)]))
    assert s.accounts[2].transactions[0].description_lines == ("LONG MERCHANT", "CITY ZZ")


# --- check 5: loans


def loan_blocks() -> list[Blk]:
    blocks = default_blocks()
    blk(blocks, "Fake Equity Line").begin = D("500.00")
    blk(blocks, "Fake Equity Line").rows = [
        Row("05/10", "LOAN PAYMENT", D("-25.00"), "05/10"),
        Row("05/12", "ADVANCE", D("40.00"), "05/12"),
    ]
    return blocks


def test_loan_rows_parse_and_reconcile() -> None:
    s = parse(loan_blocks())
    t = s.accounts[3].transactions
    assert [x.direction for x in t] == ["credit", "debit"] and not check_all(s)


def test_loan_wrong_running_balance_exit2() -> None:
    blocks = loan_blocks()
    blk(blocks, "Fake Equity Line").rows[1].balance = D("1.00")
    assert check_all(parse(blocks))


def test_loan_path_warns_unverified(
    env: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any
) -> None:
    assert run_extract(env, monkeypatch, build(loan_blocks())) == 0
    err = capsys.readouterr().err.lower()
    assert "loan" in err and "verif" in err


def test_verify_account_loan_exit1(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    j = good_json(env, monkeypatch)
    assert verify(env, j, CHECKING_ORACLE, account="heloc") == 1
    assert verify(env, j, CHECKING_ORACLE, account="Fake Equity Line") == 1


# --- check 1+2: verify windows/duplicates


def test_verify_good(env: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any) -> None:
    j = good_json(env, monkeypatch)
    assert verify(env, j, CHECKING_ORACLE) == 0
    out = capsys.readouterr().out
    assert "covered 4, not covered 0" in out and "advisory name mismatches 0" in out


def test_verify_interior_oracle_deletion_exit2(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    j = good_json(env, monkeypatch)
    assert verify(env, j, CHECKING_ORACLE[:1] + CHECKING_ORACLE[2:]) == 2


@pytest.mark.parametrize("cut", ["first", "last"])
def test_verify_edge_oracle_deletion_shrinks_window(
    env: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any, cut: str
) -> None:
    j = good_json(env, monkeypatch)
    rows = CHECKING_ORACLE[1:] if cut == "first" else CHECKING_ORACLE[:-1]
    assert verify(env, j, rows) == 0
    assert "covered 3, not covered 1" in capsys.readouterr().out


def test_verify_our_edge_row_missing_exit2(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    j = good_json(env, monkeypatch)
    doc = json.loads(j.read_text())
    doc["accounts"][1]["transactions"].pop()  # drop our last row; oracle complete
    j.write_text(json.dumps(doc))
    assert verify(env, j, CHECKING_ORACLE) == 2


def test_verify_our_wrong_amount_exit2(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    j = good_json(env, monkeypatch)
    rows = list(CHECKING_ORACLE)
    rows[1] = (rows[1][0], rows[1][1], D("-12.35"))
    assert verify(env, j, rows) == 2


def test_verify_extra_oracle_row_in_window_exit2(
    env: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    j = good_json(env, monkeypatch)
    rows = CHECKING_ORACLE[:2] + [("5/4/2026", "PHANTOM", D("-1.00"))] + CHECKING_ORACLE[2:]
    assert verify(env, j, rows) == 2


def test_verify_oracle_outside_period_not_covered(
    env: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    j = good_json(env, monkeypatch)
    assert verify(env, j, [("4/20/2026", "OLD", D("1.00")), *CHECKING_ORACLE]) == 0


def test_verify_empty_window_exit2(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    j = good_json(env, monkeypatch)
    assert verify(env, j, [("6/20/2026", "LATER", D("1.00"))]) == 2


def _acct(rows: list[tuple[str, str, D]]) -> dict[str, Any]:
    tx = [
        {
            "index": i,
            "date": d,
            "amount": f"{abs(a):.2f}",
            "direction": "debit" if a < 0 else "credit",
            "description": n,
        }
        for i, (d, n, a) in enumerate(rows)
    ]
    return {
        "period": {"start": "2026-05-01", "end": "2026-05-31"},
        "transactions": tx,
        "account": {"account_key": "checking", "number_last4": "0001", "kind": "deposit"},
    }


def _o(rows: list[tuple[str, str, D]]) -> Any:
    return read_csv(oracle_csv([(f"{int(d[5:7])}/{int(d[8:])}/2026", n, a) for d, n, a in rows]))


def test_duplicates_names_decide() -> None:
    ours = [
        ("2026-05-02", "ALPHA", D("-5.00")),
        ("2026-05-02", "BRAVO", D("-5.00")),
        ("2026-05-09", "C", D("1.00")),
    ]
    rep = compare_report(_acct(ours), _o(list(reversed(ours))))
    assert not rep.failures and not rep.advisory and rep.paired == 3


def test_duplicates_triple_with_unpairable_count_exit2() -> None:
    ours = [("2026-05-02", "A", D("-5.00"))] * 2 + [("2026-05-09", "C", D("1.00"))]
    oracle = [("2026-05-02", "A", D("-5.00"))] * 3 + [("2026-05-09", "C", D("1.00"))]
    assert compare_report(_acct(ours), _o(oracle)).failures


def test_duplicates_containment_needs_full_matching() -> None:
    """Oracle 'ALPHA' is contained in both of ours; a greedy pass can strand 'ALPHA BRAVO'."""
    ours = [
        ("2026-05-02", "ALPHA BRAVO", D("-5.00")),
        ("2026-05-02", "ALPHA", D("-5.00")),
        ("2026-05-09", "C", D("1.00")),
    ]
    oracle = [
        ("2026-05-02", "ALPHA", D("-5.00")),
        ("2026-05-02", "ALPHA BRAVO", D("-5.00")),
        ("2026-05-09", "C", D("1.00")),
    ]
    rep = compare_report(_acct(ours), _o(oracle))
    assert not rep.failures


# --- check 6: export


def test_export_cards_skips_loan_fitids_unique(
    env: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any
) -> None:
    j = good_json(env, monkeypatch)
    capsys.readouterr()
    assert cli.main(["export", "--ofx", str(j), "-o", str(env / "o.ofx")]) == 0
    err = capsys.readouterr().err
    assert "skipped card" not in err and "skipped loan" in err
    text = (env / "o.ofx").read_text()
    ids = re.findall(r"<FITID>([^<\s]+)", text)
    assert len(ids) >= 4 and len(set(ids)) == len(ids)
    assert text.count("<STMTRS>") == 2 and text.count("<CCSTMTRS>") == 1
    from ofxtools.Parser import OFXTree

    t = OFXTree()
    t.parse(str(env / "o.ofx"))
    assert len(t.convert().statements) == 3


def test_export_refuses_unreconciled_json(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    j = good_json(env, monkeypatch)
    doc = json.loads(j.read_text())
    doc["accounts"][1]["transactions"][0]["amount"] = "201.00"
    j.write_text(json.dumps(doc))
    assert cli.main(["validate", str(j)]) == 2
    assert cli.main(["export", "--ofx", str(j), "-o", str(env / "o.ofx")]) != 0


# --- check 7: schema dispatch


def test_schema_unknown_version_exit3(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    j = good_json(env, monkeypatch)
    doc = json.loads(j.read_text())
    for v in ("1.2.0", "2.0.0", "1.1", ""):
        doc["schema_version"] = v
        j.write_text(json.dumps(doc))
        assert cli.main(["validate", str(j)]) == 3, v


def test_schema_110_doc_relabelled_100_rejected(env: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    j = good_json(env, monkeypatch)
    doc = json.loads(j.read_text())
    doc["schema_version"] = "1.0.0"  # 1.0.0 has no afcu layout / transaction_date
    j.write_text(json.dumps(doc))
    assert cli.main(["validate", str(j)]) != 0


def test_schema_100_chase_still_validates(tmp_path: Path) -> None:
    from tests.contract_synth import chase_statement

    doc = json.loads(dumps(build_document(chase_statement(), source_sha256="0" * 64, pages=2)))
    doc["schema_version"] = "1.0.0"
    for a in doc["accounts"]:
        for t in a["transactions"]:
            t.pop("transaction_date", None)
    (tmp_path / "c.json").write_text(json.dumps(doc))
    assert cli.main(["validate", str(tmp_path / "c.json")]) == 0


# --- check 8: privacy (synthetic)


def test_failure_messages_carry_no_values(
    env: Path, monkeypatch: pytest.MonkeyPatch, capsys: Any
) -> None:
    secrets = ["ALPHA", "BRAVO", "12.34", "999.99", "1,000.00", "FAKE MEMBER", "NOWHERE"]
    blocks = default_blocks()
    blk(blocks, "Fake Checking").summary_ending = D("999.99")
    run_extract(env, monkeypatch, build(blocks))
    blocks = default_blocks()
    blk(blocks, "Fake Checking").rows[1].d1 = "13/40"
    run_extract(env, monkeypatch, build(blocks))
    j = good_json(env, monkeypatch)
    verify(env, j, CHECKING_ORACLE[:1] + CHECKING_ORACLE[2:])
    cap = capsys.readouterr()
    for s in secrets:
        assert s not in cap.out + cap.err, s


def test_missing_pdf_clean_exit(tmp_path: Path) -> None:
    r = subprocess.run(
        [sys.executable, "-m", "bankstmt.cli", "extract", str(tmp_path / "nope.pdf")],
        capture_output=True,
        text=True,
        cwd=tmp_path,
    )
    assert "Traceback" not in r.stderr
    assert r.returncode == 1
