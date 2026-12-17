//! Pure in-memory parsers for PHH Mortgage Services and Mr. Cooper
//! (Nationstar Mortgage LLC) mortgage statement PDFs extracted via
//! `pdftotext -layout`.
//!
//! Subprocess I/O stays in [`extract_pdf_text`]; all parsing and normalization
//! into [`MortgageStatement`] (`ya-mortgage-statement/1`) is pure Rust.
//! Full loan numbers are never stored or returned: only the last 4 digits.

use std::path::Path;

use accounting_kernel::v2::days_apart;

use crate::error::AppError;
use crate::mortgage::{
    parse_date, DisbursementKind, EscrowDisbursement, MortgageStatement, StatementError, FORMAT,
    MAX_DISBURSEMENTS,
};

/// Maximum PDF file size accepted for mortgage statement import (20 MiB).
pub const MAX_PDF_BYTES: usize = 20 * 1024 * 1024;

/// Supported mortgage servicer PDF layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Servicer {
    Phh,
    MrCooper,
}

impl Servicer {
    pub fn code(self) -> &'static str {
        match self {
            Self::Phh => "phh",
            Self::MrCooper => "mr_cooper",
        }
    }
}

/// Result of parsing one mortgage statement PDF's laid-out text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPdf {
    pub servicer: Servicer,
    /// Last 4 digits only.
    pub loan_last4: String,
    /// 0..N normalized payment statements found in the Transaction Activity table.
    pub statements: Vec<MortgageStatement>,
    /// Non-payment, non-tax/insurance activity rows skipped cleanly (e.g.
    /// Principal Payment, Reversal-Payment, Escrow Deposit, Escrow Overage).
    pub skipped_activity_rows: usize,
}

/// True when `bytes` begins with the PDF file signature. Pure.
pub fn is_pdf(bytes: &[u8]) -> bool {
    bytes.starts_with(b"%PDF-")
}

/// Identify which supported servicer produced `text`, if any. Pure.
pub fn detect_servicer(text: &str) -> Option<Servicer> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("phh mortgage services") || lower.contains("www.phhmortgage.com") {
        Some(Servicer::Phh)
    } else if lower.contains("www.mrcooper.com")
        || lower.contains("mr. cooper is a brand name for nationstar mortgage")
        || (lower.contains("nationstar mortgage") && lower.contains("mortgage loan statement"))
    {
        Some(Servicer::MrCooper)
    } else {
        None
    }
}

/// Parse laid-out `pdftotext -layout` text of a PHH or Mr. Cooper mortgage
/// statement into 0..N [`MortgageStatement`] records. Pure.
pub fn parse_pdf_text(text: &str) -> Result<ParsedPdf, StatementError> {
    match detect_servicer(text) {
        Some(Servicer::Phh) => parse_phh(text),
        Some(Servicer::MrCooper) => parse_mr_cooper(text),
        None => Err(StatementError::new("unsupported_servicer", "file")),
    }
}

/// Serialize one [`MortgageStatement`] as canonical `ya-mortgage-statement/1`
/// JSON bytes (last-4 only, no full loan number or borrower details). Pure.
pub fn serialize_statement_json(s: &MortgageStatement) -> Vec<u8> {
    let fmt_cents = |cents: i64| format!("{}.{:02}", cents / 100, (cents % 100).abs());
    let mut obj = serde_json::Map::new();
    obj.insert("format".into(), serde_json::Value::String(FORMAT.into()));
    obj.insert(
        "loan_last4".into(),
        serde_json::Value::String(s.loan_last4.clone()),
    );
    obj.insert(
        "payment_date".into(),
        serde_json::Value::String(s.payment_date.clone()),
    );
    obj.insert(
        "currency".into(),
        serde_json::Value::String(s.currency.clone()),
    );
    obj.insert(
        "total".into(),
        serde_json::Value::String(fmt_cents(s.total_minor)),
    );
    obj.insert(
        "principal".into(),
        serde_json::Value::String(fmt_cents(s.principal_minor)),
    );
    obj.insert(
        "interest".into(),
        serde_json::Value::String(fmt_cents(s.interest_minor)),
    );
    if s.escrow_minor > 0 {
        obj.insert(
            "escrow".into(),
            serde_json::Value::String(fmt_cents(s.escrow_minor)),
        );
    }
    if let Some(late) = s.late_fee_minor.filter(|v| *v > 0) {
        obj.insert(
            "late_fee".into(),
            serde_json::Value::String(fmt_cents(late)),
        );
    }
    if !s.escrow_detail.is_empty() {
        let items: Vec<serde_json::Value> = s
            .escrow_detail
            .iter()
            .map(|item| {
                serde_json::json!({
                    "label": item.label,
                    "amount": fmt_cents(item.amount_minor),
                })
            })
            .collect();
        obj.insert("escrow_detail".into(), serde_json::Value::Array(items));
    }
    if !s.escrow_disbursements.is_empty() {
        let items: Vec<serde_json::Value> = s
            .escrow_disbursements
            .iter()
            .map(|d| {
                serde_json::json!({
                    "date": d.date,
                    "label": d.label,
                    "amount": fmt_cents(d.amount_minor),
                })
            })
            .collect();
        obj.insert(
            "escrow_disbursements".into(),
            serde_json::Value::Array(items),
        );
    }
    serde_json::to_vec(&serde_json::Value::Object(obj)).unwrap_or_default()
}

