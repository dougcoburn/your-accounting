//! Statement-file feed adapter.
//!
//! Canonical bank-statement JSON (schema 1.0.0 or 1.1.0) becomes observations
//! on an existing financial account. Identity is the feed id, the transaction
//! id, and that account (the same rule as an OFX FITID). The same id and the
//! same row hash is a no-op. A changed hash appends a revision. This adapter
//! does not void: a later statement that omits an id leaves the observation.
//!
//! Account mapping is `(bank, kind, key) -> financial account`. `key` is
//! `number_last4` when the statement prints one, otherwise `account_key`, so
//! a checking account and a card that share a last 4 stay distinct. An
//! unmapped account, or one that is not a single USD account, fails the whole
//! file with the map-or-create message and writes nothing.
//!
//! The ending balance is stored on the existing `statements` and
//! `balance_assertions` tables (`source = statement`). No schema column was
//! added. A deposit closing is `opening + credits − debits`. A card or loan
//! closing is the amount owed: `opening − credits + debits`. That owed-positive
//! figure is what the kernel stores for a liability. The chain never stops
//! an import (ADR 0014). After the commit the file's net movement (closing
//! minus opening) is cached and the account's issues are re-synced
//! (`Kernel::sync_account_issues`): openings are derived from the current
//! closing and that movement, adjacent statements (at most 7 days apart)
//! whose balances differ are a balance mismatch, and statements further apart
//! leave a coverage gap (information). Both neighbours are rechecked, so
//! statements can arrive in any order.
//!
//! `date` is the posted date. When schema 1.1.0 includes `transaction_date`,
//! that is the occurred date; otherwise both dates are `date`. The row hash
//! includes `transaction_date`, so a date that appears on a later file is a
//! revision. Errors name the account key and the statement period, never a
//! description or an amount.

mod balance;
mod error;
mod headings;
mod local;
mod parse;
mod preview;
mod system;
mod unsupported;

use std::collections::BTreeSet;

use accounting_kernel::v2::{
    ImportBatch, ImportOutcome, IssueSync, Kernel, NewFeed, ObservationInput, StatementClosing,
    StatementMovement,
};
use sha2::{Digest, Sha256};

use crate::balance::{roll, BalanceKind};
use crate::parse::{parse_document, ParsedAccount, ParsedTxn, StatementDoc};
pub use crate::preview::{
    preview_statement_sections, statement_sections, ImportPreview, StatementSection,
};

pub use crate::error::{AccountFault, ChainDetail, ChainKind, ChainSide, ImportError};
pub use crate::headings::{is_placeholder_key, UnmappedHeading};
pub use crate::local::{
    append_config_account, append_hint_account, ensure_hint_feed, error_column,
    extract_statement_files, import_statement_files, import_statement_paths, load_config,
    monarch_account_key, repoint_config_text, statement_accounts, write_config_text, ConfigAccount,
    ExtractedFile, FileResult, FileStatus, HintAccount, ImportConfig, LocalOutcome,
    UnmappedAccount,
};
pub use crate::system::{new_id, open_entity, open_entity_with, RandomIds, UtcClock};
pub use crate::unsupported::UnsupportedDetail;

const IMPORTER: &str = "statement_json";
const IMPORTER_VERSION: &str = "1";
const CURRENCY: &str = "USD";

/// One configured account. `key` is the last 4, or `account_key` when no last 4 is printed.
#[derive(Debug, Clone, Copy)]
pub struct AccountBinding<'a> {
    pub bank: &'a str,
    pub kind: &'a str,
    pub key: &'a str,
    pub financial_account_id: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub struct ImportRequest<'a> {
    pub json: &'a str,
    pub feed_id: &'a str,
    pub feed_name: &'a str,
    pub expected_revision: i64,
    pub accounts: &'a [AccountBinding<'a>],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub inserted: u32,
    pub revised: u32,
    pub unchanged: u32,
    pub observation_ids: Vec<String>,
    pub noop: bool,
    pub seq: i64,
    pub pass_through: u32,
    pub computed_opening: u32,
    /// Per imported section, in order: the account's issues after the
    /// post-commit re-sync, or `None` when that side write failed (the
    /// import itself is committed; the next import of the account re-syncs).
    pub issues: Vec<Option<IssueSync>>,
}

