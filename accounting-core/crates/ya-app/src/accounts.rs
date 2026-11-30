//! Financial accounts and their backing ledger accounts.
//!
//! Creating a transparent financial account also creates its ledger account
//! in the same commit (owner decision for `ya serve`). The ledger kind
//! follows ADR 0008: checking, savings, cash, store credit -> `cash` (asset); credit
//! card -> `card` (liability); loan -> `loan` (liability); brokerage,
//! retirement, HSA -> `investment` (asset); real estate, vehicle ->
//! `fixed_asset` (asset: property whose value is tracked over time from
//! estimates); gift card, other asset -> `other_asset` (asset; schema
//! migration 2).
//!
//! Tracking mode (ADR 0005, amended 2026-11-29): black box is for cash only.
//! Every other kind, brokerage and HSA included, is transparent. A black-box
//! account "has no tracking asset; it always reads zero" (ADR 0005 amendment),
//! so it gets no backing ledger account here.

use accounting_kernel::v2::{
    AccountIssue, AccountType, CoverageGap, DerivedOpening, FinancialAccountRow, FinancialKind,
    Kernel, LedgerAccountRow, LedgerKind, NewFinancialAccount, NewLedgerAccount, TrackingMode,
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
    ("real_estate", "Real estate (fixed asset)"),
    ("vehicle", "Vehicle (fixed asset)"),
    ("other_asset", "Other asset"),
    ("other_liability", "Other liability"),
];

pub fn ledger_for(kind: FinancialKind) -> (AccountType, LedgerKind) {
    use FinancialKind as F;
    match kind {
        F::Checking | F::Savings | F::Cash | F::StoreCredit => {
            (AccountType::Asset, LedgerKind::Cash)
        }
        F::CreditCard => (AccountType::Liability, LedgerKind::Card),
        F::Loan | F::OtherLiability => (AccountType::Liability, LedgerKind::Loan),
        F::Brokerage | F::Retirement | F::Hsa => (AccountType::Asset, LedgerKind::Investment),
        F::RealEstate | F::Vehicle => (AccountType::Asset, LedgerKind::FixedAsset),
        F::GiftCard | F::OtherAsset => (AccountType::Asset, LedgerKind::OtherAsset),
    }
}

/// Whether the user may pick black box for this kind: cash only (the
/// kernel's `TrackingMode::allowed_for` is the rule; this mirrors it).
pub fn black_box_allowed(kind: FinancialKind) -> bool {
    TrackingMode::BlackBox.allowed_for(kind)
}

/// Why an existing row no longer fits the current rules, if it does not:
/// a black-box account of a kind other than cash, or a ledger account of a
/// kind the current mapping would not choose (both allowed by migration 1).
/// Such rows stay as created; nothing rewrites them.
pub fn legacy_note(account: &FinancialAccountRow, ledger: &[LedgerAccountRow]) -> Option<String> {
    let kind = FinancialKind::parse(&account.kind).ok()?;
    if account.tracking_mode == TrackingMode::BlackBox.as_str() && !black_box_allowed(kind) {
        return Some(format!(
            "black box, which is now for cash only; kept as created ({} accounts are transparent)",
            account.kind
        ));
    }
    let (_, expected) = ledger_for(kind);
    ledger
        .iter()
        .find(|row| row.kind != expected.as_str())
        .map(|row| {
            format!(
                "ledger kind {} was chosen under the earlier rule; new {} accounts get {}",
                row.kind,
                account.kind,
                expected.as_str()
            )
        })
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
            "black box is for cash accounts only; brokerage, HSA and every other kind are transparent",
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
    /// Open balance mismatches between adjacent statements (ADR 0014), newest first.
    pub open_issues: Vec<AccountIssue>,
    /// Coverage gaps (information, computed on the fly), oldest first.
    pub coverage_gaps: Vec<CoverageGap>,
    /// Opening balance derived from the earliest imported statement.
    pub opening: Option<DerivedOpening>,
}

pub fn list_accounts(kernel: &Kernel) -> Result<Vec<AccountListing>, AppError> {
    let mut out = Vec::new();
    for account in kernel.list_financial_accounts()? {
        let ledger = kernel.ledger_accounts_for_financial_account(&account.id)?;
        let open_issues = kernel.account_issues(Some(&account.id), true)?;
        let chain = kernel.account_chain(&account.id)?;
        out.push(AccountListing {
            account,
            ledger,
            open_issues,
            coverage_gaps: chain.gaps,
            opening: chain.opening,
        });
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
