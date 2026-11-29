"""Synthetic tests: Chase checking CSV oracle and the Chase card QFX (1.02 SGML) oracle."""

from __future__ import annotations

from datetime import date
from decimal import Decimal
from pathlib import Path
from typing import Any

import pytest

from bankstmt.cli import main
from bankstmt.output import dumps
from bankstmt.parsers import chase_card
from bankstmt.verify import (
    CARD_POST_LAG_DAYS,
    LEDGER_NOT_COMPARABLE,
    Oracle,
    OracleError,
    OracleRow,
    card_match,
    compare_report,
    is_card_qfx,
    read_csv,
    read_ofx,
)
from tests.card_synth import Card, lines
from tests.contract_synth import chase_statement, doc_of

HEADER = "Details,Posting Date,Description,Amount,Type,Balance,Check or Slip #\n"


def _csv(rows: list[tuple[str, str, str, str, str]], trailing: bool = True) -> str:
    """rows: (details, mm/dd/yyyy, description, signed amount, balance), newest first."""
    tail = "," if trailing else ""
    return HEADER + "".join(
        f"{d},{day},{desc},{amt},FAKE_TYPE,{bal},{tail}\n" for d, day, desc, amt, bal in rows
    )


# chase_statement(): business checking 2026-05, begin 7500.00. Newest first with balances.
GOOD = [
    ("DEBIT", "05/28/2026", "Monthly Service Fee", "-15.00", "10303.05"),
    ("CREDIT", "05/20/2026", "Deposit", "2000.00", "10318.05"),
    ("DEBIT", "05/12/2026", "Short One Wrap", "-20.00", "8318.05"),
    ("CREDIT", "05/09/2026", "Orig CO Name:Fake Payments Inc", "430.15", "8338.05"),
    ("DEBIT", "05/07/2026", "Orig CO Name:Acme Test Supply", "-842.10", "7907.90"),
    ("CREDIT", "05/02/2026", "Remote Online Deposit", "1250.00", "8750.00"),
]


def _files(tmp: Path, text: str) -> tuple[Path, Path]:
    j = tmp / "b.json"
    j.write_text(dumps(doc_of(chase_statement())), "utf-8")
    o = tmp / "o.csv"
    o.write_text(text, "utf-8")
    return j, o


def test_chase_csv_detected_by_header_with_trailing_field() -> None:
    o = read_csv(_csv(GOOD))
    assert o.oracle_format == "chase_checking_csv" and len(o.rows) == 6
    assert o.rows[0].amount == Decimal("-15.00") and not o.containment
    assert o.balance_checked and o.balance_breaks == ()


def test_chase_csv_without_trailing_field_also_reads() -> None:
    assert len(read_csv(_csv(GOOD, trailing=False)).rows) == 6


def test_chase_csv_verify_ok(tmp_path: Path, capsys: Any) -> None:
    j, o = _files(tmp_path, _csv(GOOD))
    assert main(["verify", str(j), "--oracle", str(o)]) == 0
    out = capsys.readouterr().out
    assert "paired 6" in out and "running balance checked; breaks 0" in out


def test_chase_csv_name_mismatch_unique_is_advisory(tmp_path: Path, capsys: Any) -> None:
    rows = list(GOOD)
    rows[1] = ("CREDIT", "05/20/2026", "Something Else", "2000.00", "10318.05")
    j, o = _files(tmp_path, _csv(rows))
    assert main(["verify", str(j), "--oracle", str(o)]) == 0
    assert "advisory name mismatches 1" in capsys.readouterr().out


def test_chase_csv_balance_break_exits_2(tmp_path: Path, capsys: Any) -> None:
    rows = list(GOOD)
    rows[2] = ("DEBIT", "05/12/2026", "Short One Wrap", "-20.00", "8318.06")
    j, o = _files(tmp_path, _csv(rows))
    assert main(["verify", str(j), "--oracle", str(o)]) == 2
    assert "running balance break at row" in capsys.readouterr().err


@pytest.mark.parametrize(
    "bad",
    [
        "DEBIT,05/28/2026,X,-15.00,FAKE_TYPE,1.00,,,extra\n",  # too many fields
        "DEBIT,05/28/2026,X,-15.00\n",  # too few
        "DEBIT,13/45/2026,X,-15.00,FAKE_TYPE,1.00,,\n",  # date
        "DEBIT,05/28/2026,X,abc,FAKE_TYPE,1.00,,\n",  # amount
    ],
)
def test_chase_csv_malformed_row_exits_3_by_index(bad: str, tmp_path: Path, capsys: Any) -> None:
    text = _csv(GOOD[:2]) + bad
    with pytest.raises(OracleError, match=r"row 2:"):
        read_csv(text)
    j, o = _files(tmp_path, text)
    assert main(["verify", str(j), "--oracle", str(o)]) == 3
    err = capsys.readouterr().err
    assert "row 2" in err and "X," not in err