/// Extract laid-out text from PDF bytes via `pdftotext -layout` (using
/// `override_cmd`, else `YA_PDFTOTEXT`, else `pdftotext`).
pub fn extract_pdf_text(bytes: &[u8], override_cmd: Option<&str>) -> Result<String, AppError> {
    if bytes.len() > MAX_PDF_BYTES {
        return Err(StatementError::new("too_large", "file").into());
    }
    let command = paystub_adapter::pdftotext_command(override_cmd);
    let tmp = TempPdf::write(bytes)?;
    paystub_adapter::extract_text(&command, tmp.path()).map_err(|err| {
        let message = err.to_string();
        AppError::new(err.column(), &message)
    })
}

struct TempPdf(std::path::PathBuf);

impl TempPdf {
    fn write(bytes: &[u8]) -> Result<Self, AppError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ya-mortgage-{}-{n}.pdf", std::process::id()));
        std::fs::write(&path, bytes)
            .map_err(|_| AppError::new("file", "cannot stage temporary pdf"))?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempPdf {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// ---------------------------------------------------------------- PHH parser

fn parse_phh(text: &str) -> Result<ParsedPdf, StatementError> {
    let lines: Vec<&str> = text.lines().collect();
    let loan_last4 =
        phh_loan_last4(&lines).ok_or_else(|| StatementError::new("missing", "loan_last4"))?;
    let (stmt_year, stmt_month) = phh_statement_year_month(&lines)
        .ok_or_else(|| StatementError::new("missing", "statement_date"))?;

    let mut in_activity = false;
    let mut statements: Vec<MortgageStatement> = Vec::new();
    let mut disbursements: Vec<EscrowDisbursement> = Vec::new();
    let mut skipped_activity_rows = 0usize;

    for raw_line in &lines {
        let line = raw_line.replace('\u{000c}', "");
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.is_empty() {
            continue;
        }
        if !in_activity {
            if is_transaction_activity_heading(&lower) {
                in_activity = true;
            }
            continue;
        }
        if is_phh_section_end(&lower) {
            in_activity = false;
            continue;
        }
        if is_phh_header_line(&lower) {
            continue;
        }
        let Some((posted_date, rest_after_posted)) = take_phh_date(trimmed, stmt_year, stmt_month)
        else {
            continue;
        };
        let (received_date, rest_after_dates) =
            match take_phh_date(rest_after_posted.trim_start(), stmt_year, stmt_month) {
                Some((d, rest)) => (Some(d), rest),
                None => (None, rest_after_posted),
            };
        let amounts = extract_money_tokens(rest_after_dates);
        if amounts.len() < 7 {
            continue;
        }
        let first_amt_start = amounts[0].start;
        let desc = collapse_ws(&rest_after_dates[..first_amt_start]);
        if desc.is_empty() {
            continue;
        }
        // Take the last 7 money columns (Principal, Interest, Escrow,
        // Late Charges/Shortages/Fees, Suspense & Other, Optional Products, Total).
        let cols = &amounts[amounts.len() - 7..];
        let principal = cols[0].cents;
        let interest = cols[1].cents;
        let escrow = cols[2].cents;
        let late = cols[3].cents;
        let suspense = cols[4].cents;
        let optional = cols[5].cents;
        let total = cols[6].cents;

        if is_payment_description(&desc) {
            if principal < 0
                || interest < 0
                || escrow < 0
                || late < 0
                || suspense != 0
                || optional != 0
                || total <= 0
            {
                return Err(StatementError::new("sum", "total"));
            }
            let sum = principal
                .checked_add(interest)
                .and_then(|s| s.checked_add(escrow))
                .and_then(|s| s.checked_add(late))
                .ok_or_else(|| StatementError::new("sum", "total"))?;
            if sum != total {
                return Err(StatementError::new("sum", "total"));
            }
            statements.push(MortgageStatement {
                loan_last4: loan_last4.clone(),
                payment_date: received_date.unwrap_or(posted_date),
                currency: "USD".to_string(),
                total_minor: total,
                principal_minor: principal,
                interest_minor: interest,
                escrow_minor: escrow,
                escrow_detail: Vec::new(),
                late_fee_minor: (late > 0).then_some(late),
                escrow_disbursements: Vec::new(),
            });
        } else if let Some(kind) = DisbursementKind::of_label(&desc) {
            if principal != 0 || interest != 0 {
                skipped_activity_rows += 1;
                continue;
            }
            let amount = if escrow < 0 { -escrow } else { total.abs() };
            if amount <= 0 {
                skipped_activity_rows += 1;
                continue;
            }
            disbursements.push(EscrowDisbursement {
                date: posted_date,
                label: desc,
                amount_minor: amount,
                kind,
            });
        } else {
            skipped_activity_rows += 1;
        }
    }

    attach_disbursements(&mut statements, disbursements)?;

    Ok(ParsedPdf {
        servicer: Servicer::Phh,
        loan_last4,
        statements,
        skipped_activity_rows,
    })
}

fn phh_loan_last4(lines: &[&str]) -> Option<String> {
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("account number") {
            let after = &line[pos + "account number".len()..];
            if let Some(last4) = first_last4(after) {
                return Some(last4);
            }
        }
    }
    None
}

fn phh_statement_year_month(lines: &[&str]) -> Option<(i32, u32)> {
    for line in lines {
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("statement dated") {
            let after = line[pos + "statement dated".len()..]
                .trim_start_matches(|c: char| c == ':' || c.is_whitespace());
            if let Some((y, m)) = parse_month_name_date(after) {
                return Some((y, m));
            }
            if let Some(iso) = parse_date(after.split_whitespace().next().unwrap_or("")) {
                let y: i32 = iso[0..4].parse().ok()?;
                let m: u32 = iso[5..7].parse().ok()?;
                return Some((y, m));
            }
        }
    }
    None
}

fn parse_month_name_date(raw: &str) -> Option<(i32, u32)> {
    let mut parts = raw.split_whitespace();
    let month_word = parts.next()?.to_ascii_lowercase();
    let month = match month_word.trim_end_matches('.') {
        "january" | "jan" => 1,
        "february" | "feb" => 2,
        "march" | "mar" => 3,
        "april" | "apr" => 4,
        "may" => 5,
        "june" | "jun" => 6,
        "july" | "jul" => 7,
        "august" | "aug" => 8,
        "september" | "sep" | "sept" => 9,
        "october" | "oct" => 10,
        "november" | "nov" => 11,
        "december" | "dec" => 12,
        _ => return None,
    };
    let day_raw = parts.next()?.trim_end_matches(',');
    let day: u32 = day_raw.parse().ok()?;
    let year_raw = parts
        .next()?
        .trim_end_matches(|c: char| !c.is_ascii_digit());
    if year_raw.len() != 4 {
        return None;
    }
    let year: i32 = year_raw.parse().ok()?;
    let iso = format!("{year:04}-{month:02}-{day:02}");
    days_apart(&iso, &iso)?;
    Some((year, month))
}

fn take_phh_date(text: &str, stmt_year: i32, stmt_month: u32) -> Option<(String, &str)> {
    let token_end = text.find(|c: char| c.is_whitespace()).unwrap_or(text.len());
    let token = &text[..token_end];
    let rest = &text[token_end..];
    if let Some(iso) = parse_date(token) {
        return Some((iso, rest));
    }
    let (m_str, d_str) = token.split_once('/')?;
    if d_str.contains('/')
        || !(1..=2).contains(&m_str.len())
        || !(1..=2).contains(&d_str.len())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
        || !d_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let month: u32 = m_str.parse().ok()?;
    let day: u32 = d_str.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Dec/Jan rollover: an activity month later in the calendar year than the
    // statement month belongs to the prior year.
    let year = if month > stmt_month {
        stmt_year - 1
    } else {
        stmt_year
    };
    let iso = format!("{year:04}-{month:02}-{day:02}");
    days_apart(&iso, &iso)?;
    Some((iso, rest))
}

fn is_phh_section_end(lower: &str) -> bool {
    [
        "explanation of amount due",
        "past payments breakdown",
        "important messages",
        "important account information",
        "delinquency notice",
        "payment coupon",
        "detach and return",
        "contact us",
        "contact information",
    ]
    .iter()
    .any(|heading| lower.starts_with(heading))
}

fn is_phh_header_line(lower: &str) -> bool {
    lower.starts_with("posted")
        || lower.starts_with("date ")
        || lower == "date"
        || lower.starts_with("credited")
        || lower.starts_with("shortages")
        || lower.starts_with("fees")
}

// ---------------------------------------------------------------- Mr. Cooper parser

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CooperCol {
    Total,
    Principal,
    Interest,
    Escrow,
    Other,
}

fn parse_mr_cooper(text: &str) -> Result<ParsedPdf, StatementError> {
    let lines: Vec<&str> = text.lines().collect();
    let loan_last4 =
        cooper_loan_last4(&lines).ok_or_else(|| StatementError::new("missing", "loan_last4"))?;

    let mut in_activity = false;
    let mut columns: Vec<(CooperCol, usize)> = Vec::new();
    let mut statements: Vec<MortgageStatement> = Vec::new();
    let mut disbursements: Vec<EscrowDisbursement> = Vec::new();
    let mut skipped_activity_rows = 0usize;

    for raw_line in &lines {
        let line = raw_line.replace('\u{000c}', "");
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.is_empty() {
            continue;
        }
        if !in_activity {
            if is_transaction_activity_heading(&lower) {
                in_activity = true;
                columns.clear();
            }
            continue;
        }
        if is_cooper_section_end(&lower) {
            in_activity = false;
            continue;
        }
        if let Some(found_cols) = parse_cooper_header(&line) {
            columns = found_cols;
            continue;
        }
        let leading_ws = line.len() - line.trim_start().len();
        let Some((date, after_date_offset)) = take_full_date(&line[leading_ws..]) else {
            continue;
        };
        let rest_start = leading_ws + after_date_offset;
        let rest = &line[rest_start..];
        let tokens = extract_money_tokens(rest);
        if tokens.is_empty() {
            continue;
        }
        let desc = collapse_ws(&rest[..tokens[0].start]);
        if desc.is_empty() {
            continue;
        }

        let mapped = map_cooper_columns(&columns, rest_start, &tokens);
        let total = mapped.0;
        let principal = mapped.1;
        let interest = mapped.2;
        let escrow = mapped.3;
        let other = mapped.4;

        if is_payment_description(&desc) {
            if principal < 0 || interest < 0 || escrow < 0 || other < 0 || total <= 0 {
                return Err(StatementError::new("sum", "total"));
            }
            let sum = principal
                .checked_add(interest)
                .and_then(|s| s.checked_add(escrow))
                .and_then(|s| s.checked_add(other))
                .ok_or_else(|| StatementError::new("sum", "total"))?;
            if sum != total {
                return Err(StatementError::new("sum", "total"));
            }
            statements.push(MortgageStatement {
                loan_last4: loan_last4.clone(),
                payment_date: date,
                currency: "USD".to_string(),
                total_minor: total,
                principal_minor: principal,
                interest_minor: interest,
                escrow_minor: escrow,
                escrow_detail: Vec::new(),
                late_fee_minor: (other > 0).then_some(other),
                escrow_disbursements: Vec::new(),
            });
        } else if let Some(kind) = DisbursementKind::of_label(&desc) {
            // Wide labels (e.g. "County Tax Disbursed") can push the TOTAL token
            // rightward toward the PRINCIPAL header in pdftotext -layout.
            // When escrow is populated, prefer it; otherwise accept a 1- or 2-token
            // disbursement row whose non-zero amounts share one magnitude.
            let amount = if escrow != 0 {
                escrow.abs()
            } else if total != 0 && principal == 0 && interest == 0 {
                total.abs()
            } else if tokens.len() <= 2 {
                let mags: Vec<i64> = tokens
                    .iter()
                    .map(|t| t.cents.abs())
                    .filter(|&v| v > 0)
                    .collect();
                if !mags.is_empty() && mags.iter().all(|&v| v == mags[0]) {
                    mags[0]
                } else {
                    0
                }
            } else {
                0
            };
            if amount <= 0 {
                skipped_activity_rows += 1;
                continue;
            }
            let label: String = desc.chars().take(80).collect();
            disbursements.push(EscrowDisbursement {
                date,
                label,
                amount_minor: amount,
                kind,
            });
        } else {
            skipped_activity_rows += 1;
        }
    }

    attach_disbursements(&mut statements, disbursements)?;

    Ok(ParsedPdf {
        servicer: Servicer::MrCooper,
        loan_last4,
        statements,
        skipped_activity_rows,
    })
}

fn cooper_loan_last4(lines: &[&str]) -> Option<String> {
    for (idx, line) in lines.iter().enumerate() {
        let lower = line.to_ascii_lowercase();
        let Some(pos) = lower.find("loan number") else {
            continue;
        };
        let after = &line[pos + "loan number".len()..];
        if let Some(last4) = first_last4(after) {
            return Some(last4);
        }
        // In `-layout`, the digits often appear on the next non-empty line
        // under the `LOAN NUMBER` column heading.
        for next in lines.iter().skip(idx + 1).take(3) {
            if next.trim().is_empty() {
                continue;
            }
            if let Some(last4) = nearest_last4(next, pos) {
                return Some(last4);
            }
            break;
        }
    }
    None
}

fn parse_cooper_header(line: &str) -> Option<Vec<(CooperCol, usize)>> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("date")
        || !lower.contains("description")
        || !lower.contains("total")
        || !lower.contains("principal")
        || !lower.contains("interest")
    {
        return None;
    }
    let mut cols = Vec::new();
    for (col, word) in [
        (CooperCol::Total, "total"),
        (CooperCol::Principal, "principal"),
        (CooperCol::Interest, "interest"),
        (CooperCol::Escrow, "escrow"),
        (CooperCol::Other, "other"),
    ] {
        if let Some(pos) = lower.find(word) {
            cols.push((col, pos + word.len() / 2));
        }
    }
    cols.sort_by_key(|(_, center)| *center);
    Some(cols)
}

