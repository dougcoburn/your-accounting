//! Plain-language detail for scan and import problems the owner has to act
//! on: a statement that does not chain onto the account's history, and a
//! PDF the extractor refused. Used by `ya mcp` (tool output to the owner's
//! own agent, so amounts are included); never logged.

use accounting_kernel::v2::{
    days_apart, AccountIssue, CoverageGap, DerivedOpening, IssueSync, ADJACENT_DAYS,
};
use serde_json::{json, Value};
use statement_adapter::{ChainDetail, ChainKind, ChainSide, UnmappedHeading, UnsupportedDetail};

/// `-1234.5` style decimal for minor units (2 places).
pub fn money(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// The shared fields of an adjacent pair whose balances differ (a would-be
/// issue or a stored one).
struct Mismatch<'a> {
    prior_period_end: &'a str,
    prior_closing_minor: i64,
    period_start: &'a str,
    opening_minor: i64,
    opening_source: &'a str,
}

fn opening_note(source: &str) -> Option<&'static str> {
    match source {
        "computed" => Some(" The later statement prints no opening balance, so it was computed from its closing balance and transactions; a mismatch can also mean the extractor missed transactions."),
        "derived" => Some(" The later statement's opening is derived from its closing balance and the transactions stored for it (it was imported before ya cached each file's movement); re-importing that statement file refreshes it."),
        _ => None,
    }
}

fn mismatch_json(item: &Mismatch<'_>, owed: bool) -> Value {
    let difference = item.opening_minor - item.prior_closing_minor;
    let earlier = format!(
        "{} on {}",
        money(item.prior_closing_minor),
        item.prior_period_end
    );
    let later = format!("{} on {}", money(item.opening_minor), item.period_start);
    let days = days_apart(item.prior_period_end, item.period_start).unwrap_or(1);
    let placement = if days <= 1 {
        "The statements are back to back".to_string()
    } else {
        format!(
            "The later statement starts {days} days after the earlier one ends (within {ADJACENT_DAYS} days, so they are checked as adjacent)"
        )
    };
    let mut explanation = format!(
        "{placement}, but the later one opens at {later}, not at the earlier one's closing ({earlier}); they differ by {}.",
        money(difference)
    );
    if let Some(note) = opening_note(item.opening_source) {
        explanation.push_str(note);
    }
    json!({
        "reason": "balance_mismatch",
        "explanation": explanation,
        "next_step": format!(
            "Show the owner both balances and ask them to check the statement ending {} against the one starting {} (a corrected statement, a bank adjustment, or another account with the same last 4). The issue stays open until the owner explains it; then resolve_account_issue with their note. Never change balances to force a match.",
            item.prior_period_end, item.period_start
        ),
        "needs_resolve": true,
        "balance_sign": if owed { "owed" } else { "held" },
        "days_apart": days,
        "earlier_statement": {
            "period_end": item.prior_period_end,
            "closing_minor": item.prior_closing_minor,
            "closing": money(item.prior_closing_minor),
        },
        "later_statement": {
            "period_start": item.period_start,
            "opening_minor": item.opening_minor,
            "opening": money(item.opening_minor),
            "opening_source": item.opening_source,
        },
        "difference_minor": difference,
        "difference": money(difference),
    })
}

/// The shared fields of a coverage gap (a would-be one or a current one).
struct Gap<'a> {
    prior_period_end: &'a str,
    prior_closing_minor: i64,
    period_start: &'a str,
    opening_minor: i64,
    opening_source: &'a str,
    gap: Option<&'a (String, String)>,
}

fn gap_json(item: &Gap<'_>, owed: bool) -> Value {
    let movement = item.opening_minor - item.prior_closing_minor;
    let days = days_apart(item.prior_period_end, item.period_start).unwrap_or(0);
    let (first, last) = item
        .gap
        .map_or((item.prior_period_end, item.period_start), |(a, b)| {
            (a.as_str(), b.as_str())
        });
    let mut explanation = format!(
        "No imported statement covers {first} to {last}: the next statement starts {days} days after the earlier one ends (more than {ADJACENT_DAYS}). Across those dates the balance moved by {} (from the closing {} on {} to the opening {} on {}); that is the net activity still to account for. This is information, not a problem: nothing needs resolving, and it disappears once statements covering those dates are imported, in any order.",
        money(movement),
        money(item.prior_closing_minor),
        item.prior_period_end,
        money(item.opening_minor),
        item.period_start
    );
    if item.opening_source == "derived" {
        explanation.push_str(" The later opening is derived from its closing balance and the transactions stored for it.");
    }
    json!({
        "reason": "coverage_gap",
        "explanation": explanation,
        "next_step": format!(
            "Optional: if the owner wants complete history for this account, ask for its statement(s) covering {first} to {last} and import them. Otherwise leave it; do not resolve it."
        ),
        "needs_resolve": false,
        "balance_sign": if owed { "owed" } else { "held" },
        "days_apart": days,
        "gap": { "start": first, "end": last },
        "earlier_statement": {
            "period_end": item.prior_period_end,
            "closing_minor": item.prior_closing_minor,
            "closing": money(item.prior_closing_minor),
        },
        "later_statement": {
            "period_start": item.period_start,
            "opening_minor": item.opening_minor,
            "opening": money(item.opening_minor),
            "opening_source": item.opening_source,
        },
        "movement_minor": movement,
        "movement": money(movement),
    })
}

