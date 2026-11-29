"""``verify --oracle``: cross-check extracted JSON against a bank CSV or QFX/OFX.

docs/spec.md section 8. Messages carry row indexes and last-4 only, never row text.
"""

from __future__ import annotations

import csv
import datetime as dt
import io
import warnings
from dataclasses import dataclass
from decimal import Decimal, InvalidOperation
from pathlib import Path
from typing import Any

from bankstmt.fitid import normalize_description

DATE_COLS = ("posting date", "post date", "posted date", "transaction date", "date")
AMOUNT_COLS = ("amount",)
DEBIT_COLS = ("debit",)
CREDIT_COLS = ("credit",)
ACCOUNT_COLS = ("account number",)
NAME_COLS = ("description", "name", "payee")
STATUS_COLS = ("status",)
# Chase checking "Download account activity" CSV (business and consumer), detected by
# its exact header. Rows carry one trailing empty field beyond the header.
CHASE_CHECKING_HEADER = (
    "details",
    "posting date",
    "description",
    "amount",
    "type",
    "balance",
    "check or slip #",
)

# Chase card QFX: DTPOSTED is the posting date, our `date` the printed transaction date;
# posting lags by 0..CARD_POST_LAG_DAYS days (Architect ruling, spec 4 cards note 9).
CARD_POST_LAG_DAYS = 5
CARD_LAYOUTS = ("chase.credit_card",)
LEDGER_NOT_COMPARABLE = "ledger balance not comparable (as-of differs)"


class OracleError(ValueError):
    """Oracle file unreadable or of an unknown shape (exit 3)."""


@dataclass(frozen=True)
class OracleRow:
    date: dt.date
    amount: Decimal  # signed
    name: str
    fitid: str = ""  # QFX cross-reference / last tie-break only, never our ID


@dataclass(frozen=True)
class Oracle:
    rows: tuple[OracleRow, ...]
    accounts_last4: tuple[str, ...]  # empty when the oracle names no account
    # Name rule, fixed per oracle format (spec 8): prefix (Chase), or containment for
    # CSVs with Debit/Credit columns (AFCU cleaned-up names).
    containment: bool = False
    not_posted: int = 0  # rows with a Status other than Posted (counted, skipped)
    oracle_format: str = "generic"  # "chase_checking_csv", "afcu_csv", "generic", "ofx"
    # Chase checking CSV only: file-order rows (newest first) whose Balance does not equal
    # the next (older) row's Balance + this row's Amount. Reported by row index (exit 2).
    balance_breaks: tuple[int, ...] = ()
    balance_checked: bool = False
    # QFX only: BANKTRANLIST DTSTART..DTEND, and LEDGERBAL (BALAMT, DTASOF date).
    qfx_range: tuple[dt.date, dt.date] | None = None
    ledger: tuple[Decimal, dt.date] | None = None


@dataclass(frozen=True)
class VerifyReport:
    failures: tuple[str, ...]
    window: tuple[dt.date, dt.date] | None  # None: empty coverage window
    covered: int  # our rows inside the window
    not_covered: int  # our rows outside it (never paired or failed)
    paired: int
    not_posted: int
    # Unique (date, amount) pairs whose names differ: (oracle row, transaction index).
    # Advisory only (spec 8): reported by index and count, exit unaffected.
    advisory: tuple[tuple[int, int], ...] = ()
    # Card QFX only: (offset days, count) of DTPOSTED - our date over pairs, and the
    # LEDGERBAL status line (None when not a card QFX verify).
    offsets: tuple[tuple[int, int], ...] = ()
    ledger: str | None = None


def _pick(header: list[str], names: tuple[str, ...]) -> int | None:
    low = [h.strip().lower() for h in header]
    for n in names:
        if n in low:
            return low.index(n)
    return None


def _csv_date(s: str) -> dt.date:
    s = s.strip()
    for fmt in ("%m/%d/%Y", "%Y-%m-%d", "%m/%d/%y"):
        try:
            return dt.datetime.strptime(s, fmt).date()
        except ValueError:
            continue
    raise OracleError("unparseable date in oracle CSV")