def _acct(rows: list[tuple[str, str, str, str]]) -> dict[str, Any]:
    return {
        "account": {"account_key": "fake-0000", "kind": "deposit"},
        "period": {"start": "2026-05-01", "end": "2026-05-31"},
        "transactions": [
            {"index": i, "date": d, "amount": a, "direction": dr, "description": desc}
            for i, (d, a, dr, desc) in enumerate(rows)
        ],
    }


def test_chase_csv_ties_broken_by_name() -> None:
    o = read_csv(
        _csv(
            [
                ("DEBIT", "05/10/2026", "Beta Shop", "-5.00", "90.00"),
                ("DEBIT", "05/10/2026", "Alpha Shop", "-5.00", "95.00"),
            ]
        )
    )
    a = _acct(
        [
            ("2026-05-10", "5.00", "debit", "Alpha Shop 123"),
            ("2026-05-10", "5.00", "debit", "Beta Shop 456"),
        ]
    )
    rep = compare_report(a, o)
    assert rep.failures == () and rep.paired == 2 and rep.advisory == ()


def test_chase_csv_tie_unpairable_by_name_fails() -> None:
    o = read_csv(
        _csv(
            [
                ("DEBIT", "05/10/2026", "Gamma", "-5.00", "90.00"),
                ("DEBIT", "05/10/2026", "Alpha Shop", "-5.00", "95.00"),
            ]
        )
    )
    a = _acct(
        [
            ("2026-05-10", "5.00", "debit", "Alpha Shop"),
            ("2026-05-10", "5.00", "debit", "Beta Shop"),
        ]
    )
    rep = compare_report(a, o)
    assert any("unpaired" in f for f in rep.failures)


def test_chase_csv_window_narrows_coverage() -> None:
    o = read_csv(_csv([("DEBIT", "05/20/2026", "Alpha", "-5.00", "95.00")]))
    a = _acct([("2026-05-02", "1.00", "debit", "Early"), ("2026-05-20", "5.00", "debit", "Alpha")])
    rep = compare_report(a, o)
    assert rep.failures == () and rep.covered == 1 and rep.not_covered == 1
    assert not o.balance_checked  # one row: no chain to check


# ---------------------------------------------------------------- Chase card QFX (1.02 SGML)


def _qfx(rows: list[tuple[str, str, str]], asof: str = "20270110") -> str:
    """rows: (TRNTYPE, YYYYMMDD DTPOSTED, signed TRNAMT). Fake account, fake names."""
    trn = "".join(
        f"<STMTTRN><TRNTYPE>{t}<DTPOSTED>{d}120000[0:GMT]<TRNAMT>{a}"
        f"<FITID>FAKE{i}<NAME>FAKE NAME {i}</STMTTRN>\n"
        for i, (t, d, a) in enumerate(rows)
    )
    return (
        "OFXHEADER:100\nDATA:OFXSGML\nVERSION:102\nSECURITY:NONE\nENCODING:USASCII\n"
        "CHARSET:1252\nCOMPRESSION:NONE\nOLDFILEUID:NONE\nNEWFILEUID:NONE\n\n"
        "<OFX><SIGNONMSGSRSV1><SONRS><STATUS><CODE>0<SEVERITY>INFO</STATUS>"
        "<DTSERVER>20270110120000[0:GMT]<LANGUAGE>ENG</SONRS></SIGNONMSGSRSV1>"
        "<CREDITCARDMSGSRSV1><CCSTMTTRNRS><TRNUID>1<STATUS><CODE>0<SEVERITY>INFO</STATUS>"
        "<CCSTMTRS><CURDEF>USD<CCACCTFROM><ACCTID>9999</CCACCTFROM>"
        "<BANKTRANLIST><DTSTART>20261115120000[0:GMT]<DTEND>20261214120000[0:GMT]\n"
        f"{trn}</BANKTRANLIST>"
        f"<LEDGERBAL><BALAMT>-55.50<DTASOF>{asof}120000[0:GMT]</LEDGERBAL>"
        f"<AVAILBAL><BALAMT>100.00<DTASOF>{asof}120000[0:GMT]</AVAILBAL>"
        "</CCSTMTRS></CCSTMTTRNRS></CREDITCARDMSGSRSV1></OFX>\n"
    )