/// Card and loan statements store the amount owed.
pub fn statement_owed(statement_kind: &str) -> bool {
    matches!(statement_kind, "card" | "loan")
}

/// Credit card, loan and other liability accounts store the amount owed.
pub fn account_owed(account_kind: &str) -> bool {
    matches!(account_kind, "credit_card" | "loan" | "other_liability")
}

/// A pair importing would leave (scan and dry run): a balance mismatch (an
/// account issue to resolve) or a coverage gap (information). `side` says
/// whether it is before this statement or after it (a later statement
/// already on file). Neither blocks the import.
pub fn chain_json(detail: &ChainDetail, owed: bool) -> Value {
    let mut value = match detail.kind {
        ChainKind::BalanceMismatch => mismatch_json(
            &Mismatch {
                prior_period_end: &detail.prior_period_end,
                prior_closing_minor: detail.prior_closing_minor,
                period_start: &detail.period_start,
                opening_minor: detail.opening_minor,
                opening_source: &detail.opening_source,
            },
            owed,
        ),
        ChainKind::CoverageGap => gap_json(
            &Gap {
                prior_period_end: &detail.prior_period_end,
                prior_closing_minor: detail.prior_closing_minor,
                period_start: &detail.period_start,
                opening_minor: detail.opening_minor,
                opening_source: &detail.opening_source,
                gap: detail.gap.as_ref(),
            },
            owed,
        ),
    };
    value["side"] = json!(match detail.side {
        ChainSide::Before => "before",
        ChainSide::After => "after",
    });
    value["blocks_import"] = json!(false);
    value["records_issue"] = json!(detail.kind == ChainKind::BalanceMismatch);
    value
}

/// A stored account issue: a balance mismatch between adjacent statements.
pub fn issue_json(issue: &AccountIssue, owed: bool) -> Value {
    let mut value = mismatch_json(
        &Mismatch {
            prior_period_end: &issue.prior_period_end,
            prior_closing_minor: issue.prior_closing_minor,
            period_start: &issue.period_start,
            opening_minor: issue.opening_minor,
            opening_source: &issue.opening_source,
        },
        owed,
    );
    value["issue_id"] = json!(issue.id);
    value["financial_account_id"] = json!(issue.financial_account_id);
    value["status"] = json!(issue.status);
    value["detected_at"] = json!(issue.detected_at);
    if let Some(closed) = &issue.closed_at {
        value["closed_at"] = json!(closed);
    }
    if let Some(note) = &issue.resolution_note {
        value["resolution_note"] = json!(note);
    }
    if issue.status != "open" {
        if let Some(map) = value.as_object_mut() {
            map.remove("next_step");
            map.insert("needs_resolve".to_string(), json!(false));
        }
    }
    value
}

/// A current coverage gap of an account (computed on the fly, never stored).
pub fn coverage_gap_json(gap: &CoverageGap, owed: bool) -> Value {
    let range = (gap.gap_start.clone(), gap.gap_end.clone());
    gap_json(
        &Gap {
            prior_period_end: &gap.prior_period_end,
            prior_closing_minor: gap.prior_closing_minor,
            period_start: &gap.period_start,
            opening_minor: gap.opening_minor,
            opening_source: &gap.opening_source,
            gap: Some(&range),
        },
        owed,
    )
}

/// Where the account's opening balance comes from: its earliest statement.
/// Dates and source only; the amount is shown on `ya serve`'s Accounts page,
/// not in tool output (it is not something the owner has to act on).
pub fn opening_json(opening: &DerivedOpening) -> Value {
    json!({
        "as_of": opening.period_start,
        "opening_source": opening.opening_source,
        "explanation": "Derived from the earliest imported statement (its closing minus its activity), never stored: it moves back by itself when an older statement is imported.",
    })
}

