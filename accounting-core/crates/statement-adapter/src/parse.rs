//! Canonical bank-statement JSON. Unknown fields are ignored.
//! Schema 1.0.0 and 1.1.0 are accepted. `transaction_date` is optional.

use serde::Deserialize;
use serde_json::Value;

use crate::balance::{parse_amount, parse_balance, Summary};
use crate::error::ImportError;

#[derive(Debug)]
pub(crate) struct StatementDoc {
    pub schema_version: String,
    pub bank: String,
    pub layout: String,
    pub accounts: Vec<ParsedAccount>,
}

#[derive(Debug)]
pub(crate) struct ParsedAccount {
    pub product: String,
    pub kind: String,
    pub account_key: String,
    pub number_last4: Option<String>,
    pub period_start: String,
    pub period_end: String,
    pub summary: Summary,
    pub transactions: Vec<ParsedTxn>,
}

#[derive(Debug)]
pub(crate) struct ParsedTxn {
    pub index: u64,
    pub transaction_id: String,
    pub section: String,
    pub date: String,
    pub transaction_date: Option<String>,
    pub check_number: Option<String>,
    pub description: String,
    pub amount: String,
    pub direction: String,
    pub amount_minor: i64,
}

impl ParsedAccount {
    /// `number_last4` when the statement prints one, otherwise `account_key`.
    pub(crate) fn map_key(&self) -> &str {
        self.number_last4
            .as_deref()
            .unwrap_or(self.account_key.as_str())
    }
}

#[derive(Debug, Deserialize)]
struct RawDoc {
    schema_version: String,
    bank: String,
    layout: String,
    #[serde(default)]
    unparsed_sections: Option<Vec<Value>>,
    accounts: Vec<RawAccount>,
}

#[derive(Debug, Deserialize)]
struct RawAccount {
    account: RawIdent,
    period: RawPeriod,
    #[serde(default)]
    summary: serde_json::Map<String, Value>,
    transactions: Vec<RawTxn>,
}

#[derive(Debug, Deserialize)]
struct RawIdent {
    product: String,
    kind: String,
    account_key: String,
    #[serde(default)]
    number_last4: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawPeriod {
    start: String,
    end: String,
}

#[derive(Debug, Deserialize)]
struct RawTxn {
    index: u64,
    transaction_id: String,
    section: String,
    date: String,
    #[serde(default)]
    transaction_date: Option<String>,
    #[serde(default)]
    check_number: Option<String>,
    description: String,
    description_lines: Vec<String>,
    amount: String,
    direction: String,
}

pub(crate) fn parse_document(json: &str) -> Result<StatementDoc, ImportError> {
    let raw: RawDoc = serde_json::from_str(json).map_err(|_| ImportError::file("schema"))?;
    if raw.schema_version != "1.0.0" && raw.schema_version != "1.1.0" {
        return Err(ImportError::file("schema_version"));
    }
    if raw.bank.is_empty() || raw.layout.is_empty() {
        return Err(ImportError::file("schema"));
    }
    if matches!(&raw.unparsed_sections, Some(items) if !items.is_empty()) {
        return Err(ImportError::file("unparsed_sections"));
    }
    if raw.accounts.is_empty() {
        return Err(ImportError::file("accounts"));
    }
    let mut accounts = Vec::with_capacity(raw.accounts.len());
    for account in raw.accounts {
        accounts.push(parse_account(account)?);
    }
    Ok(StatementDoc {
        schema_version: raw.schema_version,
        bank: raw.bank,
        layout: raw.layout,
        accounts,
    })
}

fn parse_account(raw: RawAccount) -> Result<ParsedAccount, ImportError> {
    let key = raw.account.account_key;
    if key.is_empty() || !matches!(raw.account.kind.as_str(), "deposit" | "loan" | "card") {
        return Err(ImportError::account(&key, "", "", "account"));
    }
    let (start, end) = period(&key, &raw.period)?;
    if let Some(last4) = &raw.account.number_last4 {
        if last4.len() != 4 || !last4.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(ImportError::account(&key, &start, &end, "number_last4"));
        }
    }
    let summary = parse_summary(&raw.summary)
        .map_err(|_| ImportError::account(&key, &start, &end, "summary"))?;
    let mut transactions = Vec::with_capacity(raw.transactions.len());
    for txn in raw.transactions {
        transactions.push(parse_txn(&key, &start, &end, txn)?);
    }
    transactions.sort_by_key(|txn| txn.index);
    Ok(ParsedAccount {
        product: raw.account.product,
        kind: raw.account.kind,
        account_key: key,
        number_last4: raw.account.number_last4,
        period_start: start,
        period_end: end,
        summary,
        transactions,
    })
}

fn period(key: &str, period: &RawPeriod) -> Result<(String, String), ImportError> {
    if !valid_date(&period.start) || !valid_date(&period.end) || period.start > period.end {
        return Err(ImportError::account(key, "", "", "period"));
    }
    Ok((period.start.clone(), period.end.clone()))
}

fn parse_summary(map: &serde_json::Map<String, Value>) -> Result<Summary, ()> {
    Ok(Summary {
        beginning: take_balance(map, "beginning_balance")?,
        ending: take_balance(map, "ending_balance")?,
        new_balance: take_balance(map, "new_balance")?,
    })
}

fn take_balance(map: &serde_json::Map<String, Value>, key: &str) -> Result<Option<i64>, ()> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::String(raw)) => parse_balance(raw).map(Some).ok_or(()),
        Some(_) => Err(()),
    }
}

fn parse_txn(key: &str, start: &str, end: &str, txn: RawTxn) -> Result<ParsedTxn, ImportError> {
    let fault = |column| ImportError::account(key, start, end, column);
    if !is_transaction_id(&txn.transaction_id) {
        return Err(fault("transaction_id"));
    }
    if !is_name(&txn.section) {
        return Err(fault("section"));
    }
    if !valid_date(&txn.date) {
        return Err(fault("date"));
    }
    if let Some(occurred) = &txn.transaction_date {
        if !valid_date(occurred) {
            return Err(fault("transaction_date"));
        }
    }
    if txn.description_lines.is_empty() || txn.description_lines.iter().any(|line| line.is_empty())
    {
        return Err(fault("description"));
    }
    if !matches!(txn.direction.as_str(), "credit" | "debit") {
        return Err(fault("direction"));
    }
    let Some(amount_minor) = parse_amount(&txn.amount) else {
        return Err(fault("amount"));
    };
    if amount_minor <= 0 {
        return Err(fault("amount"));
    }
    Ok(ParsedTxn {
        index: txn.index,
        transaction_id: txn.transaction_id,
        section: txn.section,
        date: txn.date,
        transaction_date: txn.transaction_date,
        check_number: txn.check_number.filter(|value| !value.is_empty()),
        description: txn.description,
        amount: txn.amount,
        direction: txn.direction,
        amount_minor,
    })
}

fn is_transaction_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn is_name(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Ok(year) = value[0..4].parse::<i32>() else {
        return false;
    };
    let Ok(month) = value[5..7].parse::<usize>() else {
        return false;
    };
    let Ok(day) = value[8..10].parse::<u32>() else {
        return false;
    };
    if !(1..=12).contains(&month) {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        0,
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    day >= 1 && day <= days[month]
}