def test_card_qfx_102_sgml_reads(tmp_path: Path) -> None:
    q = tmp_path / "c.qfx"
    q.write_text(_qfx([("DEBIT", "20261117", "-50.00"), ("CREDIT", "20261201", "25.00")]))
    o = read_ofx(q)
    assert o.oracle_format == "ofx" and o.accounts_last4 == ("9999",)
    assert [r.amount for r in o.rows] == [Decimal("-50.00"), Decimal("25.00")]


def _card_json(tmp: Path) -> Path:
    j = tmp / "c.json"
    j.write_text(dumps(doc_of(chase_card.parse_lines(lines(Card())))), "utf-8")
    return j


# Card(): 11-16 debit 50.00, 11-20 credit 100.00, 12-01 debit 5.50; period end 12-14;
# ending balance 55.50 (our OFX LEDGERBAL = -55.50).
CARD_OK = [
    ("DEBIT", "20261117", "-50.00"),
    ("CREDIT", "20261120", "100.00"),
    ("DEBIT", "20261203", "-5.50"),
]


def _run_card(tmp: Path, rows: list[tuple[str, str, str]], asof: str = "20270110") -> int:
    q = tmp / "c.qfx"
    q.write_text(_qfx(rows, asof))
    return main(["verify", str(_card_json(tmp)), "--oracle", str(q)])


def test_card_qfx_verify_ok_with_histogram(tmp_path: Path, capsys: Any) -> None:
    assert _run_card(tmp_path, CARD_OK) == 0
    out = capsys.readouterr().out
    assert "covered 3, not covered 0, paired 3" in out
    assert "offsets (days:count) +0:1, +1:1, +2:1" in out
    assert LEDGER_NOT_COMPARABLE in out


@pytest.mark.parametrize(("posted", "rc"), [("20261116", 0), ("20261121", 0), ("20261122", 2)])
def test_card_lag_boundaries_0_5_6(posted: str, rc: int, tmp_path: Path) -> None:
    assert CARD_POST_LAG_DAYS == 5
    rows = [("DEBIT", posted, "-50.00"), *CARD_OK[1:]]
    assert _run_card(tmp_path, rows) == rc


def test_card_unused_qfx_row_exits_2(tmp_path: Path, capsys: Any) -> None:
    assert _run_card(tmp_path, [*CARD_OK, ("DEBIT", "20261210", "-9.99")]) == 2
    assert "unpaired oracle row 3" in capsys.readouterr().err


def test_card_ledger_comparable_match_and_mismatch(tmp_path: Path, capsys: Any) -> None:
    assert _run_card(tmp_path, CARD_OK, asof="20261214") == 0
    assert "ledger balance comparable: match" in capsys.readouterr().out
    text = _qfx(CARD_OK, "20261214").replace("<BALAMT>-55.50", "<BALAMT>-55.51")
    q = tmp_path / "c.qfx"
    q.write_text(text)
    assert main(["verify", str(_card_json(tmp_path)), "--oracle", str(q)]) == 2
    assert "ledger balance mismatch" in capsys.readouterr().err


def test_card_with_csv_oracle_and_afcu_card_still_refused() -> None:
    o = Oracle((), (), oracle_format="ofx")
    card = {"account": {"kind": "card"}}
    assert is_card_qfx(card, o, "chase.credit_card")
    assert not is_card_qfx(card, o, "afcu.combined")
    assert not is_card_qfx(card, Oracle((), (), oracle_format="generic"), "chase.credit_card")


def _cacct(rows: list[tuple[str, str, str]]) -> dict[str, Any]:
    a = _acct([(d, amt, "debit", desc) for d, amt, desc in rows])
    a["account"] = {"account_key": "9999", "number_last4": "9999", "kind": "card"}
    a["period"] = {"start": "2026-11-15", "end": "2026-12-14"}
    a["summary"] = {"ending_balance": "0.00"}
    return a


def _qo(rows: list[tuple[str, str, str, str]]) -> Oracle:
    """rows: (YYYY-MM-DD posted, signed amount, name, fitid)."""
    return Oracle(
        tuple(OracleRow(date.fromisoformat(d), Decimal(a), n, f) for d, a, n, f in rows),
        ("9999",),
        oracle_format="ofx",
        qfx_range=(date(2026, 11, 15), date(2026, 12, 14)),
    )


