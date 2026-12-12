"""bankstmt command-line interface (docs/spec.md section 8)."""

from __future__ import annotations

import argparse
import hashlib
import json
import logging
import sys
from collections.abc import Sequence
from pathlib import Path
from typing import Any

from bankstmt.accounts import (
    AccountsFileError,
    UnmappedHeadingError,
    bank_ids,
    load_accounts,
)
from bankstmt.detect import (
    AFCU_COMBINED,
    CHASE_BUSINESS_CHECKING,
    CHASE_CONSUMER_CHECKING,
    CHASE_CREDIT_CARD,
    UnsupportedLayoutError,
    detect_layout,
)
from bankstmt.exitcodes import EXIT_OK, EXIT_RECONCILIATION_FAILED, EXIT_UNSUPPORTED
from bankstmt.io import atomic_write, ensure_output_dir
from bankstmt.model import Statement
from bankstmt.ofx import MissingBankIdError, to_ofx
from bankstmt.output import (
    FIXED_SUMMARY_KEYS,
    accepted_layout,
    build_document,
    dumps,
    load_statement,
    summary_vocab,
)
from bankstmt.parsers import afcu, chase_card, chase_consumer, registry
from bankstmt.parsers.afcu_tokens import within_card_lag
from bankstmt.parsers.chase_business import ParseError, parse_lines
from bankstmt.parsers.common import mdy
from bankstmt.pdf import require_text_layer
from bankstmt.reconcile import LOAN_PATH_VERIFIED, ReconciliationError, reconcile_exit_code
from bankstmt.schema import schema_errors
from bankstmt.verified import is_verified
from bankstmt.verify import OracleError, compare_report, is_card_qfx, read_oracle
from bankstmt.words import Line, extract_lines

EXIT_USAGE = 1
log = logging.getLogger("bankstmt")

# Third-party loggers that can echo raw PDF content at DEBUG; never let them through.
QUIET_LOGGERS = ("pdfminer", "pdfplumber", "ofxtools")


def quiet_third_party_loggers() -> None:
    for name in QUIET_LOGGERS:
        lg = logging.getLogger(name)
        lg.setLevel(logging.WARNING)
        lg.propagate = False


__all__ = [
    "EXIT_OK",
    "EXIT_RECONCILIATION_FAILED",
    "EXIT_UNSUPPORTED",
    "EXIT_USAGE",
    "build_parser",
    "main",
]


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="bankstmt", description="Bank statement extractor")
    parser.add_argument("--debug", action="store_true", help="verbose diagnostics")
    sub = parser.add_subparsers(dest="command", required=True)

    p_extract = sub.add_parser("extract", help="extract a statement PDF to JSON (local/out/)")
    p_extract.add_argument("pdf")
    p_extract.add_argument("-o", "--output", default=None)

    p_validate = sub.add_parser(
        "validate", help="PDF: extract + reconcile in memory; JSON: schema + reconcile"
    )
    p_validate.add_argument("pdf", help="statement PDF, or a bank-statement JSON document")

    p_export = sub.add_parser("export", help="export canonical JSON to another format")
    p_export.add_argument("json")
    p_export.add_argument("--ofx", action="store_true", help="write OFX")
    p_export.add_argument("-o", "--output", default=None)

    p_verify = sub.add_parser("verify", help="cross-check extracted JSON against a bank export")
    p_verify.add_argument("json")
    p_verify.add_argument("--oracle", metavar="FILE", required=True, help=".csv, .qfx or .ofx")
    p_verify.add_argument("--account", metavar="NAME", default=None, help="account_key or product")
    return parser


def _err(msg: str) -> None:
    print(f"error: {msg}", file=sys.stderr)


def _note_printed_dates(lines: Sequence[Line]) -> None:
    """``note: printed dates A..B``: earliest and latest full date on page 1, so a
    refused file can be placed in time (dates only, never row text or amounts)."""
    days = sorted(
        d for ln in lines if ln.page == 0 for w in ln.words if (d := mdy(w.text)) is not None
    )
    if days:
        print(f"note: printed dates {days[0].isoformat()}..{days[-1].isoformat()}", file=sys.stderr)


def _not_implemented(command: str) -> int:
    _err(f"{command}: not implemented")
    return EXIT_UNSUPPORTED


def _default_out(src: str, suffix: str) -> Path:
    return ensure_output_dir() / (Path(src).stem + suffix)


