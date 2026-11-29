//! Financial accounts and their backing ledger accounts.
//!
//! Creating a transparent financial account also creates its ledger account
//! in the same commit (owner decision for `ya serve`). The ledger kind
//! follows ADR 0008: checking, savings, cash-like -> `cash` (asset); credit
//! card -> `card` (liability); loan -> `loan` (liability); brokerage,
//! retirement, HSA -> `investment` (asset); real estate, vehicle, other asset
//! -> `fixed_asset` (asset).
//!
//! Tracking mode (ADR 0005): HSA is always transparent. Brokerage and cash
//! may be black box. Every other kind is transparent in month 1. A black-box
//! account "has no tracking asset; it always reads zero" (ADR 0005 amendment),
//! so it gets no backing ledger account here.

use accounting_kernel::v2::{
    AccountType, FinancialAccountRow, FinancialKind, Kernel, LedgerAccountRow, LedgerKind,
    NewFinancialAccount, NewLedgerAccount, TrackingMode,
};

use crate::error::AppError;

pub const CURRENCY: &str = "USD";

/// Kinds offered in the UI, in display order, with a label.
pub const KINDS: &[(&str, &str)] = &[
    ("checking", "Checking"),
    ("savings", "Savings"),
    ("credit_card", "Credit card"),
    ("loan", "Loan"),
    ("hsa", "HSA"),
    ("brokerage", "Brokerage"),
    ("retirement", "Retirement"),
    ("cash", "Cash"),
    ("gift_card", "Gift card"),
    ("store_credit", "Store credit"),
    ("real_estate", "Real estate"),
    ("vehicle", "Vehicle"),
    ("other_asset", "Other asset"),
    ("other_liability", "Other liability"),
];

pub fn ledger_for(kind: FinancialKind) -> (AccountType, LedgerKind) {
    use FinancialKind as F;
    match kind {
        F::Checking | F::Savings | F::Cash | F::GiftCard | F::StoreCredit => {
            (AccountType::Asset, LedgerKind::Cash)
        }
        F::CreditCard => (AccountType::Liability, LedgerKind::Card),
        F::Loan | F::OtherLiability => (AccountType::Liability, LedgerKind::Loan),
        F::Brokerage | F::Retirement | F::Hsa => (AccountType::Asset, LedgerKind::Investment),
        F::RealEstate | F::Vehicle | F::OtherAsset => (AccountType::Asset, LedgerKind::FixedAsset),
    }
}

/// Whether the user may pick black box for this kind.
pub fn black_box_allowed(kind: FinancialKind) -> bool {
    matches!(kind, FinancialKind::Brokerage | FinancialKind::Cash)
}

/// The financial kind a statement's `kind` suggests (`deposit`, `card`, `loan`).
pub fn suggested_kind(statement_kind: &str) -> &'static str {
    match statement_kind {
        "card" => "credit_card",
        "loan" => "loan",
        _ => "checking",
    }
}

#[derive(Debug, Clone)]
pub struct AccountForm {
    pub name: String,
    pub kind: String,
    pub tracking_mode: String,
    pub institution: String,
    pub last4: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedAccount {
    pub financial_account_id: String,
    pub ledger_account_id: Option<String>,
}

/// Validate the form, then create the financial account and (when
/// transparent) its ledger account in one commit.
pub fn create_account(kernel: &mut Kernel, form: &AccountForm) -> Result<CreatedAccount, AppError> {
    let name = form.name.trim();
    if name.is_empty() || name.len() > 120 || name.chars().any(char::is_control) {
        return Err(AppError::new(
            "name",
            "enter an account name of 1 to 120 characters",
        ));
    }
    let kind = FinancialKind::parse(form.kind.trim())
        .map_err(|_| AppError::new("kind", "pick an account kind"))?;
    let mode = match form.tracking_mode.trim() {
        "" => TrackingMode::Transparent,
        value => TrackingMode::parse(value)
            .map_err(|_| AppError::new("tracking_mode", "pick a tracking mode"))?,
    };
    if mode == TrackingMode::BlackBox && !black_box_allowed(kind) {
        return Err(AppError::new(
            "tracking_mode",
            "only brokerage and cash accounts can be black box; HSA and the rest are transparent",
        ));
    }
    let last4 = form.last4.trim();
    let last4 = if last4.is_empty() {
        None
    } else if last4.len() == 4 && last4.bytes().all(|b| b.is_ascii_digit()) {
        Some(last4.to_string())
    } else {
        return Err(AppError::new(
            "last4",
            "last 4 must be exactly four digits, or empty",
        ));
    };
    let institution = form.institution.trim();
    if institution.len() > 120 || institution.chars().any(char::is_control) {
        return Err(AppError::new(
            "institution",
            "institution is at most 120 characters",
        ));
    }
    let revision = kernel.revision()?;
    let mut tx = kernel.begin_transaction(Some(revision))?;
    let financial_account_id = tx.create_financial_account(NewFinancialAccount {
        id: None,
        name: name.to_string(),
        kind,
        currency: CURRENCY.to_string(),
        tracking_mode: mode,
        institution: (!institution.is_empty()).then(|| institution.to_string()),
        last4,
    })?;
    let ledger_account_id = if mode == TrackingMode::Transparent {
        let (account_type, ledger_kind) = ledger_for(kind);
        Some(tx.create_ledger_account(NewLedgerAccount {
            id: None,
            financial_account_id: Some(financial_account_id.clone()),
            account_type,
            kind: ledger_kind,
            parent_id: None,
            name: name.to_string(),
        })?)
    } else {
        None
    };
    tx.commit()?;
    Ok(CreatedAccount {
        financial_account_id,
        ledger_account_id,
    })
}

#[derive(Debug, Clone)]
pub struct AccountListing {
    pub account: FinancialAccountRow,
    pub ledger: Vec<LedgerAccountRow>,
}

pub fn list_accounts(kernel: &Kernel) -> Result<Vec<AccountListing>, AppError> {
    let mut out = Vec::new();
    for account in kernel.list_financial_accounts()? {
        let ledger = kernel.ledger_accounts_for_financial_account(&account.id)?;
        out.push(AccountListing { account, ledger });
    }
    Ok(out)
}

/// A key or number as shown on screen: every run of more than 4 digits is
/// cut to `…` and its last 4.
pub fn display_key(key: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.len() > 4 {
            out.push('…');
            out.push_str(&run[run.len() - 4..]);
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for ch in key.chars() {
        if ch.is_ascii_digit() {
            run.push(ch);
        } else {
            flush(&mut run, &mut out);
            out.push(ch);
        }
    }
    flush(&mut run, &mut out);
    out
}