pub(crate) struct ReadyAccount {
    pub(crate) financial_account_id: String,
    pub(crate) period_start: String,
    pub(crate) period_end: String,
    pub(crate) opening_minor: i64,
    pub(crate) closing_minor: i64,
    pub(crate) rows: Vec<ObservationInput>,
    pub(crate) kind: BalanceKind,
    /// The mismatch or coverage gap before this statement, if any (recorded
    /// or reported, never refused).
    pub(crate) chain_before: Option<ChainDetail>,
}

pub fn import_statement_json(
    kernel: &mut Kernel,
    request: &ImportRequest<'_>,
) -> Result<ImportReport, ImportError> {
    import_statement_sections(kernel, request, None)
}

/// `import_statement_json` limited to some account sections of the document
/// (0-based positions in `accounts`). The application uses this to route each
/// section to the entity database that owns its financial account. The
/// selected sections commit together; the others are not read.
pub fn import_statement_sections(
    kernel: &mut Kernel,
    request: &ImportRequest<'_>,
    sections: Option<&[usize]>,
) -> Result<ImportReport, ImportError> {
    let mut doc = parse_document(request.json)?;
    if let Some(sections) = sections {
        if sections.is_empty() || sections.iter().any(|index| *index >= doc.accounts.len()) {
            return Err(ImportError::file("section"));
        }
        let mut position = 0;
        doc.accounts.retain(|_| {
            let keep = sections.contains(&position);
            position += 1;
            keep
        });
    }
    let mut ready = prepare(kernel, request, &doc)?;
    let pass_through = ready
        .iter()
        .filter(|account| account.kind == BalanceKind::PassThrough)
        .count() as u32;
    let computed_opening = ready
        .iter()
        .filter(|account| account.kind == BalanceKind::Computed)
        .count() as u32;
    let mut rows = Vec::new();
    for account in &mut ready {
        rows.append(&mut account.rows);
    }
    let total = u32::try_from(rows.len()).unwrap_or(u32::MAX);

    // Coverage gaps before the import, to report which ones it filled.
    let gaps_before: Vec<_> = ready
        .iter()
        .map(|account| {
            kernel
                .coverage_gaps(&account.financial_account_id)
                .unwrap_or_default()
        })
        .collect();
    let mut tx = kernel
        .begin_transaction(Some(request.expected_revision))
        .map_err(ImportError::kernel)?;
    tx.ensure_feed(NewFeed {
        id: Some(request.feed_id.to_string()),
        kind: "bankstmt_json".to_string(),
        name: request.feed_name.to_string(),
    })
    .map_err(ImportError::kernel)?;
    let imported = tx
        .import_observations(ImportBatch {
            feed_id: request.feed_id.to_string(),
            importer_id: IMPORTER.to_string(),
            importer_version: IMPORTER_VERSION.to_string(),
            document_id: None,
            rows,
        })
        .map_err(ImportError::kernel)?;
    for account in &ready {
        tx.record_statement_closing(&StatementClosing {
            financial_account_id: account.financial_account_id.clone(),
            period_start: account.period_start.clone(),
            period_end: account.period_end.clone(),
            closing_minor: account.closing_minor,
            currency: CURRENCY.to_string(),
        })
        .map_err(ImportError::kernel)?;
    }
    let committed = tx.commit().map_err(ImportError::kernel)?;
    let mut report = report_from(
        imported,
        total,
        committed.noop,
        committed.seq,
        pass_through,
        computed_opening,
    );
    // Side tables (ADR 0014), after the commit: a failure here leaves the
    // import committed and is reported as an unchecked chain.
    for (account, before) in ready.iter().zip(gaps_before) {
        let movement = StatementMovement {
            financial_account_id: account.financial_account_id.clone(),
            period_start: account.period_start.clone(),
            period_end: account.period_end.clone(),
            movement_minor: account.closing_minor - account.opening_minor,
            opening_computed: account.kind == BalanceKind::Computed,
        };
        let synced = kernel
            .record_statement_movement(&movement)
            .and_then(|_| kernel.sync_account_issues(&account.financial_account_id))
            .ok()
            .map(|mut sync| {
                sync.gaps_filled = before
                    .into_iter()
                    .filter(|gap| {
                        !sync.gaps.iter().any(|now| {
                            now.prior_statement_id == gap.prior_statement_id
                                && now.statement_id == gap.statement_id
                        })
                    })
                    .collect();
                sync
            });
        report.issues.push(synced);
    }
    Ok(report)
}