/// Returns `(total, principal, interest, escrow, other)` in minor units.
fn map_cooper_columns(
    columns: &[(CooperCol, usize)],
    line_offset: usize,
    tokens: &[MoneyToken],
) -> (i64, i64, i64, i64, i64) {
    let mut total = 0i64;
    let mut principal = 0i64;
    let mut interest = 0i64;
    let mut escrow = 0i64;
    let mut other = 0i64;

    if !columns.is_empty() {
        let mut used = [false; 5];
        let mut ok = true;
        let mut assigned = Vec::with_capacity(tokens.len());
        for tok in tokens {
            let tok_center = line_offset + (tok.start + tok.end) / 2;
            let best = columns
                .iter()
                .min_by_key(|(_, col_center)| col_center.abs_diff(tok_center))
                .map(|(col, _)| *col);
            let Some(col) = best else {
                ok = false;
                break;
            };
            let slot = match col {
                CooperCol::Total => 0,
                CooperCol::Principal => 1,
                CooperCol::Interest => 2,
                CooperCol::Escrow => 3,
                CooperCol::Other => 4,
            };
            if used[slot] {
                ok = false;
                break;
            }
            used[slot] = true;
            assigned.push((col, tok.cents));
        }
        if ok {
            for (col, cents) in assigned {
                match col {
                    CooperCol::Total => total = cents,
                    CooperCol::Principal => principal = cents,
                    CooperCol::Interest => interest = cents,
                    CooperCol::Escrow => escrow = cents,
                    CooperCol::Other => other = cents,
                }
            }
            return (total, principal, interest, escrow, other);
        }
    }

    // Positional fallback when headers are absent or collided.
    if let Some(t) = tokens.first() {
        total = t.cents;
    }
    if let Some(t) = tokens.get(1) {
        principal = t.cents;
    }
    if let Some(t) = tokens.get(2) {
        interest = t.cents;
    }
    if let Some(t) = tokens.get(3) {
        escrow = t.cents;
    }
    if let Some(t) = tokens.get(4) {
        other = t.cents;
    }
    (total, principal, interest, escrow, other)
}