def _pairs(a: dict[str, Any], o: Oracle) -> dict[int, int]:
    ours = [
        (t["index"], date.fromisoformat(t["date"]), -Decimal(t["amount"]), t["description"])
        for t in a["transactions"]
    ]
    return card_match(ours, list(enumerate(o.rows)))


def test_card_tie_broken_by_name_then_offset_then_fitid() -> None:
    a = _cacct([("2026-11-20", "5.00", "Alpha Shop"), ("2026-11-20", "5.00", "Beta Shop")])
    by_name = _qo(
        [("2026-11-21", "-5.00", "Beta Shop", "A"), ("2026-11-21", "-5.00", "Alpha", "B")]
    )
    assert _pairs(a, by_name) == {0: 1, 1: 0}
    a1 = _cacct([("2026-11-20", "5.00", "Zed")])
    by_off = _qo([("2026-11-23", "-5.00", "X", "A"), ("2026-11-21", "-5.00", "X", "B")])
    assert _pairs(a1, by_off) == {0: 1}
    by_fitid = _qo([("2026-11-21", "-5.00", "X", "B2"), ("2026-11-21", "-5.00", "X", "B1")])
    assert _pairs(a1, by_fitid) == {0: 1}


def test_card_matching_beats_naive_greedy() -> None:
    """Row 0 (11-15) ranks QFX 11-20 first (name prefix match, offset 5) over QFX 11-15
    (offset 0); row 1 (11-20) can reach only QFX 11-20. Naive greedy in date order gives
    row 0 the 11-20 and strands row 1; augmenting re-routes row 0 to 11-15."""
    a = _cacct([("2026-11-15", "5.00", "Shop A"), ("2026-11-20", "5.00", "Other")])
    o = _qo([("2026-11-20", "-5.00", "Shop", "1"), ("2026-11-15", "-5.00", "Nope", "2")])
    m = _pairs(a, o)
    assert m == {0: 1, 1: 0}  # complete; greedy would leave row 1 unpaired
    rep = compare_report(a, o, "chase.credit_card")
    # Complete pairing, but both pairs came from ties and fail the name rule: exit 2.
    assert rep.paired == 2 and not any("unpaired" in f for f in rep.failures)
    assert sum("name mismatch in tie" in f for f in rep.failures) == 2


def test_card_tie_chosen_name_fails_exits_2() -> None:
    a = _cacct([("2026-11-20", "5.00", "Zed")])
    o = _qo([("2026-11-21", "-5.00", "X", "A"), ("2026-11-22", "-5.00", "Y", "B")])
    rep = compare_report(a, o, "chase.credit_card")
    assert set(rep.failures) == {
        "name mismatch in tie: oracle row 0 vs transaction 0",
        "unpaired oracle row 1",
    }


def test_card_tie_resolved_by_name_passes() -> None:
    a = _cacct([("2026-11-20", "5.00", "Alpha Shop"), ("2026-11-20", "5.00", "Beta Shop")])
    o = _qo([("2026-11-21", "-5.00", "Beta Shop", "A"), ("2026-11-22", "-5.00", "Alpha", "B")])
    rep = compare_report(a, o, "chase.credit_card")
    assert rep.failures == () and rep.paired == 2 and rep.advisory == ()


def test_card_unique_name_mismatch_is_advisory(tmp_path: Path, capsys: Any) -> None:
    # CARD_OK names are "FAKE NAME i", ours "FAKE STORE ..." / "FAKE PAYMENT ...":
    # every pair is unique on both sides, so all 3 mismatches are advisory, exit 0.
    assert _run_card(tmp_path, CARD_OK) == 0
    assert "advisory name mismatches 3" in capsys.readouterr().out


def test_card_coverage_edge() -> None:
    # 11-10 + 5 = 11-15 = DTSTART: covered; 11-09: not covered; 12-14 = DTEND covered.
    a = _cacct(
        [("2026-11-10", "1.00", "E"), ("2026-11-09", "2.00", "F"), ("2026-12-14", "3.00", "G")]
    )
    o = _qo([("2026-11-15", "-1.00", "E", "1"), ("2026-12-14", "-3.00", "G", "2")])
    rep = compare_report(a, o, "chase.credit_card")
    assert (rep.covered, rep.not_covered, rep.paired, rep.failures) == (2, 1, 2, ())
    late = _cacct([("2026-12-15", "3.00", "G")])
    assert compare_report(late, o, "chase.credit_card").covered == 0