/// One account sync after an import, into an import result: `issues`
/// (balance mismatches opened, cleared and open), `coverage_gaps` now,
/// `gaps_filled` by this import, and the derived `account_opening`.
pub fn sync_into(value: &mut Value, sync: &IssueSync, owed: bool) {
    let list = |issues: &[AccountIssue]| -> Vec<Value> {
        issues.iter().map(|issue| issue_json(issue, owed)).collect()
    };
    let gaps = |gaps: &[CoverageGap]| -> Vec<Value> {
        gaps.iter()
            .map(|gap| coverage_gap_json(gap, owed))
            .collect()
    };
    value["issues"] = json!({
        "opened": list(&sync.opened),
        "cleared": list(&sync.cleared),
        "open": list(&sync.open),
    });
    value["coverage_gaps"] = json!(gaps(&sync.gaps));
    value["gaps_filled"] = json!(gaps(&sync.gaps_filled));
    value["account_opening"] = json!(sync.opening.as_ref().map(opening_json));
}

/// A section whose heading the extractor's map does not have.
pub fn heading_json(heading: &UnmappedHeading) -> Value {
    let activity = match heading.zero_activity {
        Some(true) => {
            "It had no activity in this period (no transactions, opening equals closing)."
        }
        Some(false) => "It had activity in this period.",
        None => "Its balances could not be read.",
    };
    json!({
        "heading_ref": heading.heading_ref,
        "heading": heading.product,
        "statement_kind": heading.kind,
        "period": { "start": heading.period_start, "end": heading.period_end },
        "transactions": heading.transactions,
        "zero_activity": heading.zero_activity,
        "explanation": format!(
            "This account section's heading is not in the extractor's map, so it was not imported; the file's other sections were. {activity}"
        ),
        "next_step": "Ask the owner whether they use this account. If yes, map_heading it (a stable key and the last 4), scan again, and create or map its account. If not, ignore_heading it so it is not flagged again (undo with ignore: false).",
    })
}

const NOT_A_STATEMENT: &str = "If it is not a bank, card or loan statement (for example a report, paystub, tax form or invoice), skip it: it changes no balances, and the owner can keep it outside ya as supporting evidence.";

/// Why the extractor refused a PDF, and what to ask the owner.
pub fn unsupported_json(detail: Option<&UnsupportedDetail>) -> Value {
    let reason = detail.map_or("parse_failed", |detail| detail.reason);
    let layouts: Vec<String> = detail.map(|d| d.layouts.clone()).unwrap_or_default();
    let (explanation, next_step) = match reason {
        "no_text_layer" => (
            "The PDF has no text layer (a scan or photo), so it cannot be read.".to_string(),
            format!("Ask the owner for the bank's own downloaded PDF for that period. {NOT_A_STATEMENT}"),
        ),
        "not_a_statement" => (
            format!(
                "This PDF is a known report that is not an account statement ({}), so it moves no balances and was not imported.",
                layouts.join(", ")
            ),
            "Nothing to import: keep it outside ya as supporting evidence. No parser work is needed.".to_string(),
        ),
        "no_layout_matched" => (
            "No statement parser recognised this PDF. Either it is not a bank, card or loan statement, or it is a statement from a bank or layout ya cannot read yet.".to_string(),
            format!("Ask the owner what the file is. {NOT_A_STATEMENT} If it is a statement from a bank or layout ya does not read yet, skip it for now and note that it needs a parser."),
        ),
        "ambiguous_layout" => (
            format!("More than one statement parser matched this PDF ({}), so it was not read.", layouts.join(", ")),
            "Skip it for now and report it as a parser problem; nothing was imported.".to_string(),
        ),
        "layout_not_implemented" => (
            format!("The statement layout is recognised ({}) but its parser is not written yet.", layouts.join(", ")),
            "Skip it for now and note that the layout needs a parser; nothing was imported.".to_string(),
        ),
        "unmapped_heading" => (
            format!(
                "The statement prints an account heading the extractor's own map does not know ({}).",
                detail.and_then(|d| d.heading_ref.as_deref()).unwrap_or("heading not shown")
            ),
            "Ask the owner which account that heading is and its key (and last 4), add it on ya serve's Extractor map page (or <data>/local/accounts.toml), then scan again.".to_string(),
        ),
        _ => (
            "A statement parser recognised the PDF but could not read part of it.".to_string(),
            "Skip it for now and report it as a parser problem; nothing was imported.".to_string(),
        ),
    };
    let mut value = json!({
        "reason": reason,
        "explanation": explanation,
        "next_step": next_step,
    });
    if !layouts.is_empty() {
        value["layouts"] = json!(layouts);
    }
    if let Some(heading) = detail.and_then(|d| d.heading_ref.as_deref()) {
        value["heading_ref"] = json!(heading);
    }
    if let Some((first, last)) = detail.and_then(|d| d.printed_dates.as_ref()) {
        value["printed_dates"] = json!({ "first": first, "last": last });
        if let Some(text) = value["explanation"].as_str() {
            value["explanation"] = json!(format!(
                "{text} Dates printed on its first page run from {first} to {last}."
            ));
        }
    }
    value
}