def _parse_pdf(pdf: str, debug: bool) -> Statement | int:
    """Detect + parse; an int is the exit code (messages carry no statement text)."""
    require_text_layer(pdf)
    lines = extract_lines(pdf)
    try:
        try:
            layout = detect_layout(lines)
        except UnsupportedLayoutError as exc:
            if exc.matches:
                raise
            # Card headings print with doubled glyphs: retry on de-duplicated chars,
            # accepting only the card layout (checking layouts never read these lines).
            deduped = extract_lines(pdf, dedupe=True)
            if detect_layout(deduped) != CHASE_CREDIT_CARD:
                raise
            layout = CHASE_CREDIT_CARD
        if layout == CHASE_CREDIT_CARD:
            lines = extract_lines(pdf, dedupe=True)  # spec 4: dedupe is card-only
        elif layout in registry.BY_LAYOUT and registry.BY_LAYOUT[layout].DEDUPE:
            lines = extract_lines(pdf, dedupe=True)
    except UnsupportedLayoutError as exc:
        _err(str(exc))
        _note_printed_dates(lines)
        return EXIT_UNSUPPORTED
    if debug:
        print(f"layout: {layout}", file=sys.stderr)
    parsers = {
        CHASE_BUSINESS_CHECKING: parse_lines,
        CHASE_CONSUMER_CHECKING: chase_consumer.parse_lines,
        AFCU_COMBINED: afcu.parse_lines,
        CHASE_CREDIT_CARD: chase_card.parse_lines,
        **{lid: m.parse_lines for lid, m in registry.BY_LAYOUT.items()},
    }
    if layout not in parsers:
        return _not_implemented(f"layout {layout}")
    if not is_verified(layout):  # spec: fewer than 3 real months reconciled
        print(f"warning: layout {layout} is verified on fewer than 3 statements", file=sys.stderr)
    try:
        stmt: Statement = parsers[layout](lines)
    except (ParseError, UnmappedHeadingError, AccountsFileError) as exc:
        _err(str(exc))  # section/line index, or a heading name: never row text or amounts
        _note_printed_dates(lines)
        return EXIT_UNSUPPORTED
    except ReconciliationError as exc:  # parse-time cross-checks (check + index only)
        for f in exc.failures:
            _err(str(f))
        return EXIT_RECONCILIATION_FAILED
    except Exception as exc:  # safety net: never a traceback with statement text
        _err(f"parse: internal error ({type(exc).__name__})")
        _note_printed_dates(lines)
        return EXIT_UNSUPPORTED
    if not LOAN_PATH_VERIFIED and any(a.account.kind == "loan" for a in stmt.accounts):
        print("warning: loan path is unverified (synthetic tests only)", file=sys.stderr)
    provisional = sorted(
        {s.name for a in stmt.accounts for s in a.sections} & chase_card.CARD_PROVISIONAL_SECTIONS
    )
    if stmt.layout == CHASE_CREDIT_CARD and provisional:
        names = ", ".join(provisional)
        print(
            f"warning: card sections are unverified (synthetic tests only): {names}",
            file=sys.stderr,
        )
    return stmt


def _extract(pdf: str, output: str | None, debug: bool) -> int:
    stmt = _parse_pdf(pdf, debug)
    if isinstance(stmt, int):
        return stmt
    code = reconcile_exit_code(stmt)
    if code != EXIT_OK:  # never write an unreconciled document
        return code
    import pdfplumber

    with pdfplumber.open(pdf) as doc:
        pages = len(doc.pages)
    sha = hashlib.sha256(Path(pdf).read_bytes()).hexdigest()
    text = dumps(build_document(stmt, source_sha256=sha, pages=pages))
    atomic_write(Path(output) if output else _default_out(pdf, ".json"), text)
    log.info("extract: wrote %s, %d account(s)", stmt.layout, len(stmt.accounts))
    return EXIT_OK


def _read_json(src: str) -> Any:
    try:
        return json.loads(Path(src).read_text("utf-8"))
    except (OSError, ValueError) as exc:
        _err(f"cannot read JSON: {type(exc).__name__}")
        return None


def _load_valid_json(src: str) -> tuple[Any, Statement] | int:
    """Read + schema-check + real-value-check a JSON document; an int is the exit code.

    Shared by ``validate X.json``, ``export`` and ``verify``. Messages carry only
    JSON pointers and rule names, never values.
    """
    doc = _read_json(src)
    if doc is None:
        return EXIT_USAGE
    errors = schema_errors(doc)
    for e in errors:  # JSON pointer + keyword only, never values
        _err(f"schema: {e}")
    if errors:
        return EXIT_UNSUPPORTED
    if not accepted_layout(doc["layout"]):
        _err("schema: unsupported layout at /layout")
        return EXIT_UNSUPPORTED
    vocab = summary_vocab(doc["layout"])
    for ai, a in enumerate(doc["accounts"]):  # closed per-layout vocabulary (any value)
        for key in a["summary"]:
            if key not in vocab and key not in FIXED_SUMMARY_KEYS:
                _err(f"schema: summary key not in layout vocabulary at /accounts/{ai}/summary")
                return EXIT_UNSUPPORTED
    try:
        stmt = load_statement(doc)
    except (ValueError, ArithmeticError, KeyError, TypeError) as exc:  # e.g. 2027-02-29
        _err(f"schema: invalid value ({type(exc).__name__})")
        return EXIT_UNSUPPORTED
    if _check_date_windows(stmt) != EXIT_OK:
        return EXIT_UNSUPPORTED
    return doc, stmt