pub(crate) fn prepare(
    kernel: &Kernel,
    request: &ImportRequest<'_>,
    doc: &StatementDoc,
) -> Result<Vec<ReadyAccount>, ImportError> {
    let mut ready = Vec::with_capacity(doc.accounts.len());
    let mut faults = Vec::new();
    for account in &doc.accounts {
        match prepare_account(kernel, request, doc, account) {
            Ok(item) => ready.push(item),
            Err(ImportError::Accounts(items)) => faults.extend(items),
            Err(other) => return Err(other),
        }
    }
    if !faults.is_empty() {
        return Err(ImportError::Accounts(faults));
    }
    Ok(ready)
}

fn prepare_account(
    kernel: &Kernel,
    request: &ImportRequest<'_>,
    doc: &StatementDoc,
    account: &ParsedAccount,
) -> Result<ReadyAccount, ImportError> {
    let financial_account_id = resolve_account(kernel, request, doc, account)?;
    let (credits, debits) = activity(account)?;
    let rolled = roll(&account.kind, account.summary, credits, debits).map_err(|column| {
        ImportError::account(
            &account.account_key,
            &account.period_start,
            &account.period_end,
            column,
        )
    })?;
    if duplicate_id(account) {
        return Err(ImportError::account(
            &account.account_key,
            &account.period_start,
            &account.period_end,
            "transaction_id",
        ));
    }
    let opening_source = if rolled.kind == BalanceKind::Computed {
        "computed"
    } else {
        "printed"
    };
    let chain_before = kernel
        .prior_statement_closing(&financial_account_id, &account.period_start)
        .map_err(ImportError::kernel)?
        .and_then(|prior| {
            ChainDetail::classify(
                ChainSide::Before,
                &prior.period_end,
                prior.closing_minor,
                &account.period_start,
                rolled.opening_minor,
                opening_source,
            )
        });
    let rows = account
        .transactions
        .iter()
        .map(|txn| observation(doc, account, &financial_account_id, txn))
        .collect();
    Ok(ReadyAccount {
        financial_account_id,
        period_start: account.period_start.clone(),
        period_end: account.period_end.clone(),
        opening_minor: rolled.opening_minor,
        closing_minor: rolled.closing_minor,
        rows,
        kind: rolled.kind,
        chain_before,
    })
}

fn resolve_account(
    kernel: &Kernel,
    request: &ImportRequest<'_>,
    doc: &StatementDoc,
    account: &ParsedAccount,
) -> Result<String, ImportError> {
    let unmapped = || {
        ImportError::account(
            &account.account_key,
            &account.period_start,
            &account.period_end,
            "account",
        )
    };
    let key = account.map_key();
    let mut matches = request.accounts.iter().filter(|binding| {
        binding.bank == doc.bank && binding.kind == account.kind && binding.key == key
    });
    let Some(binding) = matches.next() else {
        return Err(unmapped());
    };
    if matches.next().is_some() {
        return Err(unmapped());
    }
    let row = kernel
        .financial_account(binding.financial_account_id)
        .map_err(ImportError::kernel)?;
    match row {
        Some(row) if row.currency == CURRENCY => Ok(row.id),
        _ => Err(unmapped()),
    }
}

