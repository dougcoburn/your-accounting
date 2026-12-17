//! Mortgage-statement split recipes (slice 11).
//!
//! A servicer statement is evidence. It is imported in the minimal synthetic
//! format ya-mortgage-statement/1 (JSON, or one of two plain-text layouts),
//! stored with the loan's entity through the kernel's evidence store, and
//! linked to the bank debit it explains: same amount, within
//! MORTGAGE_WINDOW_DAYS days, exactly one candidate. A tie refuses the import
//! and writes nothing. Statement lines are never combined: one statement
//! explains one bank debit.
//!
//! The mortgage_payment recipe has one resolution per loan: principal posts to
//! the loan's liability ledger, interest to a mortgage interest expense,
//! escrow to an escrow asset or expense chosen per loan, and a late fee to an
//! expense (else the group is flagged). Per-loan choices are recipe defaults
//! (registry.sqlite, recipe mortgage_payment, slot "<slot>.<loan id>").
//!
//! Leg sources rank: the reviewer's edits (override), then statement evidence,
//! then a Monarch split (2025 scaffolding only), then legs anticipated from the
//! loan's last statement (interest and escrow carried, the remainder on
//! principal). Anything but evidence is unresolved: it never commits until the
//! reviewer edits or accepts the legs. Every leg set must sum exactly to the
//! payment in integer cents.
//!
//! Everything here except the kernel and file functions is pure. Nothing here
//! logs; errors name a code and a column, never an amount.

use std::collections::{BTreeMap, BTreeSet};

use accounting_kernel::v2::{
    days_apart, evidence_bytes, evidence_documents, match_observations, normalize_payee,
    EvidenceTarget, Kernel, MarkerLinkRow, MatchObservation, MortgageEventRow, NewEvidence,
};
use accounting_recipes::v2::{within_window, EscrowDisbursementPart, MORTGAGE_WINDOW_DAYS};
use serde_json::Value;

use crate::error::AppError;
use crate::paycheck::{resolve, AccountRow, Choices, SlotChoice, SlotTarget};

/// Media type of a stored mortgage statement document.
pub const MEDIA_TYPE: &str = "application/vnd.ya.mortgage-statement";
/// The JSON form's format tag.
pub const FORMAT: &str = "ya-mortgage-statement/1";
/// Larger files are refused before parsing.
pub const MAX_BYTES: usize = 64 * 1024;
/// At most this many legs on one payment (edits included).
pub const MAX_LEGS: usize = 12;
/// Anticipation looks at the next monthly debit after the last statement.
pub const ANTICIPATE_DAYS: (i64, i64) = (20, 40);
/// Media type of the marker that records one escrow disbursement as posted.
pub const DISBURSEMENT_MEDIA_TYPE: &str = "application/vnd.ya.escrow-disbursement";
/// At most this many disbursements on one statement.
pub const MAX_DISBURSEMENTS: usize = 12;

// ---------------------------------------------------------------- statement

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscrowItem {
    pub label: String,
    pub amount_minor: i64,
}

/// What a disbursement paid out of escrow was for. Decided from its label;
/// a label that fits neither (or both) is refused, never guessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DisbursementKind {
    PropertyTax,
    HazardInsurance,
}

impl DisbursementKind {
    pub const ALL: [DisbursementKind; 2] = [Self::PropertyTax, Self::HazardInsurance];

    /// Also the per-loan slot name.
    pub fn code(self) -> &'static str {
        match self {
            Self::PropertyTax => "property_tax",
            Self::HazardInsurance => "hazard_insurance",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PropertyTax => "Property tax",
            Self::HazardInsurance => "Hazard insurance",
        }
    }

    pub fn of_label(label: &str) -> Option<Self> {
        let lower = label.to_ascii_lowercase();
        let tax = lower.contains("tax");
        let insurance = lower.contains("insurance") || lower.contains("hazard");
        match (tax, insurance) {
            (true, false) => Some(Self::PropertyTax),
            (false, true) => Some(Self::HazardInsurance),
            _ => None,
        }
    }
}

/// One payment the servicer made out of escrow (to the county, an insurer).
/// It is not part of the borrower's payment legs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscrowDisbursement {
    /// YYYY-MM-DD.
    pub date: String,
    pub label: String,
    pub amount_minor: i64,
    pub kind: DisbursementKind,
}

/// One servicer statement's payment, normalized. Integer cents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MortgageStatement {
    pub loan_last4: String,
    /// YYYY-MM-DD.
    pub payment_date: String,
    pub currency: String,
    pub total_minor: i64,
    pub principal_minor: i64,
    pub interest_minor: i64,
    pub escrow_minor: i64,
    pub escrow_detail: Vec<EscrowItem>,
    pub late_fee_minor: Option<i64>,
    /// Payments the servicer made out of escrow, if the statement lists any.
    pub escrow_disbursements: Vec<EscrowDisbursement>,
}

/// Why a statement does not parse. code and column only, never a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatementError {
    pub code: &'static str,
    pub column: &'static str,
}

impl StatementError {
    pub(crate) fn new(code: &'static str, column: &'static str) -> Self {
        Self { code, column }
    }
}

impl From<StatementError> for AppError {
    fn from(err: StatementError) -> Self {
        AppError::new(
            "mortgage_statement",
            format!("code={} column={}", err.code, err.column),
        )
    }
}

/// A money amount: optional $, optional thousands commas, up to two decimals.
/// Negative or malformed text is None. Pure.
pub fn parse_money(raw: &str) -> Option<i64> {
    let text = raw.trim();
    let text = text.strip_prefix('$').unwrap_or(text).trim();
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() || frac.len() > 2 || !frac.bytes().all(|b| b.is_ascii_digit()) {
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
    let whole: i64 = digits.parse().ok()?;
    let frac: i64 = match frac.len() {
        0 => 0,
        1 => frac.parse::<i64>().ok()? * 10,
        _ => frac.parse().ok()?,
    };
    whole.checked_mul(100)?.checked_add(frac)
}

/// YYYY-MM-DD or MM/DD/YYYY to YYYY-MM-DD. Pure.
pub fn parse_date(raw: &str) -> Option<String> {
    let text = raw.trim();
    let (y, m, d) = if let Some((m, rest)) = text.split_once('/') {
        let (d, y) = rest.split_once('/')?;
        (y, m, d)
    } else {
        let mut parts = text.split('-');
        let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        (y, m, d)
    };
    let num = |s: &str, len: std::ops::RangeInclusive<usize>| -> Option<u32> {
        if !len.contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    let (y, m, d) = (num(y, 4..=4)?, num(m, 1..=2)?, num(d, 1..=2)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let out = format!("{y:04}-{m:02}-{d:02}");
    days_apart(&out, &out)?;
    Some(out)
}

fn last4_of(raw: &str) -> Option<String> {
    let mut digits: Vec<char> = raw
        .trim()
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.len() < 4 {
        return None;
    }
    digits.truncate(4);
    Some(digits.into_iter().rev().collect())
}

/// Parse a statement: JSON (ya-mortgage-statement/1) or a text layout.
/// Validates that principal + interest + escrow + late fee == total and that
/// any escrow detail sums to escrow. Pure.
pub fn parse_statement(bytes: &[u8]) -> Result<MortgageStatement, StatementError> {
    if bytes.len() > MAX_BYTES {
        return Err(StatementError::new("too_large", "file"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| StatementError::new("not_text", "file"))?;
    let body: Vec<&str> = text
        .trim_start_matches('\u{feff}')
        .lines()
        .skip_while(|line| {
            let t = line.trim();
            t.is_empty() || t.starts_with("//") || t.starts_with('#')
        })
        .collect();
    if body
        .first()
        .is_some_and(|line| line.trim_start().starts_with('{'))
    {
        parse_json(&body.join("\n"))
    } else {
        parse_text(&body)
    }
}

fn parse_json(text: &str) -> Result<MortgageStatement, StatementError> {
    let value: Value =
        serde_json::from_str(text).map_err(|_| StatementError::new("json", "file"))?;
    let object = value
        .as_object()
        .ok_or_else(|| StatementError::new("json", "file"))?;
    if object.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(StatementError::new("format", "format"));
    }
    let text_field = |name: &'static str| -> Result<Option<&str>, StatementError> {
        match object.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(StatementError::new("type", name)),
        }
    };
    let money = |name: &'static str| -> Result<Option<i64>, StatementError> {
        text_field(name)?
            .map(|raw| parse_money(raw).ok_or_else(|| StatementError::new("amount", name)))
            .transpose()
    };
    let required = |name: &'static str, v: Option<i64>| -> Result<i64, StatementError> {
        v.ok_or_else(|| StatementError::new("missing", name))
    };
    let last4 = text_field("loan_last4")?
        .filter(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| StatementError::new("missing", "loan_last4"))?;
    let date = text_field("payment_date")?
        .and_then(parse_date)
        .ok_or_else(|| StatementError::new("missing", "payment_date"))?;
    let currency = text_field("currency")?.unwrap_or("USD");
    if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(StatementError::new("currency", "currency"));
    }
    let mut detail = Vec::new();
    match object.get("escrow_detail") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                let label = item
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 80)
                    .ok_or_else(|| StatementError::new("missing", "escrow_detail.label"))?;
                let amount = item
                    .get("amount")
                    .and_then(Value::as_str)
                    .and_then(parse_money)
                    .ok_or_else(|| StatementError::new("amount", "escrow_detail.amount"))?;
                detail.push(EscrowItem {
                    label: label.to_string(),
                    amount_minor: amount,
                });
            }
        }
        Some(_) => return Err(StatementError::new("type", "escrow_detail")),
    }
    let mut disbursements = Vec::new();
    match object.get("escrow_disbursements") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                let field = |name: &str| item.get(name).and_then(Value::as_str);
                let date = field("date")
                    .ok_or_else(|| StatementError::new("missing", "escrow_disbursements"))?;
                let label = field("label")
                    .ok_or_else(|| StatementError::new("missing", "escrow_disbursements"))?;
                let amount = field("amount")
                    .and_then(parse_money)
                    .ok_or_else(|| StatementError::new("amount", "escrow_disbursements"))?;
                disbursements.push(make_disbursement(date, label, amount)?);
            }
        }
        Some(_) => return Err(StatementError::new("type", "escrow_disbursements")),
    }
    finish(MortgageStatement {
        loan_last4: last4.to_string(),
        payment_date: date,
        currency: currency.to_string(),
        total_minor: required("total", money("total")?)?,
        principal_minor: required("principal", money("principal")?)?,
        interest_minor: required("interest", money("interest")?)?,
        escrow_minor: money("escrow")?.unwrap_or(0),
        escrow_detail: detail,
        late_fee_minor: money("late_fee")?,
        escrow_disbursements: disbursements,
    })
}

fn make_disbursement(
    date: &str,
    label: &str,
    amount: i64,
) -> Result<EscrowDisbursement, StatementError> {
    let date =
        parse_date(date).ok_or_else(|| StatementError::new("date", "escrow_disbursements"))?;
    let label = label.trim();
    if label.is_empty() || label.len() > 80 || amount <= 0 {
        return Err(StatementError::new("amount", "escrow_disbursements"));
    }
    let kind = DisbursementKind::of_label(label)
        .ok_or_else(|| StatementError::new("disbursement_kind", "escrow_disbursements"))?;
    Ok(EscrowDisbursement {
        date,
        label: label.to_string(),
        amount_minor: amount,
        kind,
    })
}

/// "label ... amount": the last token must be money with a decimal point.
fn split_amount(line: &str) -> Option<(&str, i64)> {
    let trimmed = line.trim_end();
    let at = trimmed.rfind(|c: char| c.is_whitespace() || c == ':')?;
    let token = &trimmed[at + 1..];
    if !token.contains('.') {
        return None;
    }
    let amount = parse_money(token)?;
    let label = trimmed[..at].trim().trim_end_matches(':').trim();
    (!label.is_empty()).then_some((label, amount))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Header,
    Payment,
    Escrow,
    Disbursement,
}

fn set_once(
    slot: &mut Option<i64>,
    value: i64,
    column: &'static str,
) -> Result<(), StatementError> {
    if slot.is_some() {
        return Err(StatementError::new("duplicate", column));
    }
    *slot = Some(value);
    Ok(())
}