fn take_full_date(text: &str) -> Option<(String, usize)> {
    let end = text.find(|c: char| c.is_whitespace()).unwrap_or(text.len());
    let token = &text[..end];
    let iso = parse_date(token)?;
    Some((iso, end))
}

fn is_cooper_section_end(lower: &str) -> bool {
    [
        "explanation of amount due",
        "important messages",
        "delinquency",
        "payment coupon",
        "detach",
        "contact us",
        "mr. cooper is a brand name",
        "past payments",
        "account summary",
    ]
    .iter()
    .any(|heading| lower.starts_with(heading))
}

// ---------------------------------------------------------------- shared helpers

fn is_transaction_activity_heading(lower: &str) -> bool {
    lower == "transaction activity"
        || lower.starts_with("transaction activity ")
        || lower.starts_with("transaction activity(")
}

fn is_payment_description(desc: &str) -> bool {
    matches!(
        desc.to_ascii_lowercase().as_str(),
        "payment" | "regular payment" | "monthly payment"
    )
}

fn attach_disbursements(
    statements: &mut [MortgageStatement],
    disbursements: Vec<EscrowDisbursement>,
) -> Result<(), StatementError> {
    if disbursements.len() > MAX_DISBURSEMENTS {
        return Err(StatementError::new("too_many", "escrow_disbursements"));
    }
    if disbursements.is_empty() || statements.is_empty() {
        return Ok(());
    }
    // Attach to the latest payment on the statement (tie-break: last row).
    let mut best_idx = 0;
    for (idx, stmt) in statements.iter().enumerate() {
        if stmt.payment_date >= statements[best_idx].payment_date {
            best_idx = idx;
        }
    }
    statements[best_idx].escrow_disbursements = disbursements;
    Ok(())
}