def _money(cell: str) -> Decimal:
    try:
        return Decimal(cell.replace(",", "").replace("$", "").strip())
    except InvalidOperation as exc:
        raise OracleError("unparseable amount in oracle CSV") from exc


def _cell(rec: list[str], i: int, n: int) -> str:
    if i >= len(rec):
        raise OracleError(f"oracle CSV row {n}: missing column")
    return rec[i]


def read_chase_checking_csv(header: list[str], records: list[list[str]]) -> Oracle:
    """Chase checking CSV: Posting Date + signed Amount; prefix name rule (spec 8).

    Each row may carry one trailing empty field. A row of any other width, or with an
    unparseable date, amount or balance, exits 3 by row index only. Balance is a running
    balance in file order (newest first); breaks are reported by row index.
    """
    width = len(header)
    di, ai, ni, bi = 1, 3, 2, 5
    rows: list[OracleRow] = []
    balances: list[tuple[int, Decimal, Decimal]] = []
    for n, rec in enumerate(records):
        if not any(c.strip() for c in rec):
            continue
        if len(rec) == width + 1 and not rec[-1].strip():
            rec = rec[:width]
        if len(rec) != width:
            raise OracleError(f"oracle CSV row {n}: wrong number of fields")
        try:
            day = _csv_date(rec[di])
            amount = _money(rec[ai])
            bal = _money(rec[bi]) if rec[bi].strip() else None
        except OracleError as exc:
            raise OracleError(f"oracle CSV row {n}: malformed date, amount or balance") from exc
        rows.append(OracleRow(day, amount, rec[ni]))
        if bal is not None:
            balances.append((n, amount, bal))
    breaks = tuple(
        n
        for (n, amt, bal), (_m, _a, older) in zip(balances, balances[1:], strict=False)
        if bal != older + amt
    )
    checked = len(balances) == len(rows) and len(rows) > 1
    return Oracle(
        tuple(rows),
        (),
        containment=False,
        oracle_format="chase_checking_csv",
        balance_breaks=breaks if checked else (),
        balance_checked=checked,
    )


def read_csv(text: str) -> Oracle:
    """Chase checking CSV (by header), else Amount-column or Debit/Credit (AFCU) CSV."""
    reader = csv.reader(io.StringIO(text))
    header = next(reader, None)
    if header is None:
        raise OracleError("empty oracle CSV")
    if tuple(h.strip().lower() for h in header) == CHASE_CHECKING_HEADER:
        return read_chase_checking_csv(header, list(reader))
    di, ai, ni = _pick(header, DATE_COLS), _pick(header, AMOUNT_COLS), _pick(header, NAME_COLS)
    dbi, cri = _pick(header, DEBIT_COLS), _pick(header, CREDIT_COLS)
    si, acc = _pick(header, STATUS_COLS), _pick(header, ACCOUNT_COLS)
    split = ai is None and dbi is not None and cri is not None
    if di is None or ni is None or (ai is None and not split):
        raise OracleError("oracle CSV needs date, amount (or debit/credit) and description columns")
    rows: list[OracleRow] = []
    last4: set[str] = set()
    not_posted = 0
    for n, rec in enumerate(reader):
        if not any(c.strip() for c in rec):
            continue
        if si is not None and _cell(rec, si, n).strip().lower() != "posted":
            not_posted += 1
            continue
        if split:
            assert dbi is not None and cri is not None
            debit, credit = _cell(rec, dbi, n).strip(), _cell(rec, cri, n).strip()
            if bool(debit) == bool(credit):
                raise OracleError(f"oracle CSV row {n}: exactly one of debit/credit must be filled")
            amount = _money(credit) if credit else -abs(_money(debit))
        else:
            assert ai is not None
            amount = _money(_cell(rec, ai, n))
        if acc is not None:
            digits = "".join(ch for ch in _cell(rec, acc, n) if ch.isdigit())
            if len(digits) >= 4:
                last4.add(digits[-4:])
        rows.append(OracleRow(_csv_date(_cell(rec, di, n)), amount, _cell(rec, ni, n)))
    return Oracle(
        tuple(rows),
        tuple(sorted(last4)),
        containment=split,
        not_posted=not_posted,
        oracle_format="afcu_csv" if split else "generic",
    )


