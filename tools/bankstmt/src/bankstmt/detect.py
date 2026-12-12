"""Layout detection by distinctive anchor text."""

from __future__ import annotations

import re
from collections.abc import Iterable
from dataclasses import dataclass

from bankstmt.words import Line

CHASE_BUSINESS_CHECKING = "chase.business_checking"
CHASE_CONSUMER_CHECKING = "chase.consumer_checking"
CHASE_CREDIT_CARD = "chase.credit_card"
AFCU_COMBINED = "afcu.combined"

LAYOUTS = (CHASE_BUSINESS_CHECKING, CHASE_CONSUMER_CHECKING, CHASE_CREDIT_CARD, AFCU_COMBINED)


class UnsupportedLayoutError(Exception):
    """Zero or several layouts matched. Carries layout ids only, never text."""

    def __init__(self, matches: tuple[str, ...]) -> None:
        self.matches = matches
        if matches:
            msg = "ambiguous layout: " + ", ".join(matches)
        else:
            msg = "unsupported layout: no known layout matched"
        super().__init__(msg)


class NotAStatementError(UnsupportedLayoutError):
    """A recognised report that is not a statement (moves no balances). Carries the
    report id only."""

    def __init__(self, report: str) -> None:
        super().__init__(())
        self.report = report
        self.args = (f"not a statement: {report}",)

    def __str__(self) -> str:
        return f"not a statement: {self.report}"


# Known non-statement reports, matched only when no statement layout matched.
REPORTS: dict[str, tuple[str, ...]] = {
    # Kasteel's yearly cash-flow summary (income/expense totals per GL account).
    "kasteel.year_end_cash_flow": (
        "kasteelpropertymanagement",
        "yearendcashflow",
        "fiscalyeartodate",
    ),
    # USAA's insurance premium bill: policy premiums and the automatic draft, which
    # is paid from a bank or card account whose own statement carries the payment.
    "usaa.insurance_bill": (
        "unitedservicesautomobileassociation",
        "insurancebill",
        "billingdetails",
        "balanceonlaststatement",
    ),
}


@dataclass(frozen=True)
class _Rule:
    layout: str
    all_of: tuple[str, ...]
    any_of: tuple[str, ...] = ()
    none_of: tuple[str, ...] = ()


# Anchors are matched against the document text lowercased with all whitespace
# removed (pdfplumber sometimes glues adjacent words together).
_BUSINESS_SECTIONS = (
    "*start*depositsandadditions",
    "*start*electronicwithdrawal",
    "*start*checkspaid",
    "*start*atmdebitwithdrawal",
    "*start*otherwithdrawals",
    "*start*fees",
)

RULES: tuple[_Rule, ...] = (
    _Rule(
        CHASE_BUSINESS_CHECKING,
        all_of=("jpmorganchase", "checkingsummary"),
        any_of=_BUSINESS_SECTIONS,
        none_of=("*start*transactiondetail",),
    ),
    _Rule(
        CHASE_CONSUMER_CHECKING,
        all_of=("jpmorganchase", "checkingsummary", "*start*transactiondetail"),
        none_of=_BUSINESS_SECTIONS,
    ),
    _Rule(
        CHASE_CREDIT_CARD,
        # spec 4 Chase cards item 1: summary box, activity heading, table header.
        # A month without activity prints the summary box only (no activity table).
        all_of=("opening/closingdate", "previousbalance", "newbalance"),
        any_of=(
            "dateoftransactionmerchantnameortransactiondescription$amount",
            "totalsyear-to-date",
        ),
        none_of=("*start*",),
    ),
    _Rule(
        AFCU_COMBINED,
        all_of=("americafirstfederalcreditunion", "sharesavings"),
        none_of=("*start*",),
    ),
)

_WS = re.compile(r"\s+")


def normalize(text: str) -> str:
    return _WS.sub("", text).lower()


def matching_layouts(lines: Iterable[Line]) -> tuple[str, ...]:
    from bankstmt.parsers import registry  # M5 layouts (import here: no cycle)

    blob = normalize("".join(line.text for line in lines))
    found: list[str] = list(registry.matching(blob))
    for rule in RULES:
        if not all(a in blob for a in rule.all_of):
            continue
        if rule.any_of and not any(a in blob for a in rule.any_of):
            continue
        if any(a in blob for a in rule.none_of):
            continue
        found.append(rule.layout)
    return tuple(found)


def detect_layout(lines: Iterable[Line]) -> str:
    """Return the single matching layout id or raise UnsupportedLayoutError."""
    lines = list(lines)
    found = matching_layouts(lines)
    if not found:
        blob = normalize("".join(line.text for line in lines))
        for report, anchors in REPORTS.items():
            if all(a in blob for a in anchors):
                raise NotAStatementError(report)
    if len(found) != 1:
        raise UnsupportedLayoutError(found)
    return found[0]