fn collapse_ws(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Find the first 4+ digit run in `text` and return its last 4 digits.
fn first_last4(text: &str) -> Option<String> {
    let mut run = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            run.push(ch);
        } else {
            if run.len() >= 4 {
                return Some(run[run.len() - 4..].to_string());
            }
            run.clear();
        }
    }
    (run.len() >= 4).then(|| run[run.len() - 4..].to_string())
}

/// Find the 4+ digit run in `line` whose starting offset is closest to `col`.
fn nearest_last4(line: &str, col: usize) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    let mut run_start: Option<usize> = None;
    let mut run = String::new();
    for (idx, ch) in line.char_indices() {
        if ch.is_ascii_digit() {
            if run_start.is_none() {
                run_start = Some(idx);
            }
            run.push(ch);
        } else {
            if let Some(start) = run_start.take() {
                if run.len() >= 4 {
                    let dist = start.abs_diff(col);
                    let last4 = run[run.len() - 4..].to_string();
                    if best.as_ref().is_none_or(|(d, _)| dist < *d) {
                        best = Some((dist, last4));
                    }
                }
            }
            run.clear();
        }
    }
    if let Some(start) = run_start {
        if run.len() >= 4 {
            let dist = start.abs_diff(col);
            let last4 = run[run.len() - 4..].to_string();
            if best.as_ref().is_none_or(|(d, _)| dist < *d) {
                best = Some((dist, last4));
            }
        }
    }
    best.map(|(_, last4)| last4)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MoneyToken {
    start: usize,
    end: usize,
    cents: i64,
}