def read_ofx(path: Path) -> Oracle:
    from ofxtools.models.base import PrivateTagWarning
    from ofxtools.Parser import OFXTree

    tree = OFXTree()
    try:
        # Bank exports carry private tags (e.g. INTU.BID); silence only this parse.
        with warnings.catch_warnings():
            warnings.filterwarnings("ignore", category=PrivateTagWarning)
            tree.parse(str(path))
            ofx: Any = tree.convert()
    except Exception as exc:  # ofxtools raises many types
        raise OracleError(f"unparseable oracle OFX/QFX ({type(exc).__name__})") from exc
    rows: list[OracleRow] = []
    last4: list[str] = []
    qfx_range: tuple[dt.date, dt.date] | None = None
    ledger: tuple[Decimal, dt.date] | None = None
    for st in ofx.statements:
        last4.append(str(st.account.acctid)[-4:])
        tl = st.banktranlist
        if qfx_range is None and tl is not None and tl.dtstart and tl.dtend:
            qfx_range = (tl.dtstart.date(), tl.dtend.date())
        lb = getattr(st, "ledgerbal", None)
        if ledger is None and lb is not None and lb.balamt is not None and lb.dtasof:
            ledger = (Decimal(lb.balamt), lb.dtasof.date())
        for t in tl or ():
            rows.append(
                OracleRow(
                    t.dtposted.date(),
                    Decimal(t.trnamt),
                    str(t.name or ""),
                    str(getattr(t, "fitid", "") or ""),
                )
            )
    return Oracle(
        tuple(rows), tuple(last4), oracle_format="ofx", qfx_range=qfx_range, ledger=ledger
    )


def read_oracle(path: Path) -> Oracle:
    suffix = path.suffix.lower()
    if suffix == ".csv":
        return read_csv(path.read_text("utf-8-sig"))
    if suffix in (".qfx", ".ofx"):
        return read_ofx(path)
    raise OracleError("oracle must be .csv, .qfx or .ofx")


def _signed(t: dict[str, Any]) -> Decimal:
    a = Decimal(t["amount"])
    return a if t["direction"] == "credit" else -a


def _collapse(text: str) -> str:
    return " ".join(text.split()).casefold()


def compare(acct: dict[str, Any], oracle: Oracle) -> list[str]:
    """Failures (by row index) for one JSON account vs the oracle; empty when they agree."""
    return list(compare_report(acct, oracle).failures)