fn parse_text(lines: &[&str]) -> Result<MortgageStatement, StatementError> {
    let mut section = Section::Header;
    let (mut last4, mut date) = (None, None);
    let (mut total, mut principal, mut interest, mut escrow, mut fee) =
        (None, None, None, None, None);
    let mut detail = Vec::new();
    let mut disbursements = Vec::new();
    for raw in lines {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("loan number:")
            .or_else(|| lower.strip_prefix("loan ending in"))
        {
            last4 =
                Some(last4_of(rest).ok_or_else(|| StatementError::new("missing", "loan_last4"))?);
            continue;
        }
        if let Some(rest) = lower
            .strip_prefix("payment date:")
            .or_else(|| lower.strip_prefix("payment received on:"))
        {
            date =
                Some(parse_date(rest).ok_or_else(|| StatementError::new("date", "payment_date"))?);
            continue;
        }
        let Some((label, amount)) = split_amount(line) else {
            if lower.contains("escrow") && lower.contains("disbursement") {
                section = Section::Disbursement;
            } else if lower.contains("escrow")
                && (lower.contains("detail") || lower.contains("breakdown"))
            {
                section = Section::Escrow;
            } else if lower.contains("payment")
                && (lower.contains("breakdown") || lower.contains("explanation"))
            {
                section = Section::Payment;
            }
            continue;
        };
        let label_lower = label.to_ascii_lowercase();
        match section {
            Section::Header => {}
            Section::Disbursement => {
                let (date, rest) = label
                    .split_once(char::is_whitespace)
                    .ok_or_else(|| StatementError::new("date", "escrow_disbursements"))?;
                disbursements.push(make_disbursement(date, rest, amount)?);
            }
            Section::Escrow => detail.push(EscrowItem {
                label: label.chars().take(80).collect(),
                amount_minor: amount,
            }),
            Section::Payment => {
                if label_lower.contains("fee") || label_lower.contains("late charge") {
                    set_once(&mut fee, amount, "late_fee")?;
                } else if label_lower.starts_with("principal") {
                    set_once(&mut principal, amount, "principal")?;
                } else if label_lower.starts_with("interest") {
                    set_once(&mut interest, amount, "interest")?;
                } else if label_lower.starts_with("escrow") {
                    set_once(&mut escrow, amount, "escrow")?;
                } else if label_lower.starts_with("total") {
                    set_once(&mut total, amount, "total")?;
                } else {
                    return Err(StatementError::new("unknown_line", "payment"));
                }
            }
        }
    }
    finish(MortgageStatement {
        loan_last4: last4.ok_or_else(|| StatementError::new("missing", "loan_last4"))?,
        payment_date: date.ok_or_else(|| StatementError::new("missing", "payment_date"))?,
        currency: "USD".to_string(),
        total_minor: total.ok_or_else(|| StatementError::new("missing", "total"))?,
        principal_minor: principal.ok_or_else(|| StatementError::new("missing", "principal"))?,
        interest_minor: interest.ok_or_else(|| StatementError::new("missing", "interest"))?,
        escrow_minor: escrow.unwrap_or(0),
        escrow_detail: detail,
        late_fee_minor: fee,
        escrow_disbursements: disbursements,
    })
}

fn finish(mut s: MortgageStatement) -> Result<MortgageStatement, StatementError> {
    if s.total_minor <= 0 {
        return Err(StatementError::new("amount", "total"));
    }
    if s.late_fee_minor == Some(0) {
        s.late_fee_minor = None;
    }
    let sum = [
        s.principal_minor,
        s.interest_minor,
        s.escrow_minor,
        s.late_fee_minor.unwrap_or(0),
    ]
    .iter()
    .try_fold(0i64, |acc, v| acc.checked_add(*v))
    .ok_or_else(|| StatementError::new("amount", "total"))?;
    if sum != s.total_minor {
        return Err(StatementError::new("sum", "total"));
    }
    if s.escrow_disbursements.len() > MAX_DISBURSEMENTS {
        return Err(StatementError::new("too_many", "escrow_disbursements"));
    }
    if !s.escrow_detail.is_empty() {
        let detail = s
            .escrow_detail
            .iter()
            .try_fold(0i64, |acc, item| acc.checked_add(item.amount_minor))
            .ok_or_else(|| StatementError::new("amount", "escrow_detail"))?;
        if detail != s.escrow_minor {
            return Err(StatementError::new("sum", "escrow_detail"));
        }
    }
    Ok(s)
}

// ---------------------------------------------------------------- matching

/// A cash-account outflow a statement may explain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Debit {
    pub id: String,
    pub financial_account_id: String,
    pub occurred_date: String,
    pub amount_minor: i64,
    pub currency: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebitMatch {
    One(String),
    Unmatched,
    /// How many debits fit equally. Nothing is linked.
    Tie(usize),
}

/// The one debit a statement explains: same currency, amount equal to the
/// statement total, within MORTGAGE_WINDOW_DAYS of the payment date, and not
/// taken by another statement. Never a sum of debits. Pure.
pub fn match_debit(
    statement: &MortgageStatement,
    debits: &[Debit],
    taken: &BTreeSet<String>,
) -> DebitMatch {
    let hits: Vec<&Debit> = debits
        .iter()
        .filter(|d| !taken.contains(&d.id))
        .filter(|d| d.currency == statement.currency && d.amount_minor == statement.total_minor)
        .filter(|d| {
            within_window(
                &statement.payment_date,
                &d.occurred_date,
                MORTGAGE_WINDOW_DAYS,
            )
        })
        .collect();
    match hits.as_slice() {
        [] => DebitMatch::Unmatched,
        [one] => DebitMatch::One(one.id.clone()),
        many => DebitMatch::Tie(many.len()),
    }
}

/// Does a debit look like the next payment after the loan's last statement:
/// same bank account as that statement's debit, 20 to 40 days later, and
/// within 10% of its total? Pure.
pub fn anticipates(last: &MortgageStatement, last_account: &str, debit: &Debit) -> bool {
    let Some(days) = days_apart(&last.payment_date, &debit.occurred_date) else {
        return false;
    };
    debit.financial_account_id == last_account
        && debit.currency == last.currency
        && (ANTICIPATE_DAYS.0..=ANTICIPATE_DAYS.1).contains(&days)
        && (debit.amount_minor - last.total_minor).abs() * 10 <= last.total_minor
}

// ---------------------------------------------------------------- legs

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LegRole {
    Principal,
    Interest,
    Escrow,
    LateFee,
    Other,
}

impl LegRole {
    pub const ALL: [LegRole; 5] = [
        Self::Principal,
        Self::Interest,
        Self::Escrow,
        Self::LateFee,
        Self::Other,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::Principal => "principal",
            Self::Interest => "interest",
            Self::Escrow => "escrow",
            Self::LateFee => "late_fee",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Principal => "Principal",
            Self::Interest => "Interest",
            Self::Escrow => "Escrow",
            Self::LateFee => "Late fee",
            Self::Other => "Other",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.code() == code)
    }
}

/// Where a proposed leg came from. Order is rank: an earlier source wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LegSource {
    Override,
    Evidence,
    MonarchHint,
    Anticipated,
}

impl LegSource {
    pub fn code(self) -> &'static str {
        match self {
            Self::Override => "override",
            Self::Evidence => "evidence",
            Self::MonarchHint => "monarch_hint",
            Self::Anticipated => "anticipated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedLeg {
    pub role: LegRole,
    /// Ledger account id; None while unresolved.
    pub account_id: Option<String>,
    pub amount_minor: i64,
    pub source: LegSource,
    /// The Monarch category of a Monarch-hint leg (page only); empty otherwise.
    pub note: String,
}

/// The ledger account each role posts to for one loan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoleAccounts {
    pub principal: Option<String>,
    pub interest: Option<String>,
    pub escrow: Option<String>,
    pub late_fee: Option<String>,
}

impl RoleAccounts {
    pub fn get(&self, role: LegRole) -> Option<String> {
        match role {
            LegRole::Principal => self.principal.clone(),
            LegRole::Interest => self.interest.clone(),
            LegRole::Escrow => self.escrow.clone(),
            LegRole::LateFee => self.late_fee.clone(),
            LegRole::Other => None,
        }
    }
}

fn role_legs(
    parts: &[(LegRole, i64)],
    accounts: &RoleAccounts,
    source: LegSource,
) -> Vec<ProposedLeg> {
    parts
        .iter()
        .filter(|(_, amount)| *amount != 0)
        .map(|(role, amount)| ProposedLeg {
            role: *role,
            account_id: accounts.get(*role),
            amount_minor: *amount,
            source,
            note: String::new(),
        })
        .collect()
}

/// The legs a statement proves: principal, interest, escrow, late fee (zero
/// legs dropped). They sum to the statement total. Pure.
pub fn evidence_legs(statement: &MortgageStatement, accounts: &RoleAccounts) -> Vec<ProposedLeg> {
    role_legs(
        &[
            (LegRole::Principal, statement.principal_minor),
            (LegRole::Interest, statement.interest_minor),
            (LegRole::Escrow, statement.escrow_minor),
            (LegRole::LateFee, statement.late_fee_minor.unwrap_or(0)),
        ],
        accounts,
        LegSource::Evidence,
    )
}

/// Legs for a payment with no statement yet: interest and escrow from the
/// loan's last statement, the remainder on principal. No late fee is carried.
/// Refuses anticipate_short when the remainder is not positive. Pure.
pub fn anticipated_legs(
    last: &MortgageStatement,
    payment_minor: i64,
    accounts: &RoleAccounts,
) -> Result<Vec<ProposedLeg>, &'static str> {
    let carried = last.interest_minor + last.escrow_minor;
    let principal = payment_minor - carried;
    if principal <= 0 {
        return Err("anticipate_short");
    }
    Ok(role_legs(
        &[
            (LegRole::Principal, principal),
            (LegRole::Interest, last.interest_minor),
            (LegRole::Escrow, last.escrow_minor),
        ],
        accounts,
        LegSource::Anticipated,
    ))
}

/// The role a Monarch split category names, by word: interest, escrow (or
/// tax, insurance), principal, late fee; anything else is Other. Pure.
pub fn monarch_role(category: &str) -> LegRole {
    let name = normalize_payee(category);
    if name.contains("interest") {
        LegRole::Interest
    } else if name.contains("escrow") || name.contains("tax") || name.contains("insurance") {
        LegRole::Escrow
    } else if name.contains("principal") {
        LegRole::Principal
    } else if name.contains("late") || name.contains("fee") {
        LegRole::LateFee
    } else {
        LegRole::Other
    }
}

/// One leg per Monarch split row (category, amount). Pure.
pub fn monarch_legs(rows: &[(String, i64)], accounts: &RoleAccounts) -> Vec<ProposedLeg> {
    rows.iter()
        .map(|(category, amount)| {
            let role = monarch_role(category);
            ProposedLeg {
                role,
                account_id: accounts.get(role),
                amount_minor: *amount,
                source: LegSource::MonarchHint,
                note: category.clone(),
            }
        })
        .collect()
}

/// The best-ranked leg set present: evidence, then a Monarch split, then
/// anticipated. Edits are applied on top by the caller. Pure.
pub fn rank_legs(
    evidence: Option<Vec<ProposedLeg>>,
    monarch: Option<Vec<ProposedLeg>>,
    anticipated: Option<Vec<ProposedLeg>>,
) -> Option<(LegSource, Vec<ProposedLeg>)> {
    evidence
        .map(|legs| (LegSource::Evidence, legs))
        .or_else(|| monarch.map(|legs| (LegSource::MonarchHint, legs)))
        .or_else(|| anticipated.map(|legs| (LegSource::Anticipated, legs)))
}

/// Do a Monarch split's row amounts equal the recipe's leg amounts (as a
/// multiset)? Signs are ignored. Pure.
pub fn split_agrees(monarch: &[i64], recipe: &[i64]) -> bool {
    let norm = |values: &[i64]| {
        let mut out: Vec<i64> = values.iter().map(|v| v.abs()).collect();
        out.sort_unstable();
        out
    };
    !monarch.is_empty() && norm(monarch) == norm(recipe)
}

// ---------------------------------------------------------------- edits

