//! Per-account import routing.
//!
//! Each financial account belongs to exactly one entity, so one statement
//! file can feed several entity databases: every account section goes to the
//! entity named by its `[[account]]` row (`entity = "<slug>"`). A row without
//! an entity (written before `ya serve`) uses the default entity, or the only
//! registered entity. Each section commits on its own in its own database,
//! so results and failures are per section. Cross-entity handling of single
//! transactions is a recipe concern, not an import one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::{IssueSync, Kernel};
use statement_adapter::{
    error_column, extract_statement_files, import_statement_sections, is_placeholder_key,
    statement_accounts, AccountBinding, ConfigAccount, ImportConfig, ImportRequest,
    UnmappedHeading, UnsupportedDetail,
};

use crate::error::AppError;
use crate::registry::{RegisteredEntity, Registry};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionStatus {
    Imported {
        inserted: u32,
        revised: u32,
        unchanged: u32,
    },
    /// Already imported and unchanged.
    Skipped,
    /// No `[[account]]` row maps this `(bank, kind, key)`.
    Unmapped,
    Failed {
        column: String,
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct SectionResult {
    /// 0-based position in the document's `accounts`.
    pub section: usize,
    pub bank: String,
    pub kind: String,
    /// Map key: printed last 4, else `account_key`. Shown through `display_key`.
    pub key: String,
    pub product: String,
    pub last4: Option<String>,
    /// The entity this section was routed to, when routing got that far.
    pub entity: Option<RegisteredEntity>,
    /// No opening and no closing balance printed: a pass-through ("via")
    /// service such as a payment courier, not an account that holds money.
    /// The upload page does not offer to create an account for it.
    pub pass_through: bool,
    pub status: SectionStatus,
    /// After an import (or a re-import that wrote nothing): the account
    /// issues the re-sync opened and cleared, and every open one (ADR 0014).
    /// `None` when not imported or the re-sync could not run.
    pub issues: Option<IssueSync>,
}

#[derive(Debug, Clone)]
pub struct RoutedFile {
    /// 1-based position in the expanded input list.
    pub index: u32,
    pub path: PathBuf,
    /// A file-level failure (extractor, unreadable JSON, schema): no sections.
    pub error: Option<(String, String)>,
    /// Why the extractor refused the PDF, for an `unsupported` error.
    pub unsupported: Option<UnsupportedDetail>,
    /// Sections whose heading the extractor's map lacks, not imported, minus
    /// the ones the owner ignored.
    pub unmapped_headings: Vec<UnmappedHeading>,
    /// Sections skipped because the owner ignored their heading.
    pub ignored_headings: u32,
    pub sections: Vec<SectionResult>,
}

impl RoutedFile {
    pub fn has_unmapped(&self) -> bool {
        self.sections
            .iter()
            .any(|section| section.status == SectionStatus::Unmapped)
    }
}

/// Per account section of an extracted statement: true when its summary
/// prints none of the opening, closing or new balance (the statement
/// adapter's pass-through case: opening 0, closing 0). Read-only; the
/// adapter itself is unchanged.
pub fn pass_through_sections(json: &str) -> Vec<bool> {
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(accounts) = doc.get("accounts").and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    accounts
        .iter()
        .map(|account| {
            let summary = account.get("summary");
            ["beginning_balance", "ending_balance", "new_balance"]
                .iter()
                .all(|key| {
                    summary
                        .and_then(|map| map.get(*key))
                        .is_none_or(|v| v.is_null())
                })
        })
        .collect()
}

/// The entity a config row routes to: its own `entity`, else the default,
/// else the only registered entity.
pub fn row_entity(
    row: &ConfigAccount,
    default_entity: Option<&str>,
    entities: &[RegisteredEntity],
) -> Option<String> {
    row.entity
        .clone()
        .or_else(|| default_entity.map(str::to_string))
        .or_else(|| (entities.len() == 1).then(|| entities[0].slug.clone()))
}

/// Extract every file, then import each account section into its owning
/// entity's database.
pub fn import_routed(
    data_dir: &Path,
    config: &ImportConfig,
    default_entity: Option<&str>,
    paths: &[PathBuf],
    command: Option<&str>,
) -> Result<Vec<RoutedFile>, AppError> {
    let registry = Registry::open(data_dir)?;
    let entities = registry.list()?;
    let extracted = extract_statement_files(config, data_dir, paths, command)?;
    let ignored = registry.ignored_headings()?;
    let mut kernels: HashMap<String, Result<(RegisteredEntity, Kernel), AppError>> = HashMap::new();
    let mut out = Vec::with_capacity(extracted.len());
    for file in extracted {
        let mut routed = RoutedFile {
            index: file.index,
            path: file.path,
            error: None,
            unsupported: file.unsupported,
            unmapped_headings: Vec::new(),
            ignored_headings: 0,
            sections: Vec::new(),
        };
        for heading in file.unmapped_headings {
            if ignored.contains(&heading.heading_ref) {
                routed.ignored_headings += 1;
            } else {
                routed.unmapped_headings.push(heading);
            }
        }
        let json = match file.json {
            Ok(json) => json,
            Err(error) => {
                routed.error = Some(error);
                out.push(routed);
                continue;
            }
        };
        let accounts = match statement_accounts(&json) {
            Ok(accounts) => accounts,
            Err(err) => {
                routed.error = Some((error_column(&err).to_string(), err.to_string()));
                out.push(routed);
                continue;
            }
        };
        let pass_through = pass_through_sections(&json);
        for (section, account) in accounts.into_iter().enumerate() {
            if is_placeholder_key(&account.key) {
                continue;
            }
            let mut result = SectionResult {
                pass_through: pass_through.get(section).copied().unwrap_or(false),
                section,
                bank: account.bank.clone(),
                kind: account.kind.clone(),
                key: account.key.clone(),
                product: account.product.clone(),
                last4: account.last4.clone(),
                entity: None,
                status: SectionStatus::Unmapped,
                issues: None,
            };
            let rows: Vec<&ConfigAccount> = config
                .account
                .iter()
                .filter(|row| {
                    row.bank == account.bank && row.kind == account.kind && row.key == account.key
                })
                .collect();
            let row = match rows.as_slice() {
                [] => {
                    routed.sections.push(result);
                    continue;
                }
                [row] => *row,
                _ => {
                    result.status = SectionStatus::Failed {
                        column: "account".to_string(),
                        message: format!(
                            "account_key={} column=account: mapped by more than one row in accounts.toml",
                            account.key
                        ),
                    };
                    routed.sections.push(result);
                    continue;
                }
            };
            let Some(slug) = row_entity(row, default_entity, &entities) else {
                result.status = SectionStatus::Failed {
                    column: "entity".to_string(),
                    message: "this mapping names no entity; add entity = \"<slug>\" to its row"
                        .to_string(),
                };
                routed.sections.push(result);
                continue;
            };
            let opened = kernels
                .entry(slug.clone())
                .or_insert_with(|| registry.open_checked(&slug));
            let (entity, kernel) = match opened {
                Ok((entity, kernel)) => (entity.clone(), kernel),
                Err(err) => {
                    result.status = SectionStatus::Failed {
                        column: "entity".to_string(),
                        message: format!("entity {slug}: {}", err.message),
                    };
                    routed.sections.push(result);
                    continue;
                }
            };
            result.entity = Some(entity);
            let binding = [AccountBinding {
                bank: &row.bank,
                kind: &row.kind,
                key: &row.key,
                financial_account_id: &row.financial_account_id,
            }];
            let outcome = kernel
                .revision()
                .map_err(AppError::from)
                .and_then(|revision| {
                    import_statement_sections(
                        kernel,
                        &ImportRequest {
                            json: &json,
                            feed_id: &config.feed_id,
                            feed_name: &config.feed_name,
                            expected_revision: revision,
                            accounts: &binding,
                        },
                        Some(&[section]),
                    )
                    .map_err(|err| AppError::new(error_column(&err), err.to_string()))
                });
            if let Ok(report) = &outcome {
                result.issues = report.issues.first().cloned().flatten();
            }
            result.status = match outcome {
                Ok(report) if report.noop => SectionStatus::Skipped,
                Ok(report) => SectionStatus::Imported {
                    inserted: report.inserted,
                    revised: report.revised,
                    unchanged: report.unchanged,
                },
                Err(err) => SectionStatus::Failed {
                    column: err.code.to_string(),
                    message: if err.code == "account" {
                        format!(
                            "{}: the mapped financial account is not a USD account in this entity",
                            err.message
                        )
                    } else {
                        err.message
                    },
                },
            };
            routed.sections.push(result);
        }
        out.push(routed);
    }
    Ok(out)
}
