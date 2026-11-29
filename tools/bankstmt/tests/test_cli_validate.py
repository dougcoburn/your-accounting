"""``bankstmt validate`` on synthetic PDFs (DS fixtures rendered with reportlab)."""

from __future__ import annotations

import re
from pathlib import Path

import pytest

from bankstmt.cli import main
from bankstmt.exitcodes import EXIT_OK, EXIT_RECONCILIATION_FAILED, EXIT_UNSUPPORTED
from tests.chase_synth import FIXTURES, acct_of, mutate, to_pdf

_WARN = "warning: layout chase.business_checking is verified on fewer than 3 statements\n"


def _errs(err: str) -> str:
    """stderr minus the expected unverified-layout warning (spec section 8)."""
    return err.replace(_WARN, "")


@pytest.mark.parametrize("name", ["basic", "page_break", "dec_jan", "two_dates"])
def test_validate_ok(name: str, tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    pdf = to_pdf(FIXTURES[name](), tmp_path / f"{name}.pdf")
    assert main(["validate", str(pdf)]) == EXIT_OK
    assert capsys.readouterr().err == _WARN


def test_validate_mismatch_exits_2(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    stmt = FIXTURES["basic"]()
    bad = mutate(stmt, "alter_amount", section=0, row=0)
    assert main(["validate", str(to_pdf(bad, tmp_path / "bad.pdf"))]) == EXIT_RECONCILIATION_FAILED
    err = _errs(capsys.readouterr().err)
    assert err
    for line in err.splitlines():
        assert re.fullmatch(r"error: reconciliation failed: [a-z_]+ at index \d+", line)
    for r in acct_of(bad).transactions:
        assert f"{r.amount:,.2f}" not in err and r.description not in err


def test_validate_debug_names_layout(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    pdf = to_pdf(FIXTURES["basic"](), tmp_path / "b.pdf")
    assert main(["--debug", "validate", str(pdf)]) == EXIT_OK
    assert "layout: chase.business_checking" in capsys.readouterr().err


def test_validate_parse_error_exits_3(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    from reportlab.pdfgen import canvas

    path = tmp_path / "broken.pdf"
    c = canvas.Canvas(str(path), invariant=1)
    for i, t in enumerate(
        ["JPMorgan Chase Bank", "CHECKING SUMMARY", "*start*deposits and additions"]
    ):
        c.drawString(72, 720 - 14 * i, t)
    c.save()
    assert main(["validate", str(path)]) == EXIT_UNSUPPORTED
    err = _errs(capsys.readouterr().err)
    assert err.startswith("error: ") and "JPMorgan" not in err


def test_validate_json_bad_shape_exits_3(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    doc = tmp_path / "statement.json"
    doc.write_text("{}")
    assert main(["validate", str(doc)]) == EXIT_UNSUPPORTED
    assert "schema: " in capsys.readouterr().err


def test_debug_does_not_enable_pdfminer_logging(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    import logging

    pdf = to_pdf(FIXTURES["basic"](), tmp_path / "s.pdf")
    main(["--debug", "validate", str(pdf)])
    for name in ("pdfminer", "pdfplumber", "ofxtools"):
        lg = logging.getLogger(name)
        assert lg.getEffectiveLevel() >= logging.WARNING and not lg.propagate
    err = capsys.readouterr().err
    assert "%PDF" not in err and "stream" not in err.lower()


_QFX = """OFXHEADER:100
DATA:OFXSGML
VERSION:102
SECURITY:NONE
ENCODING:USASCII
CHARSET:1252
COMPRESSION:NONE
OLDFILEUID:NONE
NEWFILEUID:NONE

<OFX><SIGNONMSGSRSV1><SONRS><STATUS><CODE>0<SEVERITY>INFO</STATUS>
<DTSERVER>20260930120000<LANGUAGE>ENG<INTU.BID>00000</SONRS></SIGNONMSGSRSV1>
<BANKMSGSRSV1><STMTTRNRS><TRNUID>0<STATUS><CODE>0<SEVERITY>INFO</STATUS>
<STMTRS><CURDEF>USD<BANKACCTFROM><BANKID>000000000<ACCTID>000000009999<ACCTTYPE>CHECKING
</BANKACCTFROM><BANKTRANLIST><DTSTART>20260901<DTEND>20260930
<STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20260910120000<TRNAMT>-1.00<FITID>1<NAME>Synthetic
</STMTTRN></BANKTRANLIST><LEDGERBAL><BALAMT>0.00<DTASOF>20260930120000</LEDGERBAL>
</STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>
"""


def test_oracle_private_tag_warning_scoped(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    import warnings

    from bankstmt.verify import read_ofx

    q = tmp_path / "o.qfx"
    q.write_text(_QFX)
    before = list(warnings.filters)
    with warnings.catch_warnings(record=True) as seen:
        warnings.simplefilter("always")
        inner = list(warnings.filters)
        o = read_ofx(q)
        assert list(warnings.filters) == inner  # nothing leaked out of the parse
    assert not [w for w in seen if "PrivateTag" in type(w.message).__name__]
    assert list(warnings.filters) == before
    assert len(o.rows) == 1 and o.accounts_last4 == ("9999",)
    assert "PrivateTagWarning" not in capsys.readouterr().err


def test_oracle_private_tag_warning_would_fire_unscoped(tmp_path: Path) -> None:
    """Guards the test above: the synthetic file really carries a private tag."""
    import warnings

    from ofxtools.Parser import OFXTree

    q = tmp_path / "o.qfx"
    q.write_text(_QFX)
    with warnings.catch_warnings(record=True) as seen:
        warnings.simplefilter("always")
        t = OFXTree()
        t.parse(str(q))
        t.convert()
    assert any("PrivateTag" in type(w.message).__name__ for w in seen)