/// Extract signed money tokens from a layout line, tolerating stray single
/// spaces inside a token (e.g. `$ 1,111.11`, `-$ 2,222.22`, `$1, 111.11`).
/// Columns in `pdftotext -layout` are separated by 2+ spaces.
fn extract_money_tokens(text: &str) -> Vec<MoneyToken> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        // Skip whitespace to find the start of a layout cell.
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let cell_start = i;
        // A layout cell continues until 2+ consecutive spaces or end of line.
        while i < len {
            if bytes[i].is_ascii_whitespace()
                && (i + 1 >= len || bytes[i + 1].is_ascii_whitespace())
            {
                break;
            }
            i += 1;
        }
        let cell_end = i;
        let cell = &text[cell_start..cell_end];
        if let Some(cents) = parse_signed_money(cell) {
            out.push(MoneyToken {
                start: cell_start,
                end: cell_end,
                cents,
            });
        } else if let Some((rel_start, cents)) = trailing_money_in_cell(cell) {
            out.push(MoneyToken {
                start: cell_start + rel_start,
                end: cell_end,
                cents,
            });
        }
    }
    out
}

fn trailing_money_in_cell(cell: &str) -> Option<(usize, i64)> {
    for (idx, _) in cell.match_indices(' ') {
        let candidate = cell[idx + 1..].trim();
        if candidate.starts_with('$')
            || candidate.starts_with("-$")
            || candidate.starts_with("$-")
            || candidate.starts_with("($")
        {
            if let Some(cents) = parse_signed_money(candidate) {
                return Some((idx + 1, cents));
            }
        }
    }
    None
}