/// One row of the leg editor, as typed. amount stays text so the page shows
/// what was entered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegEdit {
    pub role: LegRole,
    pub account_id: Option<String>,
    pub amount: String,
}

impl LegEdit {
    pub fn from_leg(leg: &ProposedLeg) -> Self {
        Self {
            role: leg.role,
            account_id: leg.account_id.clone(),
            amount: crate::scan_detail::money(leg.amount_minor),
        }
    }
}

/// Remove the row at index remove, then append an empty Other row when add.
/// Capped at MAX_LEGS rows. Pure.
pub fn edit_legs(mut edits: Vec<LegEdit>, remove: Option<usize>, add: bool) -> Vec<LegEdit> {
    if let Some(index) = remove.filter(|i| *i < edits.len()) {
        edits.remove(index);
    }
    if add && edits.len() < MAX_LEGS {
        edits.push(LegEdit {
            role: LegRole::Other,
            account_id: None,
            amount: String::new(),
        });
    }
    edits.truncate(MAX_LEGS);
    edits
}

/// Why a leg set cannot commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegProblem {
    NoLegs,
    /// Row index with no account.
    Account(usize),
    /// Row index whose amount is not a positive money amount.
    Amount(usize),
    /// The legs' sum and the payment differ.
    Sum {
        legs_minor: i64,
        payment_minor: i64,
    },
}

impl LegProblem {
    pub fn code(self) -> &'static str {
        match self {
            Self::NoLegs => "leg_none",
            Self::Account(_) => "leg_account",
            Self::Amount(_) => "leg_amount",
            Self::Sum { .. } => "leg_sum",
        }
    }
}

/// (account, amount) of every leg, or the first problem. The legs must sum
/// exactly to the payment. Pure.
pub fn check_legs(
    payment_minor: i64,
    legs: &[ProposedLeg],
) -> Result<Vec<(String, i64)>, LegProblem> {
    let rows: Vec<(Option<&str>, Option<i64>)> = legs
        .iter()
        .map(|leg| (leg.account_id.as_deref(), Some(leg.amount_minor)))
        .collect();
    check_rows(payment_minor, &rows)
}

/// check_legs for typed edits. Pure.
pub fn check_edits(
    payment_minor: i64,
    edits: &[LegEdit],
) -> Result<Vec<(String, i64)>, LegProblem> {
    let rows: Vec<(Option<&str>, Option<i64>)> = edits
        .iter()
        .map(|edit| (edit.account_id.as_deref(), parse_money(&edit.amount)))
        .collect();
    check_rows(payment_minor, &rows)
}

fn check_rows(
    payment_minor: i64,
    rows: &[(Option<&str>, Option<i64>)],
) -> Result<Vec<(String, i64)>, LegProblem> {
    if rows.is_empty() {
        return Err(LegProblem::NoLegs);
    }
    let mut out = Vec::with_capacity(rows.len());
    let mut sum = 0i64;
    for (index, (account, amount)) in rows.iter().enumerate() {
        let amount = amount.filter(|a| *a > 0).ok_or(LegProblem::Amount(index))?;
        sum = sum.checked_add(amount).ok_or(LegProblem::Amount(index))?;
        let account = account
            .filter(|a| !a.is_empty())
            .ok_or(LegProblem::Account(index))?;
        out.push((account.to_string(), amount));
    }
    if sum != payment_minor {
        return Err(LegProblem::Sum {
            legs_minor: sum,
            payment_minor,
        });
    }
    Ok(out)
}

/// The edits as override legs (an unparseable amount counts as zero). Pure.
pub fn legs_from_edits(edits: &[LegEdit]) -> Vec<ProposedLeg> {
    edits
        .iter()
        .map(|edit| ProposedLeg {
            role: edit.role,
            account_id: edit.account_id.clone(),
            amount_minor: parse_money(&edit.amount).unwrap_or(0),
            source: LegSource::Override,
            note: String::new(),
        })
        .collect()
}

// ---------------------------------------------------------------- per-loan slots

/// Per-loan resolution slots: (slot, label).
pub const SLOTS: [(&str, &str); 5] = [
    ("interest", "Mortgage interest (expense)"),
    ("escrow", "Escrow (the loan's escrow asset, or an expense)"),
    ("late_fee", "Late fee (expense)"),
    ("property_tax", "Property tax paid from escrow (expense)"),
    (
        "hazard_insurance",
        "Hazard insurance paid from escrow (expense)",
    ),
];

/// Slots that appear only when the payment needs them.
const CONDITIONAL_SLOTS: [&str; 3] = ["late_fee", "property_tax", "hazard_insurance"];

/// Names that anticipate an expense slot's account when exactly one candidate
/// has it. Escrow has no name rule: see escrow_default.
const ANTICIPATED_NAMES: [(&str, &str); 4] = [
    ("interest", "Mortgage interest"),
    ("late_fee", "Late fees"),
    ("property_tax", "Property tax"),
    ("hazard_insurance", "Hazard insurance"),
];

pub fn valid_slot(slot: &str) -> bool {
    SLOTS.iter().any(|(name, _)| *name == slot)
}

/// The registry slot that stores one loan's choice: "<slot>.<loan id>".
pub fn default_slot(slot: &str, loan_id: &str) -> String {
    format!("{slot}.{loan_id}")
}

/// One loan's saved choices, keyed by bare slot. Pure.
pub fn loan_defaults(all: &Choices, loan_id: &str) -> Choices {
    all.iter()
        .filter_map(|(key, value)| {
            let (slot, loan) = key.split_once('.')?;
            (loan == loan_id && valid_slot(slot)).then(|| (slot.to_string(), value.clone()))
        })
        .collect()
}

fn named(candidates: &[(String, String)], name: &str) -> Option<String> {
    let wanted = normalize_payee(name);
    let mut hits = candidates
        .iter()
        .filter(|(_, candidate)| normalize_payee(candidate) == wanted);
    let first = hits.next()?;
    hits.next().is_none().then(|| first.0.clone())
}

const GENERIC_LOAN_WORDS: [&str; 5] = ["mortgage", "loan", "home", "house", "escrow"];

/// The loan's escrow asset account, found deterministically: among the asset
/// accounts whose name has the word "escrow", the only one, else the only one
/// whose name also has the loan's last 4 or the loan's own name words (the
/// name without generic words such as mortgage or loan). Otherwise None: the
/// reviewer picks, and may save the pick for the loan. An expense account
/// never wins here, whatever its name. Pure.
pub fn escrow_default(escrow_assets: &[(String, String)], loan: &Loan) -> Option<String> {
    let escrow_named: Vec<&(String, String)> = escrow_assets
        .iter()
        .filter(|(_, name)| name.to_ascii_lowercase().contains("escrow"))
        .collect();
    if let [only] = escrow_named.as_slice() {
        return Some(only.0.clone());
    }
    let key: Vec<String> = loan
        .name
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty() && !GENERIC_LOAN_WORDS.contains(w))
        .map(str::to_string)
        .collect();
    let narrowed: Vec<&&(String, String)> = escrow_named
        .iter()
        .filter(|(_, name)| {
            let lower = name.to_ascii_lowercase();
            loan.last4.as_deref().is_some_and(|l4| lower.contains(l4))
                || (!key.is_empty() && key.iter().all(|w| lower.contains(w.as_str())))
        })
        .collect();
    match narrowed.as_slice() {
        [one] => Some(one.0.clone()),
        _ => None,
    }
}

/// Resolve interest and escrow, plus each slot named in extras (late_fee,
/// property_tax, hazard_insurance) for one loan: override, else the loan's
/// saved default, else the default (escrow: escrow_default, the loan's escrow
/// asset; an expense: the one account with the anticipated name), else
/// unresolved. expense is every expense leaf; escrow_assets the ledger
/// accounts that may hold escrow. Pure.
pub fn slot_choices(
    expense: &[(String, String)],
    escrow_assets: &[(String, String)],
    extras: &[&str],
    escrow_default: Option<&str>,
    defaults: &Choices,
    overrides: &Choices,
) -> Vec<SlotChoice> {
    let mut out = Vec::new();
    for (slot, label) in SLOTS {
        if CONDITIONAL_SLOTS.contains(&slot) && !extras.contains(&slot) {
            continue;
        }
        let candidates: Vec<(String, String)> = if slot == "escrow" {
            escrow_assets.iter().chain(expense).cloned().collect()
        } else {
            expense.to_vec()
        };
        let anticipated = if slot == "escrow" {
            escrow_default.map(str::to_string)
        } else {
            ANTICIPATED_NAMES
                .iter()
                .find(|(s, _)| *s == slot)
                .and_then(|(_, name)| named(&candidates, name))
        };
        let resolved = resolve(
            &candidates,
            overrides.get(slot).map(String::as_str),
            defaults.get(slot).map(String::as_str),
            anticipated.as_deref(),
        );
        out.push(SlotChoice {
            slot: slot.to_string(),
            label: label.to_string(),
            target: SlotTarget::Category,
            candidates,
            value: resolved.value,
            source: resolved.source,
            stale_default: resolved.stale_default,
            rejected_override: resolved.rejected_override,
        });
    }
    out
}

/// The role accounts from the loan's ledger and its resolved slots. Pure.
pub fn role_accounts(loan_ledger: Option<&str>, slots: &[SlotChoice]) -> RoleAccounts {
    let get = |name: &str| {
        slots
            .iter()
            .find(|c| c.slot == name)
            .and_then(|c| c.value.clone())
    };
    RoleAccounts {
        principal: loan_ledger.map(str::to_string),
        interest: get("interest"),
        escrow: get("escrow"),
        late_fee: get("late_fee"),
    }
}

/// The resolved slots worth saving for one loan, keyed "<slot>.<loan id>". Pure.
pub fn defaults_to_save(loan_id: &str, slots: &[SlotChoice]) -> Choices {
    slots
        .iter()
        .filter_map(|c| c.value.clone().map(|v| (default_slot(&c.slot, loan_id), v)))
        .collect()
}

// ---------------------------------------------------------------- escrow disbursements

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisbursementStatus {
    /// Will post with the payment.
    Post,
    /// A marker says this disbursement is already posted (an earlier
    /// statement listed it too); it is skipped.
    AlreadyPosted,
}

/// One statement disbursement and what Commit would do with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisbursementPlan {
    pub date: String,
    pub label: String,
    pub kind: DisbursementKind,
    pub amount_minor: i64,
    /// The expense account it debits (resolved per loan), if any.
    pub account_id: Option<String>,
    pub status: DisbursementStatus,
    /// The marker document bytes written with it. Deterministic: loan, date,
    /// kind, cents and the nth identical item on the statement.
    pub marker: Vec<u8>,
}

/// The marker that records one disbursement as posted for one loan. Pure.
pub fn marker_bytes(loan_id: &str, item: &EscrowDisbursement, nth: usize) -> Vec<u8> {
    format!(
        "ya-escrow-disbursement/1 loan={loan_id} date={} kind={} cents={} nth={nth}",
        item.date,
        item.kind.code(),
        item.amount_minor
    )
    .into_bytes()
}

/// What each disbursement of a statement would do: post, or skip because its
/// marker is among the posted ones (the sha256 of marker bytes). Pure.
pub fn plan_disbursements(
    loan_id: &str,
    items: &[EscrowDisbursement],
    posted: &BTreeSet<String>,
) -> Vec<DisbursementPlan> {
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let nth = items[..index]
                .iter()
                .filter(|other| {
                    other.date == item.date
                        && other.kind == item.kind
                        && other.amount_minor == item.amount_minor
                })
                .count();
            let marker = marker_bytes(loan_id, item, nth);
            let status = if posted.contains(&sha256_hex(&marker)) {
                DisbursementStatus::AlreadyPosted
            } else {
                DisbursementStatus::Post
            };
            DisbursementPlan {
                date: item.date.clone(),
                label: item.label.clone(),
                kind: item.kind,
                amount_minor: item.amount_minor,
                account_id: None,
                status,
                marker,
            }
        })
        .collect()
}

/// The sha256 of every disbursement marker that is linked to a committed
/// debit. A read of the evidence store.
pub fn posted_markers(kernel: &Kernel) -> Result<BTreeSet<String>, AppError> {
    let (events, markers) = mortgage_facts(kernel)?;
    Ok(active_markers(&events, &markers))
}

