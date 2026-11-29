//! Plain-language detail for scan and import problems the owner has to act
//! on: a statement that does not chain onto the account's history, and a
//! PDF the extractor refused. Used by `ya mcp` (tool output to the owner's
//! own agent, so amounts are included); never logged.

use serde_json::{json, Value};
use statement_adapter::{ChainDetail, UnsupportedDetail};

/// `-1234.5` style decimal for minor units (2 places).
pub fn money(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// Card and loan balances are stored as amounts owed; deposits as held.
fn balance_sign(statement_kind: &str) -> &'static str {
    match statement_kind {
        "card" | "loan" => "owed",
        _ => "held",
    }
}

/// The structured `chain` problem: what is on file, what this statement
/// says, the gap between them, why that blocks the import and what to do.
pub fn chain_json(detail: &ChainDetail, statement_kind: &str) -> Value {
    let period_start = detail.period_start.as_str();
    let difference = detail.opening_minor - detail.prior_closing_minor;
    let sign = balance_sign(statement_kind);
    let prior = format!(
        "{} on {}",
        money(detail.prior_closing_minor),
        detail.prior_period_end
    );
    let opening = format!("{} on {}", money(detail.opening_minor), period_start);
    let (reason, mut explanation, next_step) = match &detail.gap {
        Some((first, last)) => (
            "missing_statement",
            format!(
                "This statement's opening balance ({opening}) does not match the closing balance of the last statement on file for this account ({prior}), and no imported statement covers {first} to {last}. Most likely the statement for that period has not been imported yet."
            ),
            format!(
                "Ask the owner for this account's statement(s) covering {first} to {last}, scan and import them (oldest first), then import this file again. Do not change balances to force a match."
            ),
        ),
        None => (
            "balance_mismatch",
            format!(
                "This statement starts right after the last statement on file for this account, but its opening balance ({opening}) is not that statement's closing balance ({prior}); they differ by {}.",
                money(difference)
            ),
            format!(
                "Show the owner both balances and ask them to check the statement on file (ending {}) against this one: the earlier import may be from a different or corrected statement, or this file may belong to a different account with the same last 4. Do not change balances to force a match.",
                detail.prior_period_end
            ),
        ),
    };
    if detail.opening_computed {
        explanation.push_str(" This statement prints no opening balance, so it was computed from the closing balance and the transactions; a mismatch can also mean the extractor missed transactions.");
    }
    json!({
        "reason": reason,
        "blocks_import": true,
        "explanation": explanation,
        "next_step": next_step,
        "balance_sign": sign,
        "previous_statement": {
            "period_end": detail.prior_period_end,
            "closing_minor": detail.prior_closing_minor,
            "closing": money(detail.prior_closing_minor),
        },
        "this_statement": {
            "period_start": period_start,
            "opening_minor": detail.opening_minor,
            "opening": money(detail.opening_minor),
            "opening_source": if detail.opening_computed { "computed" } else { "printed" },
        },
        "difference_minor": difference,
        "difference": money(difference),
        "missing_period": detail.gap.as_ref().map(|(start, end)| json!({ "start": start, "end": end })),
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
            prior_period_end: "2026-08-31".to_string(),
            prior_closing_minor: 100_000,
            period_start: "2026-10-01".to_string(),
            opening_minor: 125_000,
            opening_computed: false,
            gap: Some(("2026-09-01".to_string(), "2026-09-30".to_string())),
        };
        let gap = chain_json(&detail, "deposit");
        assert_eq!(gap["reason"], "missing_statement");
        assert_eq!(gap["difference"], "250.00");
        assert_eq!(gap["missing_period"]["start"], "2026-09-01");
        assert!(gap["next_step"].as_str().unwrap().contains("2026-09-30"));
        detail.gap = None;
        detail.opening_computed = true;
        let mismatch = chain_json(&detail, "card");
        assert_eq!(mismatch["reason"], "balance_mismatch");
        assert_eq!(mismatch["balance_sign"], "owed");
        assert_eq!(mismatch["this_statement"]["opening_source"], "computed");
        assert!(mismatch["missing_period"].is_null());
        assert!(mismatch["explanation"]
            .as_str()
            .unwrap()
            .contains("computed"));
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