def compare_report(acct: dict[str, Any], oracle: Oracle, layout: str | None = None) -> VerifyReport:
    """Pair one JSON account with the oracle inside the coverage window (spec 8)."""
    if is_card_qfx(acct, oracle, layout):
        return compare_card_qfx(acct, oracle)
    last4 = acct["account"].get("number_last4") or acct["account"]["account_key"][-4:]
    ours = [
        (t["index"], dt.date.fromisoformat(t["date"]), _signed(t), t["description"])
        for t in acct["transactions"]
    ]

    def report(fails: list[str], window: tuple[dt.date, dt.date] | None, **n: int) -> VerifyReport:
        return VerifyReport(
            tuple(fails),
            window,
            n.get("covered", 0),
            n.get("not_covered", len(ours)),
            n.get("paired", 0),
            oracle.not_posted,
        )

    if oracle.accounts_last4 and last4 not in oracle.accounts_last4:
        return report([f"oracle account does not match statement account ...{last4}"], None)
    start = dt.date.fromisoformat(acct["period"]["start"])
    end = dt.date.fromisoformat(acct["period"]["end"])
    if oracle.rows:
        start = max(start, min(r.date for r in oracle.rows))
        end = min(end, max(r.date for r in oracle.rows))
    if not oracle.rows or start > end:
        return report(["empty coverage window"], None)
    failures: list[str] = [
        f"oracle running balance break at row {n}" for n in oracle.balance_breaks
    ]
    rows = [(i, r) for i, r in enumerate(oracle.rows) if start <= r.date <= end]
    inside = [o for o in ours if start <= o[1] <= end]
    if len(rows) != len(inside):
        failures.append(f"count mismatch: statement {len(inside)} vs oracle {len(rows)}")

    def name_ok(oracle_name: str, ours_text: str) -> bool:
        if oracle.containment:
            return _collapse(oracle_name) in _collapse(ours_text)
        return ours_text.lower().startswith(normalize_description((oracle_name,)).lower())

    groups: dict[tuple[dt.date, Decimal], tuple[list[int], list[Any]]] = {}
    for oi, r in rows:
        groups.setdefault((r.date, r.amount), ([], []))[0].append(oi)
    for o in inside:
        groups.setdefault((o[1], o[2]), ([], []))[1].append(o)
    names = {oi: r.name for oi, r in rows}
    paired = 0
    advisory: list[tuple[int, int]] = []
    for ois, txs in groups.values():
        if len(ois) == 1 and len(txs) == 1:  # unique on both sides: name is advisory
            paired += 1
            if not name_ok(names[ois[0]], txs[0][3]):
                advisory.append((ois[0], txs[0][0]))
            continue
        # Shared (date, amount): names decide, maximum one-to-one matching.
        match: dict[int, int] = {}  # transaction position -> oracle row

        def augment(
            oi: int, seen: set[int], txs: list[Any] = txs, match: dict[int, int] = match
        ) -> bool:
            for k, t in enumerate(txs):
                if k in seen or not name_ok(names[oi], t[3]):
                    continue
                seen.add(k)
                if k not in match or augment(match[k], seen):
                    match[k] = oi
                    return True
            return False

        for oi in ois:
            augment(oi, set())
        paired += len(match)
        failures += [f"unpaired oracle row {oi}" for oi in ois if oi not in match.values()]
        failures += [f"unpaired transaction {t[0]}" for k, t in enumerate(txs) if k not in match]
    advisory.sort()
    return VerifyReport(
        tuple(failures),
        (start, end),
        len(inside),
        len(ours) - len(inside),
        paired,
        oracle.not_posted,
        tuple(advisory),
    )


def _prefix_ok(oracle_name: str, ours_text: str) -> bool:
    return ours_text.lower().startswith(normalize_description((oracle_name,)).lower())


def card_candidates(
    ours: list[tuple[int, dt.date, Decimal, str]],
    rows: list[tuple[int, OracleRow]],
    lag: int = CARD_POST_LAG_DAYS,
) -> dict[int, list[int]]:
    """Transaction index -> ranked QFX candidates (equal amount, 0..lag days later)."""
    cand: dict[int, list[int]] = {}
    for ti, day, amt, text in ours:
        keyed = []
        for oi, r in rows:
            off = (r.date - day).days
            if r.amount == amt and 0 <= off <= lag:
                keyed.append(((not _prefix_ok(r.name, text), off, r.fitid, oi), oi))
        cand[ti] = [oi for _k, oi in sorted(keyed)]
    return cand


def card_match(
    ours: list[tuple[int, dt.date, Decimal, str]],
    rows: list[tuple[int, OracleRow]],
    lag: int = CARD_POST_LAG_DAYS,
) -> dict[int, int]:
    """One-to-one pairing of our card rows to QFX rows: transaction index -> oracle row.

    An edge exists when the signed amounts are equal and 0 <= DTPOSTED - date <= lag.
    Each of our rows ranks its candidates by (name prefix mismatch, offset, FITID,
    oracle row index). Plain greedy (take the best free candidate) can strand a row
    whose only candidate was taken by a row that had an alternative, so this runs
    Kuhn's augmenting-path maximum bipartite matching: our rows are processed in
    (date, index) order and each tries its candidates in rank order, re-routing an
    earlier row along an augmenting path when that is the only way to pair it. The
    result is always a maximum matching (complete whenever a full pairing exists),
    deterministic (fixed orders, no hashing), and honours the ranking wherever doing so
    does not reduce the number of pairs.

    Names are judged afterwards by ``compare_card_qfx``: a pair whose rows each had a
    single candidate (unique on both sides) may fail the prefix rule as an advisory;
    a pair chosen from a tie must pass it, else exit 2 (same rule as other oracles).
    """
    cand = card_candidates(ours, rows, lag)
    owner: dict[int, int] = {}  # oracle row -> transaction index

    def augment(ti: int, seen: set[int]) -> bool:
        for oi in cand[ti]:
            if oi in seen:
                continue
            seen.add(oi)
            if oi not in owner or augment(owner[oi], seen):
                owner[oi] = ti
                return True
        return False

    for ti, _d, _a, _t in sorted(ours, key=lambda o: (o[1], o[0])):
        augment(ti, set())
    return {ti: oi for oi, ti in owner.items()}