/// Parse a signed money cell such as `$1,111.11`, `-$2,222.22`, `$-2,222.22`,
/// `($2,222.22)`, `$ 1,111.11`, or `$1, 111.11`. Requires a decimal point with
/// 2 fractional digits so plain integers in descriptions are never mistaken
/// for money columns.
fn parse_signed_money(raw: &str) -> Option<i64> {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    let (negative, inner) =
        if let Some(s) = compact.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            (true, s)
        } else if let Some(s) = compact.strip_prefix('-') {
            (true, s)
        } else {
            (false, compact.as_str())
        };
    let (negative, inner) = if let Some(s) = inner.strip_prefix('$') {
        if let Some(s2) = s.strip_prefix('-') {
            (true, s2)
        } else {
            (negative, s)
        }
    } else {
        if !inner.contains('.') {
            return None;
        }
        (negative, inner)
    };
    let (whole, frac) = inner.split_once('.')?;
    if frac.len() != 2 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if whole.is_empty() {
        return None;
    }
    let groups: Vec<&str> = whole.split(',').collect();
    let grouped_ok = groups.len() == 1
        || (!groups[0].is_empty()
            && groups[0].len() <= 3
            && groups[1..].iter().all(|g| g.len() == 3));
    if !grouped_ok || !groups.iter().all(|g| g.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let digits = groups.concat();
    if digits.is_empty() || digits.len() > 13 {
        return None;
    }
    let w: i64 = digits.parse().ok()?;
    let f: i64 = frac.parse().ok()?;
    let cents = w.checked_mul(100)?.checked_add(f)?;
    Some(if negative { -cents } else { cents })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHH_MULTI: &str = "\
PHH Mortgage Services                                     www.PHHMortgage.com
Account Number:   9012347310
Monthly mortgage statement dated: November 12, 2025

Explanation of Amount Due
Principal                                                $999.99
Interest                                                 $888.88
Escrow                                                   $777.77
Total Amount Due                                       $2,666.64

Past Payments Breakdown
                                  Paid Last Month     Paid Year to Date
Principal                              $5,555.55             $12,345.67
Interest                               $6,666.66             $23,456.78

Transaction Activity
Posted   Received/   Description        Principal ($)  Interest ($)  Escrow ($)  Late Charges, Suspense &  Optional     Total ($)
Date     Credited                                                               Shortages &   Other ($)   Products ($)
         Date                                                                   Fees ($)
 10/01   10/01       Payment              $1,111.11      $222.22      $111.11       $0.00       $0.00       $0.00      $1,444.44
 11/01   11/01       Payment              $1,111.11      $222.22      $111.11       $0.00       $0.00       $0.00      $1,444.44
 11/05               County Tax OAK COUNTY   $0.00        $0.00    -$2,222.22       $0.00       $0.00       $0.00      $2,222.22
 11/08               Hazard Insurance POL    $0.00        $0.00      -$842.00       $0.00       $0.00       $0.00        $842.00

Important Messages
Thank you for your business.
";

    #[test]
    fn phh_parses_multiple_payments_disbursements_and_ignores_other_sections() {
        let parsed = parse_pdf_text(PHH_MULTI).expect("phh");
        assert_eq!(parsed.servicer, Servicer::Phh);
        assert_eq!(parsed.loan_last4, "7310");
        assert_eq!(parsed.statements.len(), 2);
        assert_eq!(parsed.skipped_activity_rows, 0);

        let oct = &parsed.statements[0];
        assert_eq!(oct.payment_date, "2025-10-01");
        assert_eq!(oct.principal_minor, 111_111);
        assert_eq!(oct.interest_minor, 22_222);
        assert_eq!(oct.escrow_minor, 11_111);
        assert_eq!(oct.total_minor, 144_444);
        assert!(oct.escrow_disbursements.is_empty());

        let nov = &parsed.statements[1];
        assert_eq!(nov.payment_date, "2025-11-01");
        assert_eq!(nov.total_minor, 144_444);
        assert_eq!(nov.escrow_disbursements.len(), 2);
        assert_eq!(nov.escrow_disbursements[0].date, "2025-11-05");
        assert_eq!(
            nov.escrow_disbursements[0].kind,
            DisbursementKind::PropertyTax
        );
        assert_eq!(nov.escrow_disbursements[0].amount_minor, 222_222);
        assert_eq!(nov.escrow_disbursements[1].date, "2025-11-08");
        assert_eq!(
            nov.escrow_disbursements[1].kind,
            DisbursementKind::HazardInsurance
        );
        assert_eq!(nov.escrow_disbursements[1].amount_minor, 84_200);
    }

    #[test]
    fn phh_handles_dec_jan_year_rollover() {
        let text = "\
PHH Mortgage Services                                     www.PHHMortgage.com
Account Number:   8800117310
Monthly mortgage statement dated: January 12, 2026

Transaction Activity
Posted   Received/   Description        Principal ($)  Interest ($)  Escrow ($)  Late Charges, Suspense &  Optional     Total ($)
 12/01   12/01       Payment              $1,000.00      $500.00      $200.00       $0.00       $0.00       $0.00      $1,700.00
 12/18               County Tax PINE CO      $0.00        $0.00    -$1,200.00       $0.00       $0.00       $0.00      $1,200.00
 01/02   01/02       Payment              $1,005.00      $495.00      $200.00       $0.00       $0.00       $0.00      $1,700.00
";
        let parsed = parse_pdf_text(text).expect("rollover");
        assert_eq!(parsed.statements.len(), 2);
        assert_eq!(parsed.statements[0].payment_date, "2025-12-01");
        assert_eq!(parsed.statements[1].payment_date, "2026-01-02");
        assert_eq!(
            parsed.statements[1].escrow_disbursements[0].date,
            "2025-12-18"
        );
    }

    #[test]
    fn phh_zero_payment_welcome_statement_parses_cleanly() {
        let text = "\
PHH Mortgage Services                                     www.PHHMortgage.com
Account Number:   5500227310
Monthly mortgage statement dated: October 15, 2025

Transaction Activity
Posted   Received/   Description        Principal ($)  Interest ($)  Escrow ($)  Late Charges, Suspense &  Optional     Total ($)
 10/01               Initial Principal    $0.00          $0.00        $0.00         $0.00       $0.00       $0.00         $0.00
 10/01               Escrow Deposit       $0.00          $0.00      $500.00         $0.00       $0.00       $0.00       $500.00
";
        let parsed = parse_pdf_text(text).expect("zero");
        assert_eq!(parsed.loan_last4, "7310");
        assert!(parsed.statements.is_empty());
        assert_eq!(parsed.skipped_activity_rows, 2);
    }

    const COOPER_SAMPLE: &str = "\
MORTGAGE LOAN STATEMENT                                   www.mrcooper.com
STATEMENT DATE         LOAN NUMBER
10/18/2025             4400997310

EXPLANATION OF AMOUNT DUE
Principal                                                $999.99
Interest                                                 $999.99
Total Amount Due                                       $1,999.98

Summary Graphic: Principal $115.00 Interest $1,107.22

TRANSACTION ACTIVITY (09/19/2025 to 10/18/2025)
DATE         DESCRIPTION        TOTAL        PRINCIPAL      INTEREST       ESCROW      OTHER
10/01/2025   Payment         $1,234.56        $111.11     $1,111.11       $12.34
10/03/2025   Principal Payment  $200.00        $200.00
10/05/2025   County  Tax   Disbursed   -$ 1,205.00                               -$ 1,205.00
10/06/2025   Disbursement - Insurance   -$842.00                                    -$842.00
10/07/2025   Reversal-Payment  -$1,234.56    -$111.11    -$1,111.11      -$12.34
10/08/2025   Disbursement-Escrow Overage  -$50.00                                    -$50.00
10/09/2025   Payment-Int on Escrow   $1.25                                             $1.25

Mr. Cooper is a brand name for Nationstar Mortgage LLC
";

    #[test]
    fn mr_cooper_parses_payment_disbursements_and_skips_other_activity_rows() {
        let parsed = parse_pdf_text(COOPER_SAMPLE).expect("cooper");
        assert_eq!(parsed.servicer, Servicer::MrCooper);
        assert_eq!(parsed.loan_last4, "7310");
        assert_eq!(parsed.statements.len(), 1);
        // Principal Payment, Reversal-Payment, Escrow Overage, Int on Escrow
        assert_eq!(parsed.skipped_activity_rows, 4);

        let p = &parsed.statements[0];
        assert_eq!(p.payment_date, "2025-10-01");
        assert_eq!(p.total_minor, 123_456);
        assert_eq!(p.principal_minor, 11_111);
        assert_eq!(p.interest_minor, 111_111);
        assert_eq!(p.escrow_minor, 1_234);
        assert_eq!(p.late_fee_minor, None);
        assert_eq!(p.escrow_disbursements.len(), 2);
        assert_eq!(p.escrow_disbursements[0].date, "2025-10-05");
        assert_eq!(
            p.escrow_disbursements[0].kind,
            DisbursementKind::PropertyTax
        );
        assert_eq!(p.escrow_disbursements[0].amount_minor, 120_500);
        assert_eq!(p.escrow_disbursements[1].date, "2025-10-06");
        assert_eq!(
            p.escrow_disbursements[1].kind,
            DisbursementKind::HazardInsurance
        );
        assert_eq!(p.escrow_disbursements[1].amount_minor, 84_200);
    }

    #[test]
    fn mr_cooper_tolerates_stray_whitespace_in_amounts_and_roundtrips_json() {
        let text = "\
MORTGAGE LOAN STATEMENT                                   www.mrcooper.com
LOAN NUMBER: 1122334455

TRANSACTION ACTIVITY (11/01/2025 to 11/30/2025)
DATE         DESCRIPTION        TOTAL        PRINCIPAL      INTEREST       ESCROW      OTHER
11/01/2025   Payment         $ 1, 234.56      $ 111.11    $ 1,111.11      $ 12.34
Mr. Cooper is a brand name for Nationstar Mortgage LLC
";
        let parsed = parse_pdf_text(text).expect("stray ws");
        assert_eq!(parsed.loan_last4, "4455");
        assert_eq!(parsed.statements.len(), 1);
        let json = serialize_statement_json(&parsed.statements[0]);
        let reparsed = crate::mortgage::parse_statement(&json).expect("roundtrip");
        assert_eq!(reparsed, parsed.statements[0]);
    }

    #[test]
    fn phh_handles_stray_whitespace_late_fee_and_insurance_disbursement() {
        let text = "\
PHH Mortgage Services                                     www.PHHMortgage.com
Account Number:   8800117310
Monthly mortgage statement dated: September 15, 2025

Transaction Activity
Posted   Received/   Description        Principal ($)  Interest ($)  Escrow ($)  Late Charges, Suspense &  Optional     Total ($)
 09/01   09/01       Payment             $ 1,111.11     $ 222.22     $ 111.11      $ 25.00       $0.00       $0.00     $ 1,469.44
 09/10               Hazard  Insurance  ACME  INS  $0.00   $0.00   -$ 950.00       $0.00       $0.00       $0.00      $ 950.00
";
        let parsed = parse_pdf_text(text).expect("phh whitespace");
        assert_eq!(parsed.statements.len(), 1);
        let p = &parsed.statements[0];
        assert_eq!(p.payment_date, "2025-09-01");
        assert_eq!(p.total_minor, 146_944);
        assert_eq!(p.late_fee_minor, Some(2_500));
        assert_eq!(p.escrow_disbursements.len(), 1);
        assert_eq!(
            p.escrow_disbursements[0].kind,
            DisbursementKind::HazardInsurance
        );
        assert_eq!(p.escrow_disbursements[0].amount_minor, 95_000);
        // Full loan number must never appear in serialized JSON.
        let json = String::from_utf8(serialize_statement_json(p)).unwrap();
        assert!(!json.contains("8800117310"));
        assert!(json.contains("\"loan_last4\":\"7310\""));
    }

    #[test]
    fn mr_cooper_handles_zero_and_multiple_payments() {
        let zero = "\
MORTGAGE LOAN STATEMENT                                   www.mrcooper.com
STATEMENT DATE         LOAN NUMBER
11/18/2025             4400997310

TRANSACTION ACTIVITY (10/19/2025 to 11/18/2025)
DATE         DESCRIPTION        TOTAL        PRINCIPAL      INTEREST       ESCROW      OTHER
11/05/2025   Disbursement-Escrow Overage  -$50.00                                    -$50.00

Mr. Cooper is a brand name for Nationstar Mortgage LLC
";
        let parsed_zero = parse_pdf_text(zero).expect("cooper zero");
        assert!(parsed_zero.statements.is_empty());
        assert_eq!(parsed_zero.skipped_activity_rows, 1);

        let multi = "\
MORTGAGE LOAN STATEMENT                                   www.mrcooper.com
STATEMENT DATE         LOAN NUMBER
12/18/2025             4400997310

TRANSACTION ACTIVITY (10/19/2025 to 12/18/2025)
DATE         DESCRIPTION        TOTAL        PRINCIPAL      INTEREST       ESCROW      OTHER
11/01/2025   Payment         $1,234.56        $111.11     $1,111.11       $12.34
12/01/2025   Payment         $1,234.56        $112.11     $1,110.11       $12.34

Mr. Cooper is a brand name for Nationstar Mortgage LLC
";
        let parsed_multi = parse_pdf_text(multi).expect("cooper multi");
        assert_eq!(parsed_multi.statements.len(), 2);
        assert_eq!(parsed_multi.statements[0].payment_date, "2025-11-01");
        assert_eq!(parsed_multi.statements[1].payment_date, "2025-12-01");
    }

    #[test]
    fn unknown_servicer_is_refused() {
        let err =
            parse_pdf_text("Some Other Lender\nAccount Number: 1234567890\n").expect_err("unknown");
        assert_eq!(err.code, "unsupported_servicer");
    }
}