def _check_date_windows(stmt: Statement) -> int:
    """Every row ``date`` inside its account's allowed window; 3 otherwise (paths only).

    deposit/loan: the account period, inclusive. card: [start - CARD_DATE_LAG_DAYS, end]
    inclusive via the shared ``within_card_lag``. Only ``date`` is checked:
    ``transaction_date`` and ``description_date`` keep their own layout rules.
    """
    bad = False
    for ai, a in enumerate(stmt.accounts):
        start, end = a.period.start, a.period.end
        for ti, t in enumerate(a.transactions):
            if a.account.kind == "card":
                ok = within_card_lag(t.date, start) and t.date <= end
            else:
                ok = start <= t.date <= end
            if not ok:
                _err(
                    f"schema: date outside allowed window at /accounts/{ai}/transactions/{ti}/date"
                )
                bad = True
    return EXIT_UNSUPPORTED if bad else EXIT_OK


def _diff_paths(a: Any, b: Any, path: str) -> list[str]:
    """JSON pointers where ``a`` and ``b`` differ (paths only, never values)."""
    if isinstance(a, dict) and isinstance(b, dict):
        out: list[str] = []
        for k in sorted(set(a) | set(b)):
            out += _diff_paths(a.get(k), b.get(k), f"{path}/{k}")
        return out
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        return [
            p
            for i, (x, y) in enumerate(zip(a, b, strict=True))
            for p in _diff_paths(x, y, f"{path}/{i}")
        ]
    return [] if a == b else [path]


def _check_ids(doc: Any, stmt: Statement) -> int:
    """Rebuild the document from the loaded model and compare every derived field.

    Covers transaction_id, description, index and all other per-account fields
    (account, period, summary, terms, rows) that feed OFX; each account period must
    equal statement_period. Messages carry JSON pointers / indices only; 3 on mismatch.
    """
    try:
        again = build_document(
            stmt, source_sha256="0" * 64, pages=1, schema_version=doc["schema_version"]
        )
    except ValueError as exc:
        _err(f"schema: {exc}")
        return EXIT_UNSUPPORTED
    bad = False
    if len(doc["accounts"]) != len(again["accounts"]):
        _err("schema: derived field mismatch at /accounts")
        return EXIT_UNSUPPORTED
    for ai, (a, b) in enumerate(zip(doc["accounts"], again["accounts"], strict=True)):
        if len(a["transactions"]) == len(b["transactions"]):
            for ti, (t, u) in enumerate(zip(a["transactions"], b["transactions"], strict=True)):
                if t["transaction_id"] != u["transaction_id"]:  # indices only, never values
                    _err(f"schema: transaction_id mismatch at account {ai} transaction {ti}")
                    bad = True
        for path in _diff_paths(a, b, f"/accounts/{ai}"):
            if not path.endswith("/transaction_id"):
                _err(f"schema: derived field mismatch at {path}")
                bad = True
        if a["period"] != doc["statement_period"]:
            _err(f"schema: derived field mismatch at /accounts/{ai}/period")
            bad = True
    return EXIT_UNSUPPORTED if bad else EXIT_OK


def _checked(doc: Any, stmt: Statement) -> int:
    """validate's post-schema checks: reconciliation (2), then transaction_id (3)."""
    code = reconcile_exit_code(stmt)
    return code if code != EXIT_OK else _check_ids(doc, stmt)


def _validate_json(src: str) -> int:
    loaded = _load_valid_json(src)
    if isinstance(loaded, int):
        return loaded
    return _checked(loaded[0], loaded[1])


def _export_ofx(src: str, output: str | None) -> int:
    loaded = _load_valid_json(src)
    if isinstance(loaded, int):
        return loaded
    doc = loaded[0]
    code = _checked(doc, loaded[1])  # same checks and exit codes as validate
    if code != EXIT_OK:
        return code
    skipped: list[str] = []
    try:
        text = to_ofx(doc, bank_ids(load_accounts()), skipped=skipped)
    except (AccountsFileError, MissingBankIdError) as exc:
        _err(f"export: {exc}")
        return EXIT_UNSUPPORTED
    for label in skipped:  # kind/product/last4 only
        print(f"export: skipped {label} (loan accounts are not exported to OFX)", file=sys.stderr)
    atomic_write(Path(output) if output else _default_out(src, ".ofx"), text)
    log.info("export: wrote OFX for %d account(s) in input", len(doc["accounts"]))
    return EXIT_OK