def is_card_qfx(acct: dict[str, Any], oracle: Oracle, layout: str | None) -> bool:
    """A card of a Chase card layout (document `layout`) checked against a QFX/OFX."""
    return (
        acct["account"]["kind"] == "card"
        and layout in CARD_LAYOUTS
        and oracle.oracle_format == "ofx"
    )


def compare_card_qfx(acct: dict[str, Any], oracle: Oracle) -> VerifyReport:
    """Chase card vs its QFX (spec 8, card QFX): lagged posting-date pairing."""
    last4 = acct["account"].get("number_last4") or acct["account"]["account_key"][-4:]
    ours = [
        (t["index"], dt.date.fromisoformat(t["date"]), _signed(t), t["description"])
        for t in acct["transactions"]
    ]
    if oracle.accounts_last4 and last4 not in oracle.accounts_last4:
        fail = (f"oracle account does not match statement account ...{last4}",)
        return VerifyReport(fail, None, 0, len(ours), 0, 0)
    if oracle.qfx_range is None:
        return VerifyReport(("oracle QFX has no DTSTART/DTEND",), None, 0, len(ours), 0, 0)
    lo, hi = oracle.qfx_range
    lag = dt.timedelta(days=CARD_POST_LAG_DAYS)
    inside = [o for o in ours if o[1] + lag >= lo and o[1] <= hi]
    rows = [(i, r) for i, r in enumerate(oracle.rows) if lo <= r.date <= hi]
    match = card_match(inside, rows)
    names = {oi: r for oi, r in rows}
    failures = [f"unpaired transaction {o[0]}" for o in inside if o[0] not in match]
    used = set(match.values())
    failures += [f"unpaired oracle row {oi}" for oi, _r in rows if oi not in used]
    cand = card_candidates(inside, rows)
    takers: dict[int, int] = {}
    for cs in cand.values():
        for oi in cs:
            takers[oi] = takers.get(oi, 0) + 1
    advisory: list[tuple[int, int]] = []
    for ti, oi in sorted(match.items()):
        if _prefix_ok(names[oi].name, _text(ours, ti)):
            continue
        if len(cand[ti]) == 1 and takers[oi] == 1:  # unique on both sides
            advisory.append((oi, ti))
        else:
            failures.append(f"name mismatch in tie: oracle row {oi} vs transaction {ti}")
    advisory.sort()
    hist: dict[int, int] = {}
    days = {o[0]: o[1] for o in ours}
    for ti, oi in match.items():
        off = (names[oi].date - days[ti]).days
        hist[off] = hist.get(off, 0) + 1
    end = dt.date.fromisoformat(acct["period"]["end"])
    if oracle.ledger is None or oracle.ledger[1] != end:
        ledger = LEDGER_NOT_COMPARABLE
    else:
        ours_bal = -Decimal(acct["summary"]["ending_balance"])
        if oracle.ledger[0] == ours_bal:
            ledger = "ledger balance comparable: match"
        else:
            ledger = "ledger balance comparable: MISMATCH"
            failures.append("ledger balance mismatch at period end")
    return VerifyReport(
        tuple(failures),
        (lo, hi),
        len(inside),
        len(ours) - len(inside),
        len(match),
        0,
        tuple(advisory),
        tuple(sorted(hist.items())),
        ledger,
    )


def _text(ours: list[tuple[int, dt.date, Decimal, str]], ti: int) -> str:
    return next(o[3] for o in ours if o[0] == ti)