/// Mortgage payment and disbursement events, and disbursement marker links.
pub fn mortgage_facts(
    kernel: &Kernel,
) -> Result<(Vec<MortgageEventRow>, Vec<MarkerLinkRow>), AppError> {
    accounting_kernel::v2::mortgage_event_facts(kernel, DISBURSEMENT_MEDIA_TYPE)
        .map_err(|err| AppError::new(err.code.as_str(), format!("code={}", err.code.as_str())))
}

/// The description that marks a disbursement entry (its recipe is
/// mortgage_payment, like the payment it was committed with).
pub const DISBURSEMENT_DESCRIPTION: &str = "escrow_disbursement";

fn current(event: &MortgageEventRow) -> bool {
    !event.is_reversal && !event.superseded
}

fn is_disbursement(event: &MortgageEventRow) -> bool {
    event.description == DISBURSEMENT_DESCRIPTION
}

/// Commits that still hold a current disbursement entry.
fn live_disbursement_commits(events: &[MortgageEventRow]) -> BTreeSet<&str> {
    events
        .iter()
        .filter(|e| current(e) && is_disbursement(e))
        .map(|e| e.commit_id.as_str())
        .collect()
}

/// The sha256 of every marker that still counts as posted: linked to a debit
/// by a commit that still holds a current disbursement entry. Reversing the
/// disbursements of a payment clears its markers without deleting evidence
/// (evidence is append-only). Pure.
pub fn active_markers(events: &[MortgageEventRow], markers: &[MarkerLinkRow]) -> BTreeSet<String> {
    let live = live_disbursement_commits(events);
    markers
        .iter()
        .filter(|m| live.contains(m.commit_id.as_str()))
        .map(|m| m.sha256.clone())
        .collect()
}

/// The current disbursement entries committed with payment_event_id, in id
/// order. Empty when the payment is not current. Pure.
pub fn disbursements_of<'a>(
    events: &'a [MortgageEventRow],
    payment_event_id: &str,
) -> Vec<&'a MortgageEventRow> {
    let Some(payment) = events
        .iter()
        .find(|e| e.event_id == payment_event_id && current(e) && !is_disbursement(e))
    else {
        return Vec::new();
    };
    events
        .iter()
        .filter(|e| current(e) && is_disbursement(e) && e.commit_id == payment.commit_id)
        .collect()
}

/// The current mortgage payment committed with a debit, if any. Pure.
pub fn payment_of<'a>(
    events: &'a [MortgageEventRow],
    observation_id: &str,
) -> Option<&'a MortgageEventRow> {
    events.iter().find(|e| {
        current(e)
            && !is_disbursement(e)
            && e.recipe_id == "mortgage_payment"
            && e.observation_ids.iter().any(|id| id == observation_id)
    })
}

/// Current disbursement entries whose payment is no longer current (reversed
/// without reversing them): (event id, commit id). Pure.
pub fn orphan_disbursements(events: &[MortgageEventRow]) -> Vec<(String, String)> {
    events
        .iter()
        .filter(|e| current(e) && is_disbursement(e))
        .filter(|d| {
            !events.iter().any(|p| {
                current(p)
                    && !is_disbursement(p)
                    && p.commit_id == d.commit_id
                    && !p.observation_ids.is_empty()
            })
        })
        .map(|d| (d.event_id.clone(), d.commit_id.clone()))
        .collect()
}

/// Markers still counted as posted although no current disbursement entry
/// backs them. With active_markers this cannot happen; it guards the rule.
pub fn orphan_markers(events: &[MortgageEventRow], markers: &[MarkerLinkRow]) -> usize {
    let live = live_disbursement_commits(events);
    let active = active_markers(events, markers);
    markers
        .iter()
        .filter(|m| active.contains(&m.sha256) && !live.contains(m.commit_id.as_str()))
        .count()
}

/// One disbursement entry to write again: its date and its two accounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepostDisbursement {
    pub date: String,
    pub expense_account_id: String,
    pub escrow_account_id: String,
    pub amount_minor: i64,
    pub marker: Vec<u8>,
}

/// What a corrected payment posts again: each disbursement the linked
/// statement lists that no other payment posted, on the accounts the
/// reversed entries used (same date and amount), else the loan's defaults
/// (default_expense by kind code, default_escrow). Refuses with the
/// disbursement block codes when an account is missing. Pure.
pub fn repost_plan(
    loan_id: &str,
    items: &[EscrowDisbursement],
    posted_elsewhere: &BTreeSet<String>,
    reversed: &[MortgageEventRow],
    default_expense: &BTreeMap<String, String>,
    default_escrow: Option<&str>,
) -> Result<Vec<RepostDisbursement>, &'static str> {
    let mut out = Vec::new();
    for plan in plan_disbursements(loan_id, items, posted_elsewhere) {
        if plan.status != DisbursementStatus::Post {
            continue;
        }
        let earlier = reversed.iter().find(|e| {
            e.effective_date == plan.date
                && e.lines
                    .iter()
                    .any(|(_, side, amount)| side == "debit" && *amount == plan.amount_minor)
        });
        let (expense, escrow) = match earlier {
            Some(e) => (
                e.lines
                    .iter()
                    .find(|(_, side, _)| side == "debit")
                    .map(|l| l.0.clone()),
                e.lines
                    .iter()
                    .find(|(_, side, _)| side == "credit")
                    .map(|l| l.0.clone()),
            ),
            None => (
                default_expense.get(plan.kind.code()).cloned(),
                default_escrow.map(str::to_string),
            ),
        };
        let escrow = escrow.ok_or("disbursement_no_escrow_asset")?;
        let expense = expense.ok_or("disbursement_account")?;
        out.push(RepostDisbursement {
            date: plan.date,
            expense_account_id: expense,
            escrow_account_id: escrow,
            amount_minor: plan.amount_minor,
            marker: plan.marker,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------- books

/// A loan account of the entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loan {
    pub id: String,
    pub name: String,
    pub last4: Option<String>,
    pub ledger_account_id: Option<String>,
}

pub fn loans(accounts: &[AccountRow]) -> Vec<Loan> {
    accounts
        .iter()
        .filter(|row| row.kind == "loan")
        .map(|row| Loan {
            id: row.financial_account_id.clone(),
            name: row.name.clone(),
            last4: row.last4.clone(),
            ledger_account_id: row.ledger_account_id.clone(),
        })
        .collect()
}

/// The one loan with this last 4, or no_loan / loan_tie. Pure.
pub fn loan_for<'a>(loans: &'a [Loan], last4: &str) -> Result<&'a Loan, &'static str> {
    let hits: Vec<&Loan> = loans
        .iter()
        .filter(|loan| loan.last4.as_deref() == Some(last4))
        .collect();
    match hits.as_slice() {
        [] => Err("no_loan"),
        [one] => Ok(one),
        _ => Err("loan_tie"),
    }
}

/// Ledger accounts that may hold escrow: those of other_asset accounts.
pub fn escrow_assets(accounts: &[AccountRow]) -> Vec<(String, String)> {
    accounts
        .iter()
        .filter(|row| row.kind == "other_asset")
        .filter_map(|row| {
            row.ledger_account_id
                .clone()
                .map(|id| (id, row.name.clone()))
        })
        .collect()
}

/// A stored statement and the observations its document is linked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub document_id: String,
    pub statement: MortgageStatement,
    pub observation_ids: Vec<String>,
}

/// Every stored mortgage statement that still parses, oldest first, and how
/// many stored documents no longer parse or lost their bytes.
pub fn stored(kernel: &Kernel) -> Result<(Vec<Stored>, usize), AppError> {
    let mut out = Vec::new();
    let mut unreadable = 0;
    for doc in evidence_documents(kernel, MEDIA_TYPE)? {
        let parsed = evidence_bytes(kernel, &doc.id)
            .ok()
            .flatten()
            .and_then(|bytes| parse_statement(&bytes).ok());
        match parsed {
            Some(statement) => out.push(Stored {
                document_id: doc.id,
                statement,
                observation_ids: doc.observation_ids,
            }),
            None => unreadable += 1,
        }
    }
    Ok((out, unreadable))
}

fn cash_like(kind: &str) -> bool {
    matches!(kind, "checking" | "savings" | "cash")
}

/// Cash-account outflows among match rows (hint rows already left out).
pub fn debits(rows: &[MatchObservation]) -> Vec<Debit> {
    rows.iter()
        .filter(|row| row.direction == "outflow" && cash_like(&row.account_kind))
        .map(|row| Debit {
            id: row.id.clone(),
            financial_account_id: row.financial_account_id.clone(),
            occurred_date: row.occurred_date.clone(),
            amount_minor: row.amount_minor,
            currency: row.currency.clone(),
        })
        .collect()
}

/// What one import did. No amounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub document_id: String,
    pub loan_account_id: String,
    pub loan_last4: String,
    pub payment_date: String,
    /// linked, unmatched (stored; importing the same file again retries the
    /// link) or already_linked.
    pub outcome: &'static str,
    pub new_document: bool,
}

/// Import one statement into this entity: resolve its loan by last 4, store
/// it as evidence and link it to the one matching debit. A tie writes nothing.
pub fn import_statement(
    kernel: &mut Kernel,
    hint_feed_ids: &[String],
    bytes: &[u8],
) -> Result<ImportReport, AppError> {
    let statement = parse_statement(bytes)?;
    let accounts = crate::paycheck::entity_accounts(kernel)?;
    let loans = loans(&accounts);
    let loan = match loan_for(&loans, &statement.loan_last4) {
        Ok(loan) => loan.clone(),
        Err("loan_tie") => {
            return Err(AppError::new(
                "loan_tie",
                format!(
                    "more than one loan account ends in {}; give each loan its own last 4",
                    statement.loan_last4
                ),
            ))
        }
        Err(_) => {
            return Err(AppError::new(
                "no_loan",
                format!(
                    "no loan account ends in {}; create the loan account first",
                    statement.loan_last4
                ),
            ))
        }
    };
    let hash = sha256_hex(bytes);
    let documents = evidence_documents(kernel, MEDIA_TYPE)?;
    let existing = documents.iter().find(|doc| doc.sha256 == hash);
    let report = |document_id: String, outcome: &'static str, new_document: bool| ImportReport {
        document_id,
        loan_account_id: loan.id.clone(),
        loan_last4: statement.loan_last4.clone(),
        payment_date: statement.payment_date.clone(),
        outcome,
        new_document,
    };
    if let Some(doc) = existing.filter(|doc| !doc.observation_ids.is_empty()) {
        return Ok(report(doc.id.clone(), "already_linked", false));
    }
    let taken: BTreeSet<String> = documents
        .iter()
        .flat_map(|doc| doc.observation_ids.iter().cloned())
        .collect();
    let rows = match_observations(kernel, hint_feed_ids)?;
    let found = match_debit(&statement, &debits(&rows), &taken);
    if let DebitMatch::Tie(n) = found {
        return Err(AppError::new(
            "debit_tie",
            format!("{n} bank debits fit this statement equally (amount and date window); nothing was stored or linked"),
        ));
    }
    if let (Some(doc), DebitMatch::Unmatched) = (existing, &found) {
        return Ok(report(doc.id.clone(), "unmatched", false));
    }
    let fail = |err: accounting_kernel::v2::Error| {
        AppError::new("commit_refused", format!("code={}", err.code.as_str()))
    };
    let revision = kernel.revision()?;
    let mut tx = kernel.begin_transaction(Some(revision)).map_err(fail)?;
    let (document_id, new_document) = match existing {
        Some(doc) => (doc.id.clone(), false),
        None => {
            let record = tx
                .put_evidence(NewEvidence {
                    bytes: bytes.to_vec(),
                    filename: Some("mortgage-statement".to_string()),
                    media_type: Some(MEDIA_TYPE.to_string()),
                })
                .map_err(fail)?;
            (record.document_id, true)
        }
    };
    let outcome = match &found {
        DebitMatch::One(id) => {
            tx.link_evidence(&document_id, EvidenceTarget::Observation(id.clone()))
                .map_err(fail)?;
            "linked"
        }
        _ => "unmatched",
    };
    tx.commit().map_err(fail)?;
    Ok(report(document_id, outcome, new_document))
}