def _last4(a: dict[str, Any]) -> str:
    return str(a["account"].get("number_last4") or a["account"]["account_key"][-4:])


def _verify(src: str, oracle_path: str, account: str | None) -> int:
    loaded = _load_valid_json(src)
    if isinstance(loaded, int):
        return loaded
    code = _checked(loaded[0], loaded[1])  # same checks and exit codes as validate
    if code != EXIT_OK:
        return code
    doc = loaded[0]
    accts: list[dict[str, Any]] = doc["accounts"]
    try:
        oracle = read_oracle(Path(oracle_path))
    except (OracleError, OSError) as exc:
        _err(f"verify: {exc}")
        return EXIT_UNSUPPORTED
    if account is not None:
        want = account.lower()
        chosen = [
            a
            for a in accts
            if want in (a["account"]["account_key"].lower(), a["account"]["product"].lower())
        ]
        if not chosen:
            _err("verify: --account matches no account in the statement")
            return EXIT_USAGE
        if any(a["account"]["kind"] == "loan" for a in chosen):
            _err("verify: --account names a loan; loans have no oracle path in v1")
            return EXIT_USAGE
    elif len(accts) == 1:
        chosen = accts
    else:
        chosen = [a for a in accts if _last4(a) in oracle.accounts_last4]
        if len(chosen) != 1:
            _err("verify: statement has several accounts; choose one with --account")
            return EXIT_USAGE
    if any(
        a["account"]["kind"] == "card" and not is_card_qfx(a, oracle, doc.get("layout"))
        for a in chosen
    ):  # every branch (F24); only Chase cards with a QFX oracle are verified
        _err("verify: account is a card; card oracle not supported yet")
        return EXIT_USAGE
    failed = False
    for a in chosen:
        rep = compare_report(a, oracle, doc.get("layout"))
        for f in rep.failures:
            _err(f"verify: {f}")
        for oi, ti in rep.advisory:  # indices only, never row text
            print(f"verify: advisory name mismatch: oracle row {oi} vs transaction {ti}")
        failed = failed or bool(rep.failures)
        window = f"{rep.window[0]}..{rep.window[1]}" if rep.window else "empty"
        print(
            f"verify: account ...{_last4(a)}: {'FAIL' if rep.failures else 'ok'}"
            f" window {window}; covered {rep.covered}, not covered {rep.not_covered},"
            f" paired {rep.paired}, oracle not posted {rep.not_posted},"
            f" advisory name mismatches {len(rep.advisory)}"
        )
        if rep.ledger is not None:
            hist = ", ".join(f"+{d}:{n}" for d, n in rep.offsets) or "none"
            print(f"verify: posting offsets (days:count) {hist}; {rep.ledger}")
        if oracle.oracle_format == "chase_checking_csv":
            state = "checked" if oracle.balance_checked else "not checked (balance missing)"
            print(f"verify: oracle running balance {state}; breaks {len(oracle.balance_breaks)}")
    for a in accts:
        if not any(a is c for c in chosen):
            print(f"verify: account {a['account']['account_key']}: not covered")
    return EXIT_RECONCILIATION_FAILED if failed else EXIT_OK


def _readable(path: str) -> bool:
    try:
        with open(path, "rb") as fh:
            fh.read(1)
    except OSError:
        return False
    return True


def main(argv: Sequence[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    logging.basicConfig(level=logging.DEBUG if args.debug else logging.INFO, format="%(message)s")
    quiet_third_party_loggers()
    for kind, attr in (("input PDF", "pdf"), ("input JSON", "json"), ("oracle", "oracle")):
        path = getattr(args, attr, None)
        if isinstance(path, str) and not _readable(path):
            if attr == "pdf" and path.lower().endswith(".json"):
                kind = "input JSON"  # validate takes either a PDF or a JSON document
            _err(f"{args.command}: {kind} path is missing or unreadable")
            return EXIT_USAGE
    if args.command == "extract":
        return _extract(args.pdf, args.output, args.debug)
    if args.command == "validate":
        if args.pdf.lower().endswith(".json"):
            return _validate_json(args.pdf)
        stmt = _parse_pdf(args.pdf, args.debug)
        return stmt if isinstance(stmt, int) else reconcile_exit_code(stmt)
    if args.command == "export":
        if not args.ofx:
            _err("export: choose a format (--ofx)")
            return EXIT_USAGE
        return _export_ofx(args.json, args.output)
    if args.command == "verify":
        return _verify(args.json, args.oracle, args.account)
    return _not_implemented(str(args.command))


if __name__ == "__main__":
    raise SystemExit(main())
