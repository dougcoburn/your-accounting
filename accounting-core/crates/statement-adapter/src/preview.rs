//! Read-only views of a statement document for agents and previews.
//!
//! [`statement_sections`] lists each account section with its period and
//! transaction count. [`preview_statement_sections`] runs the same checks as
//! an import (mapping, balance roll, duplicate ids, the chain) and reports
//! what a commit would do, without opening a write transaction. Neither
//! returns a description or an amount.

use accounting_kernel::v2::{date_gap, Kernel};

use crate::error::{ChainDetail, ChainSide, ImportError};
use crate::parse::parse_document;
use crate::{prepare, ImportRequest};

/// One account section of a statement document. `key` is the map key (last 4
/// when printed, else `account_key`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementSection {
    pub bank: String,
    pub layout: String,
    pub kind: String,
    pub key: String,
    pub product: String,
    pub last4: Option<String>,
    pub period_start: String,
    pub period_end: String,
    pub transactions: u32,
}

pub fn statement_sections(json: &str) -> Result<Vec<StatementSection>, ImportError> {
    let doc = parse_document(json)?;
    Ok(doc
        .accounts
        .iter()
        .map(|account| StatementSection {
            bank: doc.bank.clone(),
            layout: doc.layout.clone(),
            kind: account.kind.clone(),
            key: account.map_key().to_string(),
            product: account.product.clone(),
            last4: account.number_last4.clone(),
            period_start: account.period_start.clone(),
            period_end: account.period_end.clone(),
            transactions: u32::try_from(account.transactions.len()).unwrap_or(u32::MAX),
        })
        .collect())
}

/// What importing the selected sections would do. Counts only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportPreview {
    /// Rows with no current observation for this feed and transaction id.
    pub new: u32,
    /// Rows whose current observation has a different row hash.
    pub revised: u32,
    /// Rows already stored with the same row hash.
    pub unchanged: u32,
    /// Sections whose closing for this period is already stored, same value.
    pub closings_recorded: u32,
    pub sections: u32,
    /// Chain breaks importing would record as account issues (ADR 0014):
    /// before this statement, and after it when a later statement is
    /// already stored. A break does not stop the import.
    pub chain: Vec<ChainDetail>,
}

impl ImportPreview {
    /// Importing would write nothing: every row and every closing is stored.
    pub fn already_imported(&self) -> bool {
        self.new == 0 && self.revised == 0 && self.closings_recorded == self.sections
    }
}

/// `import_statement_sections` without the write: the same validation, and
/// a per-row comparison with what is stored. Errors are the ones an import
/// would return (for example `column=account`), and the chain breaks it
/// would record.
pub fn preview_statement_sections(
    kernel: &Kernel,
    request: &ImportRequest<'_>,
    sections: Option<&[usize]>,
) -> Result<ImportPreview, ImportError> {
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
    let ready = prepare(kernel, request, &doc)?;
    let mut preview = ImportPreview {
        sections: u32::try_from(ready.len()).unwrap_or(u32::MAX),
        ..ImportPreview::default()
    };
    for account in &ready {
        for row in &account.rows {
            match kernel
                .observation_by_external_id(request.feed_id, &row.external_id)
                .map_err(ImportError::kernel)?
            {
                None => preview.new += 1,
                Some(stored) if stored.row_hash == row.row_hash => preview.unchanged += 1,
                Some(_) => preview.revised += 1,
            }
        }
        let stored = kernel
            .statement_closing(
                &account.financial_account_id,
                &account.period_start,
                &account.period_end,
            )
            .map_err(ImportError::kernel)?;
        if stored == Some(account.closing_minor) {
            preview.closings_recorded += 1;
        }
        if let Some(before) = &account.chain_before {
            preview.chain.push(before.clone());
        }
        let next = kernel
            .next_statement(&account.financial_account_id, &account.period_end)
            .map_err(ImportError::kernel)?;
        if let Some(next) = next {
            match next.opening_minor {
                Some(opening) if opening != account.closing_minor => {
                    preview.chain.push(ChainDetail {
                        side: ChainSide::After,
                        prior_period_end: account.period_end.clone(),
                        prior_closing_minor: account.closing_minor,
                        gap: date_gap(&account.period_end, &next.period_start),
                        period_start: next.period_start,
                        opening_minor: opening,
                        opening_computed: next.opening_computed,
                    });
                }
                _ => {}
            }
        }
    }
    Ok(preview)
}