fn activity(account: &ParsedAccount) -> Result<(i64, i64), ImportError> {
    let mut credits: i128 = 0;
    let mut debits: i128 = 0;
    for txn in &account.transactions {
        if txn.direction == "credit" {
            credits += i128::from(txn.amount_minor);
        } else {
            debits += i128::from(txn.amount_minor);
        }
    }
    match (i64::try_from(credits), i64::try_from(debits)) {
        (Ok(credits), Ok(debits)) => Ok((credits, debits)),
        _ => Err(ImportError::account(
            &account.account_key,
            &account.period_start,
            &account.period_end,
            "amount",
        )),
    }
}

fn duplicate_id(account: &ParsedAccount) -> bool {
    let mut seen = BTreeSet::new();
    account
        .transactions
        .iter()
        .any(|txn| !seen.insert(txn.transaction_id.as_str()))
}

fn observation(
    doc: &StatementDoc,
    account: &ParsedAccount,
    financial_account_id: &str,
    txn: &ParsedTxn,
) -> ObservationInput {
    let occurred = txn
        .transaction_date
        .clone()
        .unwrap_or_else(|| txn.date.clone());
    ObservationInput {
        id: None,
        external_id: txn.transaction_id.clone(),
        financial_account_id: financial_account_id.to_string(),
        cross_check_account_id: None,
        occurred_date: occurred,
        posted_date: Some(txn.date.clone()),
        direction: if txn.direction == "credit" {
            "inflow".to_string()
        } else {
            "outflow".to_string()
        },
        amount_minor: txn.amount_minor,
        currency: CURRENCY.to_string(),
        description: txn.description.clone(),
        row_hash: row_hash(txn),
        payload_json: payload(doc, account, txn),
        corroborates_id: None,
    }
}

fn row_hash(txn: &ParsedTxn) -> String {
    let occurred = txn.transaction_date.as_deref().unwrap_or("");
    let check = txn.check_number.as_deref().unwrap_or("");
    let line = format!(
        "statement-row-v1\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        txn.transaction_id,
        txn.date,
        occurred,
        txn.direction,
        txn.amount,
        txn.section,
        check,
        txn.description
    );
    format!("{:x}", Sha256::digest(line.as_bytes()))
}

fn payload(doc: &StatementDoc, account: &ParsedAccount, txn: &ParsedTxn) -> String {
    let mut body = serde_json::json!({
        "schema_version": doc.schema_version,
        "bank": doc.bank,
        "layout": doc.layout,
        "account_key": account.account_key,
        "kind": account.kind,
        "product": account.product,
        "section": txn.section,
        "amount": txn.amount,
        "direction": txn.direction,
        "description": txn.description,
    });
    if let Some(occurred) = &txn.transaction_date {
        body["transaction_date"] = serde_json::Value::String(occurred.clone());
    }
    if let Some(check) = &txn.check_number {
        body["check_number"] = serde_json::Value::String(check.clone());
    }
    body.to_string()
}

fn report_from(
    imported: ImportOutcome,
    total: u32,
    noop: bool,
    seq: i64,
    pass_through: u32,
    computed_opening: u32,
) -> ImportReport {
    ImportReport {
        inserted: imported.inserted,
        revised: imported.revised,
        unchanged: total
            .saturating_sub(imported.inserted)
            .saturating_sub(imported.revised),
        observation_ids: imported.observation_ids,
        noop,
        seq,
        pass_through,
        computed_opening,
        issues: Vec::new(),
    }
}

#[cfg(test)]
mod golden {
    use sha2::{Digest, Sha256};

    #[test]
    fn transaction_id_formula_is_frozen() {
        let raw = "fakebank|fakebank.checking|9999|2026-09-02|credit|100.00|Synthetic|0";
        let hex = format!("{:x}", Sha256::digest(raw.as_bytes()));
        assert_eq!(&hex[..32], "94e9153cde4ddcc1b505d84f6a394ceb");
    }
}