/// QFX, OFX, QBO and CSV files.
pub fn unsupported_format_json() -> Value {
    json!({
        "reason": "format_not_supported",
        "explanation": "QFX, OFX, QBO and CSV files are not imported yet.",
        "next_step": "Use the bank's PDF statement (or bank-statement JSON) for the same period instead; otherwise skip this file.",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_formats_minor_units() {
        assert_eq!(money(0), "0.00");
        assert_eq!(money(5), "0.05");
        assert_eq!(money(-123_456), "-1234.56");
    }

    #[test]
    fn chain_gap_and_mismatch() {
        let mut detail = ChainDetail {
            kind: ChainKind::CoverageGap,
            side: ChainSide::Before,
            prior_period_end: "2026-08-31".to_string(),
            prior_closing_minor: 100_000,
            period_start: "2026-10-01".to_string(),
            opening_minor: 125_000,
            opening_source: "printed".to_string(),
            gap: Some(("2026-09-01".to_string(), "2026-09-30".to_string())),
            days_apart: 31,
        };
        let gap = chain_json(&detail, false);
        assert_eq!(gap["reason"], "coverage_gap");
        assert_eq!(gap["blocks_import"], false);
        assert_eq!(gap["records_issue"], false);
        assert_eq!(gap["needs_resolve"], false);
        assert_eq!(gap["side"], "before");
        assert_eq!(gap["movement"], "250.00");
        assert_eq!(gap["gap"]["start"], "2026-09-01");
        assert_eq!(gap["days_apart"], 31);
        assert!(gap["next_step"].as_str().unwrap().contains("2026-09-30"));
        detail.kind = ChainKind::BalanceMismatch;
        detail.period_start = "2026-09-07".to_string();
        detail.gap = Some(("2026-09-01".to_string(), "2026-09-06".to_string()));
        detail.opening_source = "computed".to_string();
        detail.side = ChainSide::After;
        let mismatch = chain_json(&detail, true);
        assert_eq!(mismatch["reason"], "balance_mismatch");
        assert_eq!(mismatch["records_issue"], true);
        assert_eq!(mismatch["needs_resolve"], true);
        assert_eq!(mismatch["side"], "after");
        assert_eq!(mismatch["days_apart"], 7);
        assert_eq!(mismatch["balance_sign"], "owed");
        assert_eq!(mismatch["difference"], "250.00");
        assert_eq!(mismatch["later_statement"]["opening_source"], "computed");
        let explanation = mismatch["explanation"].as_str().unwrap();
        assert!(explanation.contains("computed"));
        assert!(explanation.contains("7 days after"));
    }

    #[test]
    fn heading_activity() {
        let heading = UnmappedHeading {
            index: 1,
            heading_ref: "example:share savings".to_string(),
            kind: "deposit".to_string(),
            product: "Share Savings".to_string(),
            period_start: "2026-10-01".to_string(),
            period_end: "2026-10-31".to_string(),
            transactions: 0,
            zero_activity: Some(true),
        };
        let value = heading_json(&heading);
        assert_eq!(value["zero_activity"], true);
        assert!(value["explanation"]
            .as_str()
            .unwrap()
            .contains("no activity"));
        assert!(value["next_step"]
            .as_str()
            .unwrap()
            .contains("ignore_heading"));
    }

    #[test]
    fn unsupported_reasons() {
        assert_eq!(unsupported_json(None)["reason"], "parse_failed");
        let detail = UnsupportedDetail {
            reason: "no_layout_matched",
            layouts: Vec::new(),
            heading_ref: None,
            printed_dates: None,
        };
        let value = unsupported_json(Some(&detail));
        assert!(value["next_step"].as_str().unwrap().contains("paystub"));
        assert!(value.get("layouts").is_none());
        assert!(value.get("printed_dates").is_none());

        let report = UnsupportedDetail {
            reason: "not_a_statement",
            layouts: vec!["example.year_summary".to_string()],
            heading_ref: None,
            printed_dates: Some(("2025-01-01".to_string(), "2025-12-31".to_string())),
        };
        let value = unsupported_json(Some(&report));
        assert_eq!(value["reason"], "not_a_statement");
        assert_eq!(value["layouts"][0], "example.year_summary");
        assert_eq!(value["printed_dates"]["last"], "2025-12-31");
        let text = value["explanation"].as_str().unwrap();
        assert!(text.contains("not an account statement"));
        assert!(text.contains("from 2025-01-01 to 2025-12-31"));
    }
}