/// Outcome of importing one statement file (JSON, text layout A/B, or a PHH /
/// Mr. Cooper PDF). A single PDF can yield 0..N payment statements. No amounts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileImportReport {
    pub servicer: Option<&'static str>,
    pub loan_last4: String,
    pub statements: Vec<ImportReport>,
    pub skipped_activity_rows: usize,
}

impl FileImportReport {
    /// Summary outcome token for web notices and multi-statement MCP replies.
    pub fn summary_outcome(&self) -> &'static str {
        if self.statements.is_empty() {
            "no_payments"
        } else if self.statements.iter().any(|r| r.outcome == "linked") {
            "linked"
        } else if self
            .statements
            .iter()
            .all(|r| r.outcome == "already_linked")
        {
            "already_linked"
        } else {
            "unmatched"
        }
    }
}

/// Import one statement file into this entity: JSON, text layout A/B, or a
/// PHH / Mr. Cooper PDF (extracted via `pdftotext -layout`). For PDFs, each
/// payment in Transaction Activity is serialized as canonical
/// `ya-mortgage-statement/1` JSON (last-4 only) and imported via
/// [`import_statement`]. A 0-payment PDF verifies the loan exists and returns
/// an empty `statements` list cleanly.
pub fn import_file(
    kernel: &mut Kernel,
    hint_feed_ids: &[String],
    bytes: &[u8],
    pdftotext_cmd: Option<&str>,
) -> Result<FileImportReport, AppError> {
    if crate::mortgage_pdf::is_pdf(bytes) {
        let text = crate::mortgage_pdf::extract_pdf_text(bytes, pdftotext_cmd)?;
        let parsed = crate::mortgage_pdf::parse_pdf_text(&text)?;
        // Verify the loan exists even when the PDF has 0 payments.
        let accounts = crate::paycheck::entity_accounts(kernel)?;
        let loans = loans(&accounts);
        match loan_for(&loans, &parsed.loan_last4) {
            Ok(_) => {}
            Err("loan_tie") => {
                return Err(AppError::new(
                    "loan_tie",
                    format!(
                        "more than one loan account ends in {}; give each loan its own last 4",
                        parsed.loan_last4
                    ),
                ))
            }
            Err(_) => {
                return Err(AppError::new(
                    "no_loan",
                    format!(
                        "no loan account ends in {}; create the loan account first",
                        parsed.loan_last4
                    ),
                ))
            }
        }
        let mut statements = Vec::with_capacity(parsed.statements.len());
        for stmt in &parsed.statements {
            let json_bytes = crate::mortgage_pdf::serialize_statement_json(stmt);
            statements.push(import_statement(kernel, hint_feed_ids, &json_bytes)?);
        }
        Ok(FileImportReport {
            servicer: Some(parsed.servicer.code()),
            loan_last4: parsed.loan_last4,
            statements,
            skipped_activity_rows: parsed.skipped_activity_rows,
        })
    } else {
        let report = import_statement(kernel, hint_feed_ids, bytes)?;
        Ok(FileImportReport {
            servicer: None,
            loan_last4: report.loan_last4.clone(),
            statements: vec![report],
            skipped_activity_rows: 0,
        })
    }
}

/// import_statement into a registered entity (single JSON/text statement).
pub fn import_into(
    books: &crate::service::Books,
    slug: &str,
    bytes: &[u8],
) -> Result<ImportReport, AppError> {
    let hint_ids: Vec<String> = books
        .config()?
        .and_then(|config| config.hint_feed_id)
        .into_iter()
        .collect();
    let (_, mut kernel) = books.entity_kernel(slug)?;
    import_statement(&mut kernel, &hint_ids, bytes)
}

/// Import one statement file (JSON, text layout A/B, or PHH / Mr. Cooper PDF)
/// into a registered entity: the web upload, the CLI and the MCP tool share it.
pub fn import_file_into(
    books: &crate::service::Books,
    slug: &str,
    bytes: &[u8],
    pdftotext_cmd: Option<&str>,
) -> Result<FileImportReport, AppError> {
    let hint_ids: Vec<String> = books
        .config()?
        .and_then(|config| config.hint_feed_id)
        .into_iter()
        .collect();
    let (_, mut kernel) = books.entity_kernel(slug)?;
    import_file(&mut kernel, &hint_ids, bytes, pdftotext_cmd)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One debit's mortgage proposal on the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub observation_id: String,
    pub loan: Loan,
    /// The linked statement (evidence) or, when anticipated, the last one.
    pub statement: MortgageStatement,
    pub evidence: bool,
}

/// Mortgage proposals for free (unreviewed, live) debits: each debit a stored
/// statement is linked to, then each unlinked debit that anticipates exactly
/// one loan's next payment. A statement whose loan no longer resolves
/// proposes nothing (it stays stored). Pure.
pub fn proposals(
    stored: &[Stored],
    loans: &[Loan],
    all_debits: &[Debit],
    free: &BTreeSet<String>,
) -> Vec<Proposal> {
    let mut out = Vec::new();
    let linked: BTreeSet<&str> = stored
        .iter()
        .flat_map(|item| item.observation_ids.iter().map(String::as_str))
        .collect();
    let by_id: BTreeMap<&str, &Debit> = all_debits.iter().map(|d| (d.id.as_str(), d)).collect();
    // The last linked statement per loan, with its debit's bank account.
    let mut last: BTreeMap<String, (&MortgageStatement, &str)> = BTreeMap::new();
    for item in stored {
        let Ok(loan) = loan_for(loans, &item.statement.loan_last4) else {
            continue;
        };
        for id in item.observation_ids.iter().filter(|id| free.contains(*id)) {
            out.push(Proposal {
                observation_id: id.clone(),
                loan: loan.clone(),
                statement: item.statement.clone(),
                evidence: true,
            });
        }
        let Some(debit) = item
            .observation_ids
            .iter()
            .find_map(|id| by_id.get(id.as_str()))
        else {
            continue;
        };
        let newer = last
            .get(&loan.id)
            .is_none_or(|(prev, _)| prev.payment_date < item.statement.payment_date);
        if newer {
            last.insert(
                loan.id.clone(),
                (&item.statement, debit.financial_account_id.as_str()),
            );
        }
    }
    for debit in all_debits
        .iter()
        .filter(|d| free.contains(&d.id) && !linked.contains(d.id.as_str()))
    {
        let hits: Vec<(&String, &MortgageStatement)> = last
            .iter()
            .filter(|(_, (statement, account))| anticipates(statement, account, debit))
            .map(|(loan, (statement, _))| (loan, *statement))
            .collect();
        if let [(loan_id, statement)] = hits.as_slice() {
            if let Some(loan) = loans.iter().find(|l| &l.id == *loan_id) {
                out.push(Proposal {
                    observation_id: debit.id.clone(),
                    loan: loan.clone(),
                    statement: (*statement).clone(),
                    evidence: false,
                });
            }
        }
    }
    out
}

/// The review page's view of one mortgage payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MortgageDetail {
    pub loan: Loan,
    pub payment_minor: i64,
    pub currency: String,
    /// The best source without edits: evidence, monarch_hint or anticipated.
    pub base_source: LegSource,
    /// The legs that would commit (edits applied when present).
    pub legs: Vec<ProposedLeg>,
    /// The typed edits, when the reviewer edited the legs.
    pub edits: Option<Vec<LegEdit>>,
    pub slots: Vec<SlotChoice>,
    /// (ledger account id, name) a leg may post to.
    pub leg_accounts: Vec<(String, String)>,
    pub legs_minor: i64,
    pub check: Result<(), LegProblem>,
    /// Some(agrees) when a Monarch split covers the same debit and the legs
    /// came from evidence.
    pub monarch_agrees: Option<bool>,
    pub escrow_detail: Vec<EscrowItem>,
    /// Disbursements paid out of escrow on the linked statement, each with
    /// the expense it would debit. They post as their own journal entries
    /// when the payment commits and never change the payment's legs.
    pub disbursements: Vec<DisbursementPlan>,
    /// The escrow asset the disbursements credit: the escrow slot's account
    /// when it is an escrow asset, else None.
    pub escrow_credit: Option<String>,
}

impl MortgageDetail {
    /// Why the disbursements cannot post, or None (also None when there is
    /// nothing to post).
    pub fn disbursement_block(&self) -> Option<&'static str> {
        let mut posting = self
            .disbursements
            .iter()
            .filter(|d| d.status == DisbursementStatus::Post)
            .peekable();
        posting.peek()?;
        if self.escrow_credit.is_none() {
            return Some("disbursement_no_escrow_asset");
        }
        if posting.any(|d| d.account_id.is_none()) {
            return Some("disbursement_account");
        }
        None
    }

    /// Why Commit refuses, or None.
    pub fn commit_block(&self) -> Option<&'static str> {
        if self.edits.is_none() && self.base_source != LegSource::Evidence {
            return Some("legs_unresolved");
        }
        self.check
            .err()
            .map(LegProblem::code)
            .or_else(|| self.disbursement_block())
    }

    /// Board flags: legs_unresolved, late_fee_unresolved, account_unresolved,
    /// a leg problem, and monarch_split_differs.
    pub fn flags(&self) -> Vec<&'static str> {
        let mut flags = Vec::new();
        if self.edits.is_none() && self.base_source != LegSource::Evidence {
            flags.push("legs_unresolved");
        }
        if self
            .legs
            .iter()
            .any(|leg| leg.role == LegRole::LateFee && leg.account_id.is_none())
        {
            flags.push("late_fee_unresolved");
        }
        if self.legs.iter().any(|leg| leg.account_id.is_none()) {
            flags.push("account_unresolved");
        }
        if let Err(problem) = self.check {
            if !matches!(problem, LegProblem::Account(_)) {
                flags.push(problem.code());
            }
        }
        if self.monarch_agrees == Some(false) {
            flags.push("monarch_split_differs");
        }
        if let Some(code) = self.disbursement_block() {
            flags.push(code);
        }
        flags
    }
}

/// Inputs of one detail that are not the books.
pub struct DetailInputs<'a> {
    pub proposal: &'a Proposal,
    pub payment_minor: i64,
    pub currency: &'a str,
    /// (Monarch category, amount) per split row on this debit, if any.
    pub monarch_rows: &'a [(String, i64)],
    pub expense: &'a [(String, String)],
    pub escrow_assets: &'a [(String, String)],
    /// sha256 of the marker of every disbursement already posted.
    pub posted_markers: &'a BTreeSet<String>,
    /// Every saved default of the entity's mortgage_payment recipe.
    pub defaults: &'a Choices,
    pub overrides: &'a Choices,
    pub edits: Option<&'a [LegEdit]>,
}

