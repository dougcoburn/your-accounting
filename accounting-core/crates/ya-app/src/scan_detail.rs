//! Plain-language detail for scan and import problems the owner has to act
//! on: a statement that does not chain onto the account's history, and a
//! PDF the extractor refused. Used by `ya mcp` (tool output to the owner's
//! own agent, so amounts are included); never logged.

use accounting_kernel::v2::{AccountIssue, IssueSync};
use serde_json::{json, Value};
use statement_adapter::{ChainDetail, ChainSide, UnmappedHeading, UnsupportedDetail};

/// `-1234.5` style decimal for minor units (2 places).
pub fn money(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// The shared fields of a chain break (a would-be issue or a stored one).
struct Break<'a> {
    prior_period_end: &'a str,
    prior_closing_minor: i64,
    period_start: &'a str,
    opening_minor: i64,
    opening_computed: bool,
    gap: Option<&'a (String, String)>,
}

fn break_json(item: &Break<'_>, owed: bool) -> Value {
    let difference = item.opening_minor - item.prior_closing_minor;
    let earlier = format!(
        "{} on {}",
        money(item.prior_closing_minor),
        item.prior_period_end
    );
    let later = format!("{} on {}", money(item.opening_minor), item.period_start);
    let (reason, mut explanation, next_step) = match item.gap {
        Some((first, last)) => (
            "missing_statement",
            format!(
                "The statement starting {} opens at {later}, not at the closing of the earlier statement on file ({earlier}), and no imported statement covers {first} to {last}. Most likely the statement for that period has not been imported yet.",
                item.period_start
            ),
            format!(
                "Ask the owner for this account's statement(s) covering {first} to {last} and import them, in any order; once the balances tie the issue clears by itself. If the bank issued no statement for those dates, resolve_account_issue with the owner's note."
            ),
        ),
        None => (
            "balance_mismatch",
            format!(
                "The statements are back to back, but the later one opens at {later}, not at the earlier one's closing ({earlier}); they differ by {}.",
                money(difference)
            ),
            format!(
                "Show the owner both balances and ask them to check the statement ending {} against the one starting {} (a corrected statement, a bank adjustment, or another account with the same last 4). The issue stays open until the owner explains it; then resolve_account_issue with their note. Never change balances to force a match.",
                item.prior_period_end, item.period_start
            ),
        ),
    };
    if item.opening_computed {
        explanation.push_str(" The later statement prints no opening balance, so it was computed from its closing balance and transactions; a mismatch can also mean the extractor missed transactions.");
    }
    json!({
        "reason": reason,
        "explanation": explanation,
        "next_step": next_step,
        "balance_sign": if owed { "owed" } else { "held" },
        "earlier_statement": {
            "period_end": item.prior_period_end,
            "closing_minor": item.prior_closing_minor,
            "closing": money(item.prior_closing_minor),
        },
        "later_statement": {
            "period_start": item.period_start,
            "opening_minor": item.opening_minor,
            "opening": money(item.opening_minor),
            "opening_source": if item.opening_computed { "computed" } else { "printed" },
        },
        "difference_minor": difference,
        "difference": money(difference),
        "missing_period": item.gap.map(|(start, end)| json!({ "start": start, "end": end })),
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

/// A break importing would record (scan and dry run). `side` says whether
/// it is before this statement or after it (a later statement already on
/// file). It does not block the import.
pub fn chain_json(detail: &ChainDetail, owed: bool) -> Value {
    let mut value = break_json(
        &Break {
            prior_period_end: &detail.prior_period_end,
            prior_closing_minor: detail.prior_closing_minor,
            period_start: &detail.period_start,
            opening_minor: detail.opening_minor,
            opening_computed: detail.opening_computed,
            gap: detail.gap.as_ref(),
        },
        owed,
    );
    value["side"] = json!(match detail.side {
        ChainSide::Before => "before",
        ChainSide::After => "after",
    });
    value["blocks_import"] = json!(false);
    value["records_issue"] = json!(true);
    value
}

/// A stored account issue (ADR 0014).
pub fn issue_json(issue: &AccountIssue, owed: bool) -> Value {
    let mut value = break_json(
        &Break {
            prior_period_end: &issue.prior_period_end,
            prior_closing_minor: issue.prior_closing_minor,
            period_start: &issue.period_start,
            opening_minor: issue.opening_minor,
            opening_computed: issue.opening_computed,
            gap: issue.gap.as_ref(),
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
        value.as_object_mut().map(|map| map.remove("next_step"));
    }
    value
}

/// One account issue sync after an import: what opened, cleared, and is open.
pub fn sync_json(sync: &IssueSync, owed: bool) -> Value {
    let list = |issues: &[AccountIssue]| -> Vec<Value> {
        issues.iter().map(|issue| issue_json(issue, owed)).collect()
    };
    json!({
        "opened": list(&sync.opened),
        "cleared": list(&sync.cleared),
        "open": list(&sync.open),
    })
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
            side: ChainSide::Before,
            prior_period_end: "2026-08-31".to_string(),
            prior_closing_minor: 100_000,
            period_start: "2026-10-01".to_string(),
            opening_minor: 125_000,
            opening_computed: false,
            gap: Some(("2026-09-01".to_string(), "2026-09-30".to_string())),
        };
        let gap = chain_json(&detail, false);
        assert_eq!(gap["reason"], "missing_statement");
        assert_eq!(gap["blocks_import"], false);
        assert_eq!(gap["side"], "before");
        assert_eq!(gap["difference"], "250.00");
        assert_eq!(gap["missing_period"]["start"], "2026-09-01");
        assert!(gap["next_step"].as_str().unwrap().contains("2026-09-30"));
        detail.gap = None;
        detail.opening_computed = true;
        detail.side = ChainSide::After;
        let mismatch = chain_json(&detail, true);
        assert_eq!(mismatch["reason"], "balance_mismatch");
        assert_eq!(mismatch["side"], "after");
        assert_eq!(mismatch["balance_sign"], "owed");
        assert_eq!(mismatch["later_statement"]["opening_source"], "computed");
        assert!(mismatch["missing_period"].is_null());
        assert!(mismatch["explanation"]
            .as_str()
            .unwrap()
            .contains("computed"));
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
        };
        let value = unsupported_json(Some(&detail));
        assert!(value["next_step"].as_str().unwrap().contains("paystub"));
        assert!(value.get("layouts").is_none());
    }
}