/// Build the detail. Pure.
pub fn detail(input: &DetailInputs) -> MortgageDetail {
    let proposal = input.proposal;
    let statement = &proposal.statement;
    let defaults = loan_defaults(input.defaults, &proposal.loan.id);
    let late_fee = (proposal.evidence && statement.late_fee_minor.is_some())
        || input
            .edits
            .is_some_and(|edits| edits.iter().any(|e| e.role == LegRole::LateFee));
    let mut plans = if proposal.evidence {
        plan_disbursements(
            &proposal.loan.id,
            &statement.escrow_disbursements,
            input.posted_markers,
        )
    } else {
        Vec::new()
    };
    let mut extras: Vec<&str> = Vec::new();
    if late_fee {
        extras.push("late_fee");
    }
    for kind in DisbursementKind::ALL {
        if plans
            .iter()
            .any(|p| p.kind == kind && p.status == DisbursementStatus::Post)
        {
            extras.push(kind.code());
        }
    }
    let escrow_account = escrow_default(input.escrow_assets, &proposal.loan);
    let slots = slot_choices(
        input.expense,
        input.escrow_assets,
        &extras,
        escrow_account.as_deref(),
        &defaults,
        input.overrides,
    );
    let slot_value = |name: &str| {
        slots
            .iter()
            .find(|c| c.slot == name)
            .and_then(|c| c.value.clone())
    };
    for plan in &mut plans {
        plan.account_id = slot_value(plan.kind.code());
    }
    let escrow_credit =
        slot_value("escrow").filter(|id| input.escrow_assets.iter().any(|(asset, _)| asset == id));
    let accounts = role_accounts(proposal.loan.ledger_account_id.as_deref(), &slots);
    let evidence = proposal
        .evidence
        .then(|| evidence_legs(statement, &accounts));
    let monarch =
        (!input.monarch_rows.is_empty()).then(|| monarch_legs(input.monarch_rows, &accounts));
    let anticipated = if proposal.evidence {
        None
    } else {
        anticipated_legs(statement, input.payment_minor, &accounts).ok()
    };
    let monarch_agrees = match &evidence {
        Some(legs) if !input.monarch_rows.is_empty() => {
            let recipe: Vec<i64> = legs.iter().map(|l| l.amount_minor).collect();
            let rows: Vec<i64> = input.monarch_rows.iter().map(|(_, a)| *a).collect();
            Some(split_agrees(&rows, &recipe))
        }
        _ => None,
    };
    let (base_source, base) =
        rank_legs(evidence, monarch, anticipated).unwrap_or((LegSource::Anticipated, Vec::new()));
    let edits = input.edits.map(<[LegEdit]>::to_vec);
    let legs = match &edits {
        Some(edits) => legs_from_edits(edits),
        None => base,
    };
    let check = match &edits {
        Some(edits) => check_edits(input.payment_minor, edits).map(|_| ()),
        None => check_legs(input.payment_minor, &legs).map(|_| ()),
    };
    let legs_minor = legs.iter().map(|l| l.amount_minor).sum();
    let mut leg_accounts: Vec<(String, String)> = Vec::new();
    if let Some(ledger) = &proposal.loan.ledger_account_id {
        leg_accounts.push((
            ledger.clone(),
            format!("{} (loan principal)", proposal.loan.name),
        ));
    }
    for item in input.escrow_assets.iter().chain(input.expense) {
        if !leg_accounts.iter().any(|(id, _)| *id == item.0) {
            leg_accounts.push(item.clone());
        }
    }
    MortgageDetail {
        loan: proposal.loan.clone(),
        payment_minor: input.payment_minor,
        currency: input.currency.to_string(),
        base_source,
        legs,
        edits,
        slots,
        leg_accounts,
        legs_minor,
        check,
        monarch_agrees,
        escrow_detail: if proposal.evidence {
            statement.escrow_detail.clone()
        } else {
            Vec::new()
        },
        disbursements: plans,
        escrow_credit,
    }
}

/// The journal entries for the disbursements that will post: debit the
/// expense, credit the escrow asset. Refuses with the block code when an
/// account is missing. Pure.
pub fn escrow_parts(detail: &MortgageDetail) -> Result<Vec<EscrowDisbursementPart>, &'static str> {
    if let Some(code) = detail.disbursement_block() {
        return Err(code);
    }
    let Some(escrow) = &detail.escrow_credit else {
        return Ok(Vec::new());
    };
    Ok(detail
        .disbursements
        .iter()
        .filter(|d| d.status == DisbursementStatus::Post)
        .filter_map(|d| {
            Some(EscrowDisbursementPart {
                date: d.date.clone(),
                expense_account_id: d.account_id.clone()?,
                escrow_account_id: escrow.clone(),
                currency: detail.currency.clone(),
                amount_minor: d.amount_minor,
            })
        })
        .collect())
}

/// Every edit account must be one the page offers. Pure.
pub fn edits_use_known_accounts(edits: &[LegEdit], leg_accounts: &[(String, String)]) -> bool {
    edits.iter().all(|edit| {
        edit.account_id
            .as_deref()
            .is_none_or(|id| leg_accounts.iter().any(|(c, _)| c == id))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT_A: &str =
        include_str!("../../../../fixtures/mortgage/layout-a-juniper-2025-10.txt");
    const LAYOUT_B: &str =
        include_str!("../../../../fixtures/mortgage/layout-b-bramble-2025-10.txt");
    const JSON: &str = include_str!("../../../../fixtures/mortgage/juniper-2025-11.json");

    const L1: &str = "01ARZ3NDEKTSV4RRFFQ69G5L01";
    const L2: &str = "01ARZ3NDEKTSV4RRFFQ69G5L02";
    const INTEREST: &str = "01ARZ3NDEKTSV4RRFFQ69G5I01";
    const ESCROW: &str = "01ARZ3NDEKTSV4RRFFQ69G5E01";
    const TAXES: &str = "01ARZ3NDEKTSV4RRFFQ69G5T01";
    const LATE: &str = "01ARZ3NDEKTSV4RRFFQ69G5F01";
    const LOAN_LEDGER: &str = "01ARZ3NDEKTSV4RRFFQ69G5P01";

    fn statement(total: i64, principal: i64, interest: i64, escrow: i64) -> MortgageStatement {
        MortgageStatement {
            loan_last4: "7310".into(),
            payment_date: "2025-10-01".into(),
            currency: "USD".into(),
            total_minor: total,
            principal_minor: principal,
            interest_minor: interest,
            escrow_minor: escrow,
            escrow_detail: Vec::new(),
            late_fee_minor: None,
            escrow_disbursements: Vec::new(),
        }
    }

    fn debit(id: &str, account: &str, date: &str, amount: i64) -> Debit {
        Debit {
            id: id.into(),
            financial_account_id: account.into(),
            occurred_date: date.into(),
            amount_minor: amount,
            currency: "USD".into(),
        }
    }

    fn accounts() -> RoleAccounts {
        RoleAccounts {
            principal: Some(LOAN_LEDGER.into()),
            interest: Some(INTEREST.into()),
            escrow: Some(ESCROW.into()),
            late_fee: None,
        }
    }

    fn loan(id: &str, last4: &str) -> Loan {
        Loan {
            id: id.into(),
            name: "Juniper Mortgage".into(),
            last4: Some(last4.into()),
            ledger_account_id: Some(LOAN_LEDGER.into()),
        }
    }

    #[test]
    fn money_parses_dollars_commas_and_cents_only() {
        assert_eq!(parse_money("$1,388.10"), Some(138_810));
        assert_eq!(parse_money("449.5"), Some(44_950));
        assert_eq!(parse_money("12"), Some(1_200));
        assert_eq!(parse_money(" 0.00 "), Some(0));
        for bad in [
            "",
            "-1.00",
            "1.234",
            "12,34.00",
            "1,2345.00",
            "$",
            "abc",
            ".50",
            "1e3",
        ] {
            assert_eq!(parse_money(bad), None, "{bad}");
        }
        assert_eq!(parse_date("10/01/2025").as_deref(), Some("2025-10-01"));
        assert_eq!(parse_date("2025-11-01").as_deref(), Some("2025-11-01"));
        assert_eq!(parse_date("13/01/2025"), None);
    }

    #[test]
    fn layout_a_text_parses_with_escrow_detail_and_no_fee() {
        let s = parse_statement(LAYOUT_A.as_bytes()).expect("layout a");
        assert_eq!(s.loan_last4, "7310");
        assert_eq!(s.payment_date, "2025-10-01");
        assert_eq!(
            (
                s.total_minor,
                s.principal_minor,
                s.interest_minor,
                s.escrow_minor
            ),
            (245_000, 61_240, 138_810, 44_950)
        );
        assert_eq!(s.late_fee_minor, None);
        let detail: Vec<i64> = s.escrow_detail.iter().map(|i| i.amount_minor).collect();
        assert_eq!(detail, vec![30_125, 14_825]);
    }

    #[test]
    fn layout_b_text_parses_a_late_charge() {
        let s = parse_statement(LAYOUT_B.as_bytes()).expect("layout b");
        assert_eq!(s.loan_last4, "5562");
        assert_eq!(s.payment_date, "2025-10-03");
        assert_eq!(s.total_minor, 194_500);
        assert_eq!(s.late_fee_minor, Some(4_500));
        assert_eq!(s.escrow_detail.len(), 2);
    }

    #[test]
    fn json_form_parses_and_needs_the_format_tag() {
        let s = parse_statement(JSON.as_bytes()).expect("json");
        assert_eq!(s.payment_date, "2025-11-01");
        assert_eq!(
            s.principal_minor + s.interest_minor + s.escrow_minor,
            s.total_minor
        );
        let untagged = JSON.replace("ya-mortgage-statement/1", "other/1");
        assert_eq!(
            parse_statement(untagged.as_bytes()),
            Err(StatementError::new("format", "format"))
        );
    }

    #[test]
    fn a_statement_that_does_not_add_up_is_refused_without_amounts() {
        let off = LAYOUT_A.replace("$612.40", "$612.41");
        let err = parse_statement(off.as_bytes()).unwrap_err();
        assert_eq!(err, StatementError::new("sum", "total"));
        let message = AppError::from(err).to_string();
        assert!(!message.contains("612"), "{message}");
        let detail = LAYOUT_A.replace("$148.25", "$148.24");
        assert_eq!(
            parse_statement(detail.as_bytes()).unwrap_err(),
            StatementError::new("sum", "escrow_detail")
        );
        let missing = LAYOUT_B.replace("Interest: 1,109.83\n", "");
        assert_eq!(
            parse_statement(missing.as_bytes()).unwrap_err(),
            StatementError::new("missing", "interest")
        );
        let unknown = LAYOUT_B.replace("Principal: 401.17", "Mystery: 401.17");
        assert_eq!(
            parse_statement(unknown.as_bytes()).unwrap_err(),
            StatementError::new("unknown_line", "payment")
        );
    }

    #[test]
    fn a_statement_matches_exactly_one_debit_and_refuses_a_tie() {
        let s = statement(245_000, 61_240, 138_810, 44_950);
        let none = BTreeSet::new();
        let one = [
            debit("d1", "chk", "2025-10-02", 245_000),
            debit("d2", "chk", "2025-10-02", 245_001),
            debit("d3", "chk", "2025-10-09", 245_000),
        ];
        assert_eq!(match_debit(&s, &one, &none), DebitMatch::One("d1".into()));
        let tie = [
            debit("d1", "chk", "2025-10-02", 245_000),
            debit("d2", "sav", "2025-09-29", 245_000),
        ];
        assert_eq!(match_debit(&s, &tie, &none), DebitMatch::Tie(2));
        let taken: BTreeSet<String> = ["d1".to_string()].into();
        assert_eq!(match_debit(&s, &tie, &taken), DebitMatch::One("d2".into()));
        // Two separate debits that sum to the total are never one payment.
        let halves = [
            debit("d1", "chk", "2025-10-01", 122_500),
            debit("d2", "chk", "2025-10-01", 122_500),
        ];
        assert_eq!(match_debit(&s, &halves, &none), DebitMatch::Unmatched);
    }

    #[test]
    fn evidence_legs_sum_to_the_payment_and_carry_a_late_fee() {
        let mut s = statement(194_500, 40_117, 110_983, 38_900);
        s.late_fee_minor = Some(4_500);
        let legs = evidence_legs(&s, &accounts());
        let roles: Vec<LegRole> = legs.iter().map(|l| l.role).collect();
        assert_eq!(
            roles,
            vec![
                LegRole::Principal,
                LegRole::Interest,
                LegRole::Escrow,
                LegRole::LateFee
            ]
        );
        assert!(legs.iter().all(|l| l.source == LegSource::Evidence));
        assert_eq!(legs.iter().map(|l| l.amount_minor).sum::<i64>(), 194_500);
        assert_eq!(legs[3].account_id, None);
        assert_eq!(
            check_legs(194_500, &legs),
            Err(LegProblem::Account(3)),
            "a late fee with no expense is flagged, not guessed"
        );
        let mut resolved = accounts();
        resolved.late_fee = Some(LATE.into());
        let rows = check_legs(194_500, &evidence_legs(&s, &resolved)).expect("legs");
        assert_eq!(rows.len(), 4);
    }

    #[test]
    fn anticipated_legs_carry_interest_and_escrow_and_put_the_rest_on_principal() {
        let last = statement(245_000, 61_240, 138_810, 44_950);
        let legs = anticipated_legs(&last, 250_000, &accounts()).expect("anticipated");
        let amounts: Vec<(LegRole, i64)> = legs.iter().map(|l| (l.role, l.amount_minor)).collect();
        assert_eq!(
            amounts,
            vec![
                (LegRole::Principal, 66_240),
                (LegRole::Interest, 138_810),
                (LegRole::Escrow, 44_950)
            ]
        );
        assert!(legs.iter().all(|l| l.source == LegSource::Anticipated));
        assert_eq!(check_legs(250_000, &legs).map(|r| r.len()), Ok(3));
        assert_eq!(
            anticipated_legs(&last, 150_000, &accounts()),
            Err("anticipate_short")
        );
    }

    #[test]
    fn evidence_outranks_a_monarch_split_which_outranks_anticipated() {
        let s = statement(245_000, 61_240, 138_810, 44_950);
        let evidence = evidence_legs(&s, &accounts());
        let monarch = monarch_legs(
            &[("Mortgage".into(), 200_000), ("Escrow".into(), 45_000)],
            &accounts(),
        );
        let anticipated = anticipated_legs(&s, 245_000, &accounts()).unwrap();
        assert_eq!(
            rank_legs(
                Some(evidence.clone()),
                Some(monarch.clone()),
                Some(anticipated.clone())
            )
            .map(|(source, _)| source),
            Some(LegSource::Evidence)
        );
        assert_eq!(
            rank_legs(None, Some(monarch.clone()), Some(anticipated.clone())).map(|(s, _)| s),
            Some(LegSource::MonarchHint)
        );
        assert_eq!(
            rank_legs(None, None, Some(anticipated)).map(|(s, _)| s),
            Some(LegSource::Anticipated)
        );
        assert_eq!(monarch[0].role, LegRole::Other);
        assert_eq!(monarch[1].role, LegRole::Escrow);
        assert_eq!(monarch_role("Mortgage Interest"), LegRole::Interest);
    }

    #[test]
    fn leg_edits_add_remove_and_must_sum_to_the_payment() {
        let s = statement(245_000, 61_240, 138_810, 44_950);
        let edits: Vec<LegEdit> = evidence_legs(&s, &accounts())
            .iter()
            .map(LegEdit::from_leg)
            .collect();
        assert_eq!(edits[0].amount, "612.40");
        assert!(check_edits(245_000, &edits).is_ok());

        // Split escrow into taxes and insurance: add a leg, move 301.25.
        let mut more = edit_legs(edits.clone(), None, true);
        assert_eq!(more.len(), 4);
        assert_eq!(check_edits(245_000, &more), Err(LegProblem::Amount(3)));
        more[2].amount = "148.25".into();
        more[3].amount = "301.25".into();
        assert_eq!(check_edits(245_000, &more), Err(LegProblem::Account(3)));
        more[3].account_id = Some(TAXES.into());
        assert_eq!(check_edits(245_000, &more).map(|r| r.len()), Ok(4));

        // Removing a leg leaves the sum short: refused with both totals.
        let fewer = edit_legs(more, Some(3), false);
        assert_eq!(
            check_edits(245_000, &fewer),
            Err(LegProblem::Sum {
                legs_minor: 214_875,
                payment_minor: 245_000
            })
        );
        assert_eq!(check_edits(245_000, &[]), Err(LegProblem::NoLegs));
        assert_eq!(LegProblem::NoLegs.code(), "leg_none");
        let capped = (0..20).fold(Vec::new(), |acc, _| edit_legs(acc, None, true));
        assert_eq!(capped.len(), MAX_LEGS);
    }

    #[test]
    fn a_monarch_split_agrees_only_with_the_same_amounts() {
        assert!(split_agrees(
            &[-61_240, -138_810, -44_950],
            &[138_810, 44_950, 61_240]
        ));
        assert!(!split_agrees(
            &[200_000, 45_000],
            &[61_240, 138_810, 44_950]
        ));
        assert!(!split_agrees(&[], &[]));
    }

    #[test]
    fn slots_resolve_per_loan_from_defaults_overrides_and_the_escrow_asset() {
        let expense = vec![
            (INTEREST.to_string(), "Mortgage interest".to_string()),
            (TAXES.to_string(), "Property taxes".to_string()),
            (LATE.to_string(), "Late fees".to_string()),
        ];
        let assets = vec![(ESCROW.to_string(), "Escrow".to_string())];
        let none = Choices::new();
        let l1 = loan(L1, "7310");
        let esc = escrow_default(&assets, &l1);
        let slots = slot_choices(&expense, &assets, &[], esc.as_deref(), &none, &none);
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].value.as_deref(), Some(INTEREST));
        assert_eq!(slots[1].value.as_deref(), Some(ESCROW));
        assert_eq!(slots[1].source, crate::paycheck::Source::Anticipated);

        // Loan 1 saved escrow as an expense; loan 2 keeps the asset.
        let mut saved = Choices::new();
        saved.insert(default_slot("escrow", L1), TAXES.to_string());
        let late = ["late_fee"];
        let one = slot_choices(
            &expense,
            &assets,
            &late,
            esc.as_deref(),
            &loan_defaults(&saved, L1),
            &none,
        );
        let two = slot_choices(
            &expense,
            &assets,
            &late,
            esc.as_deref(),
            &loan_defaults(&saved, L2),
            &none,
        );
        assert_eq!(one[1].value.as_deref(), Some(TAXES));
        assert_eq!(one[1].source, crate::paycheck::Source::Default);
        assert_eq!(two[1].value.as_deref(), Some(ESCROW));
        assert_eq!(one[2].slot, "late_fee");
        assert_eq!(one[2].value.as_deref(), Some(LATE));

        // An override wins; one that is not a candidate is rejected.
        let mut pick = Choices::new();
        pick.insert("escrow".into(), ESCROW.into());
        let over = slot_choices(
            &expense,
            &assets,
            &[],
            esc.as_deref(),
            &loan_defaults(&saved, L1),
            &pick,
        );
        assert_eq!(over[1].value.as_deref(), Some(ESCROW));
        // The pick equals the default, so it reports that source.
        assert_eq!(over[1].source, crate::paycheck::Source::Anticipated);
        pick.insert("escrow".into(), TAXES.into());
        let taxes = slot_choices(&expense, &assets, &[], esc.as_deref(), &none, &pick);
        assert_eq!(taxes[1].source, crate::paycheck::Source::Override);
        pick.insert("interest".into(), LOAN_LEDGER.into());
        let bad = slot_choices(&expense, &assets, &[], esc.as_deref(), &none, &pick);
        assert!(bad[0].rejected_override);
        let to_save = defaults_to_save(L1, &over);
        assert_eq!(
            to_save.get(&format!("escrow.{L1}")).map(String::as_str),
            Some(ESCROW)
        );
    }

    #[test]
    fn the_escrow_asset_is_the_default_and_an_expense_named_escrow_never_wins() {
        let asset = |id: &str, name: &str| (id.to_string(), name.to_string());
        let l1 = loan(L1, "7310");
        // The only escrow asset wins, and an expense called Escrow is not
        // even a default candidate.
        let expense = vec![asset(TAXES, "Escrow")];
        let assets = vec![asset(ESCROW, "Escrow account")];
        let none = Choices::new();
        let esc = escrow_default(&assets, &l1);
        assert_eq!(esc.as_deref(), Some(ESCROW));
        let slots = slot_choices(&expense, &assets, &[], esc.as_deref(), &none, &none);
        assert_eq!(slots[1].value.as_deref(), Some(ESCROW));
        // With no escrow asset the expense is not chosen either: unresolved.
        let no_assets: Vec<(String, String)> = Vec::new();
        assert_eq!(escrow_default(&no_assets, &l1), None);
        let slots = slot_choices(&expense, &no_assets, &[], None, &none, &none);
        assert_eq!(slots[1].value, None);
        // An asset that is not called escrow is not guessed.
        assert_eq!(escrow_default(&[asset(ESCROW, "Reserve fund")], &l1), None);
        // Two escrow assets: the loan's last 4 or name words narrow it.
        let two = vec![
            asset("A", "Juniper escrow"),
            asset("B", "Bramble escrow 5562"),
        ];
        assert_eq!(escrow_default(&two, &l1).as_deref(), Some("A"));
        let mut other = loan(L2, "5562");
        other.name = "Second loan".into();
        assert_eq!(escrow_default(&two, &other).as_deref(), Some("B"));
        // Two that cannot be told apart are unresolved, never a coin flip.
        let tie = vec![asset("A", "Escrow one"), asset("B", "Escrow two")];
        assert_eq!(escrow_default(&tie, &l1), None);
        // A saved per-loan default (the registry) outranks the default, and
        // an override outranks both.
        let mut saved = Choices::new();
        saved.insert("escrow".to_string(), TAXES.to_string());
        let got = slot_choices(&expense, &assets, &[], Some(ESCROW), &saved, &none);
        assert_eq!(got[1].value.as_deref(), Some(TAXES));
        let mut pick = Choices::new();
        pick.insert("escrow".to_string(), ESCROW.to_string());
        let got = slot_choices(&expense, &assets, &[], Some(ESCROW), &saved, &pick);
        assert_eq!(got[1].value.as_deref(), Some(ESCROW));
    }

    const DISBURSE_TEXT: &str = "Loan Number: ******7310
Payment Date: 10/01/2025
Explanation of Payment Received
  Principal   $612.40
  Interest  $1,388.10
  Escrow   $449.50
  Total Payment Received  $2,450.00
Escrow Disbursements
  10/15/2025  County Property Taxes   $1,200.00
  10/20/2025  Homeowners Insurance   $800.00
";

    #[test]
    fn escrow_disbursements_parse_from_text_and_json_and_refuse_unknown_kinds() {
        let s = parse_statement(DISBURSE_TEXT.as_bytes()).expect("text");
        assert_eq!(s.escrow_disbursements.len(), 2);
        assert_eq!(s.escrow_disbursements[0].date, "2025-10-15");
        assert_eq!(
            s.escrow_disbursements[0].kind,
            DisbursementKind::PropertyTax
        );
        assert_eq!(s.escrow_disbursements[0].amount_minor, 120_000);
        assert_eq!(
            s.escrow_disbursements[1].kind,
            DisbursementKind::HazardInsurance
        );
        // The payment legs are unchanged by disbursements.
        assert_eq!(s.total_minor, 245_000);
        assert_eq!(
            evidence_legs(&s, &accounts())
                .iter()
                .map(|l| l.amount_minor)
                .sum::<i64>(),
            245_000
        );
        let json = r#"{"format":"ya-mortgage-statement/1","loan_last4":"7310","payment_date":"2025-11-01","total":"100.00","principal":"60.00","interest":"40.00","escrow_disbursements":[{"date":"2025-11-05","label":"Hazard policy","amount":"10.00"}]}"#;
        let j = parse_statement(json.as_bytes()).expect("json");
        assert_eq!(
            j.escrow_disbursements[0].kind,
            DisbursementKind::HazardInsurance
        );
        for (needle, replacement, code) in [
            (
                "County Property Taxes",
                "Miscellaneous",
                "disbursement_kind",
            ),
            (
                "County Property Taxes",
                "Tax and insurance bundle",
                "disbursement_kind",
            ),
            ("10/15/2025", "soon", "date"),
            ("$800.00", "$0.00", "amount"),
        ] {
            let bad = DISBURSE_TEXT.replace(needle, replacement);
            let err = parse_statement(bad.as_bytes()).unwrap_err();
            assert_eq!(
                (err.code, err.column),
                (code, "escrow_disbursements"),
                "{needle}"
            );
        }
    }

    #[test]
    fn disbursements_post_once_per_marker_and_never_touch_the_payment_legs() {
        let s = parse_statement(DISBURSE_TEXT.as_bytes()).unwrap();
        let none_posted = BTreeSet::new();
        let plans = plan_disbursements(L1, &s.escrow_disbursements, &none_posted);
        assert!(plans.iter().all(|p| p.status == DisbursementStatus::Post));
        assert_ne!(plans[0].marker, plans[1].marker);
        // The marker is deterministic, so a second statement that lists the
        // same disbursement for the same loan is recognised.
        let again = plan_disbursements(L1, &s.escrow_disbursements, &none_posted);
        assert_eq!(plans, again);
        let posted: BTreeSet<String> = [sha256_hex(&plans[0].marker)].into();
        let after = plan_disbursements(L1, &s.escrow_disbursements, &posted);
        assert_eq!(after[0].status, DisbursementStatus::AlreadyPosted);
        assert_eq!(after[1].status, DisbursementStatus::Post);
        // Another loan's identical disbursement is not the same one.
        let other = plan_disbursements(L2, &s.escrow_disbursements, &posted);
        assert_eq!(other[0].status, DisbursementStatus::Post);
        // Two identical items on one statement are two disbursements.
        let twin = vec![s.escrow_disbursements[0].clone(); 2];
        let twins = plan_disbursements(L1, &twin, &none_posted);
        assert_ne!(twins[0].marker, twins[1].marker);

        let expense = vec![
            (INTEREST.to_string(), "Mortgage interest".to_string()),
            (TAXES.to_string(), "Property tax".to_string()),
            (
                "01ARZ3NDEKTSV4RRFFQ69G5H01".to_string(),
                "Hazard insurance".to_string(),
            ),
        ];
        let assets = vec![(ESCROW.to_string(), "Escrow".to_string())];
        let none = Choices::new();
        let proposal = Proposal {
            observation_id: "oct".into(),
            loan: loan(L1, "7310"),
            statement: s,
            evidence: true,
        };
        let input = DetailInputs {
            proposal: &proposal,
            payment_minor: 245_000,
            currency: "USD",
            monarch_rows: &[],
            expense: &expense,
            escrow_assets: &assets,
            posted_markers: &none_posted,
            defaults: &none,
            overrides: &none,
            edits: None,
        };
        let d = detail(&input);
        assert_eq!(d.escrow_credit.as_deref(), Some(ESCROW));
        assert_eq!(d.disbursement_block(), None);
        assert_eq!(d.commit_block(), None);
        assert_eq!(d.legs_minor, 245_000);
        let parts = escrow_parts(&d).expect("parts");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].expense_account_id, TAXES);
        assert_eq!(parts[0].escrow_account_id, ESCROW);
        assert_eq!(parts[0].amount_minor, 120_000);
        assert_eq!(parts[1].amount_minor, 80_000);
        // The payment's legs still sum to the payment, disbursements aside.
        assert!(d.check.is_ok());

        // Already posted: nothing to post, nothing blocks, no expense needed.
        let all: BTreeSet<String> = plans.iter().map(|p| sha256_hex(&p.marker)).collect();
        let no_expense = vec![(INTEREST.to_string(), "Mortgage interest".to_string())];
        let d = detail(&DetailInputs {
            posted_markers: &all,
            expense: &no_expense,
            ..input
        });
        assert!(escrow_parts(&d).unwrap().is_empty());
        assert_eq!(d.commit_block(), None);

        // A missing expense account refuses clearly, and flags the group.
        let d = detail(&DetailInputs {
            expense: &no_expense,
            ..input
        });
        assert_eq!(d.disbursement_block(), Some("disbursement_account"));
        assert_eq!(d.commit_block(), Some("disbursement_account"));
        assert_eq!(escrow_parts(&d).unwrap_err(), "disbursement_account");
        assert!(d.flags().contains(&"disbursement_account"));
        // So does an escrow slot that is an expense, not an escrow asset.
        let mut pick = Choices::new();
        pick.insert("escrow".into(), TAXES.into());
        let d = detail(&DetailInputs {
            overrides: &pick,
            ..input
        });
        assert_eq!(d.escrow_credit, None);
        assert_eq!(d.disbursement_block(), Some("disbursement_no_escrow_asset"));
        assert_eq!(
            escrow_parts(&d).unwrap_err(),
            "disbursement_no_escrow_asset"
        );
        // A per-loan saved default for the tax expense and an override both apply.
        let mut saved = Choices::new();
        saved.insert(
            default_slot("property_tax", L1),
            "01ARZ3NDEKTSV4RRFFQ69G5H01".to_string(),
        );
        let d = detail(&DetailInputs {
            defaults: &saved,
            ..input
        });
        assert_eq!(
            d.disbursements[0].account_id.as_deref(),
            Some("01ARZ3NDEKTSV4RRFFQ69G5H01")
        );
        let mut over = Choices::new();
        over.insert("property_tax".into(), INTEREST.into());
        let d = detail(&DetailInputs {
            defaults: &saved,
            overrides: &over,
            ..input
        });
        assert_eq!(d.disbursements[0].account_id.as_deref(), Some(INTEREST));
        // No statement, no disbursements: anticipated legs post none.
        let anticipated = Proposal {
            evidence: false,
            ..proposal.clone()
        };
        let d = detail(&DetailInputs {
            proposal: &anticipated,
            ..input
        });
        assert!(d.disbursements.is_empty());
    }

    #[test]
    fn the_next_debit_is_anticipated_for_one_loan_only() {
        let s1 = Stored {
            document_id: "doc1".into(),
            statement: statement(245_000, 61_240, 138_810, 44_950),
            observation_ids: vec!["oct".into()],
        };
        let debits = vec![
            debit("oct", "chk", "2025-10-01", 245_000),
            debit("nov", "chk", "2025-11-03", 246_000),
            debit("other-account", "sav", "2025-11-03", 245_000),
            debit("too-small", "chk", "2025-11-03", 120_000),
            debit("too-soon", "chk", "2025-10-10", 245_000),
        ];
        let free: BTreeSet<String> = debits.iter().map(|d| d.id.clone()).collect();
        let loans = vec![loan(L1, "7310")];
        let found = proposals(std::slice::from_ref(&s1), &loans, &debits, &free);
        let ids: Vec<(&str, bool)> = found
            .iter()
            .map(|p| (p.observation_id.as_str(), p.evidence))
            .collect();
        assert_eq!(ids, vec![("oct", true), ("nov", false)]);

        // Two loans whose last payments look alike: the debit is nobody's.
        let mut s2 = s1.clone();
        s2.statement.loan_last4 = "5562".into();
        s2.observation_ids = vec!["oct2".into()];
        let mut debits2 = debits.clone();
        debits2.push(debit("oct2", "chk", "2025-10-02", 245_000));
        let free2: BTreeSet<String> = ["nov".to_string()].into();
        let loans2 = vec![loan(L1, "7310"), loan(L2, "5562")];
        assert!(proposals(&[s1, s2], &loans2, &debits2, &free2).is_empty());
    }

    #[test]
    fn detail_flags_unresolved_anticipated_legs_and_a_differing_monarch_split() {
        let expense = vec![(INTEREST.to_string(), "Mortgage interest".to_string())];
        let assets = vec![(ESCROW.to_string(), "Escrow".to_string())];
        let none = Choices::new();
        let evidence = Proposal {
            observation_id: "oct".into(),
            loan: loan(L1, "7310"),
            statement: statement(245_000, 61_240, 138_810, 44_950),
            evidence: true,
        };
        let monarch = vec![
            ("Mortgage".to_string(), 200_000),
            ("Escrow".to_string(), 45_000),
        ];
        let input = DetailInputs {
            proposal: &evidence,
            payment_minor: 245_000,
            currency: "USD",
            monarch_rows: &monarch,
            expense: &expense,
            escrow_assets: &assets,
            posted_markers: &BTreeSet::new(),
            defaults: &none,
            overrides: &none,
            edits: None,
        };
        let d = detail(&input);
        assert_eq!(d.base_source, LegSource::Evidence);
        assert_eq!(d.monarch_agrees, Some(false));
        assert!(d.flags().contains(&"monarch_split_differs"));
        assert_eq!(d.commit_block(), None);
        assert_eq!(d.leg_accounts[0].0, LOAN_LEDGER);

        let anticipated = Proposal {
            evidence: false,
            ..evidence.clone()
        };
        let d = detail(&DetailInputs {
            proposal: &anticipated,
            monarch_rows: &[],
            ..input
        });
        assert_eq!(d.base_source, LegSource::Anticipated);
        assert_eq!(d.commit_block(), Some("legs_unresolved"));
        assert!(d.flags().contains(&"legs_unresolved"));

        // Accepting the legs as edits makes them the reviewer's (override).
        let edits: Vec<LegEdit> = d.legs.iter().map(LegEdit::from_leg).collect();
        let d = detail(&DetailInputs {
            proposal: &anticipated,
            monarch_rows: &[],
            edits: Some(&edits),
            ..input
        });
        assert!(d.legs.iter().all(|l| l.source == LegSource::Override));
        assert_eq!(d.commit_block(), None);
        assert!(edits_use_known_accounts(&edits, &d.leg_accounts));
    }

    fn ev(id: &str, commit: &str, disbursement: bool, superseded: bool) -> MortgageEventRow {
        MortgageEventRow {
            event_id: id.into(),
            commit_id: commit.into(),
            recipe_id: "mortgage_payment".into(),
            description: if disbursement {
                "escrow_disbursement"
            } else {
                "mortgage_payment"
            }
            .into(),
            effective_date: "2025-12-15".into(),
            is_reversal: false,
            superseded,
            group_ids: Vec::new(),
            observation_ids: if disbursement {
                Vec::new()
            } else {
                vec!["obs".into()]
            },
            lines: vec![
                ("tax".into(), "debit".into(), 120_500),
                ("escrow".into(), "credit".into(), 120_500),
            ],
        }
    }

    fn marker(sha: &str, commit: &str) -> MarkerLinkRow {
        MarkerLinkRow {
            sha256: sha.into(),
            observation_id: "obs".into(),
            commit_id: commit.into(),
        }
    }

    #[test]
    fn a_marker_counts_only_while_its_commit_holds_a_current_disbursement() {
        let live = vec![ev("p1", "c1", false, false), ev("d1", "c1", true, false)];
        let markers = vec![marker("m1", "c1")];
        assert_eq!(
            active_markers(&live, &markers),
            BTreeSet::from(["m1".to_string()])
        );
        assert_eq!(disbursements_of(&live, "p1").len(), 1);
        assert_eq!(
            payment_of(&live, "obs").map(|p| p.event_id.as_str()),
            Some("p1")
        );
        assert!(orphan_disbursements(&live).is_empty());

        // The payment and its disbursement are reversed: the marker clears.
        let reversed = vec![
            ev("p1", "c1", false, true),
            ev("d1", "c1", true, true),
            ev("p2", "c2", false, false),
        ];
        assert!(active_markers(&reversed, &markers).is_empty());
        assert!(disbursements_of(&reversed, "p1").is_empty());
        assert!(orphan_disbursements(&reversed).is_empty());

        // Reposted by the correction commit c2: active again, once.
        let reposted = vec![
            ev("p1", "c1", false, true),
            ev("d1", "c1", true, true),
            ev("p2", "c2", false, false),
            ev("d2", "c2", true, false),
        ];
        let markers = vec![marker("m1", "c1"), marker("m1", "c2")];
        assert_eq!(active_markers(&reposted, &markers).len(), 1);
        assert_eq!(disbursements_of(&reposted, "p2").len(), 1);

        // A payment reversed without its disbursement leaves an orphan.
        let orphan = vec![ev("p1", "c1", false, true), ev("d1", "c1", true, false)];
        assert_eq!(
            orphan_disbursements(&orphan),
            vec![("d1".to_string(), "c1".to_string())]
        );
    }

    #[test]
    fn a_repost_keeps_the_reversed_accounts_and_skips_what_another_payment_posted() {
        let reversed = vec![ev("d1", "c1", true, true)];
        let items = vec![EscrowDisbursement {
            date: "2025-12-15".into(),
            label: "Property tax".into(),
            kind: DisbursementKind::PropertyTax,
            amount_minor: 120_500,
        }];
        let plan = repost_plan(
            "loan",
            &items,
            &BTreeSet::new(),
            &reversed,
            &BTreeMap::new(),
            None,
        )
        .expect("plan");
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].expense_account_id, "tax");
        assert_eq!(plan[0].escrow_account_id, "escrow");
        let posted: BTreeSet<String> = plan.iter().map(|p| sha256_hex(&p.marker)).collect();
        assert!(
            repost_plan("loan", &items, &posted, &reversed, &BTreeMap::new(), None)
                .expect("plan")
                .is_empty()
        );
        // Nothing reversed to copy from, and no default: refused.
        assert_eq!(
            repost_plan(
                "loan",
                &items,
                &BTreeSet::new(),
                &[],
                &BTreeMap::new(),
                None
            ),
            Err("disbursement_no_escrow_asset")
        );
    }
}
