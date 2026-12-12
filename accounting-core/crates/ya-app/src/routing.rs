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
use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::{IssueSync, Kernel};
use statement_adapter::{
    error_column, extract_statement_files, import_statement_sections, is_placeholder_key,
    repoint_config_text, statement_accounts, write_config_text, AccountBinding, ConfigAccount,
    ImportConfig, ImportRequest, UnmappedHeading, UnsupportedDetail,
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
    /// Set when the mapping row named a stale entity and the section was
    /// routed to the entity that holds the account.
    pub mapping_note: Option<String>,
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

/// Where a mapping row's financial account actually is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountHome {
    /// In the entity the row names.
    Named,
    /// Not in the named entity but in this one (account ids are unique across
    /// entities, so the account is unambiguous): the row's entity is stale.
    Elsewhere(String),
    /// In no entity: deleted, or the row was hand-edited.
    Missing,
    /// The named entity could not read it.
    Unreadable(String),
}

pub type KernelCache = HashMap<String, Result<(RegisteredEntity, Kernel), AppError>>;

/// Find `financial_account_id`, starting with `slug` (already opened in
/// `kernels`), then every other registered entity.
pub fn locate_account(
    registry: &Registry,
    kernels: &mut KernelCache,
    entities: &[RegisteredEntity],
    slug: &str,
    financial_account_id: &str,
) -> AccountHome {
    if let Some(Ok((_, kernel))) = kernels.get(slug) {
        match kernel.financial_account(financial_account_id) {
            Ok(Some(_)) => return AccountHome::Named,
            Ok(None) => {}
            Err(err) => return AccountHome::Unreadable(AppError::from(err).message),
        }
    }
    for other in entities.iter().filter(|entity| entity.slug != slug) {
        let opened = kernels
            .entry(other.slug.clone())
            .or_insert_with(|| registry.open_checked(&other.slug));
        if let Ok((_, kernel)) = opened {
            if matches!(kernel.financial_account(financial_account_id), Ok(Some(_))) {
                return AccountHome::Elsewhere(other.slug.clone());
            }
        }
    }
    AccountHome::Missing
}

/// The `Broken`/`Failed` message for a row whose account is not usable, or
/// `None` when the section can go ahead (possibly in another entity).
pub fn account_home_problem(home: &AccountHome, slug: &str, id: &str) -> Option<String> {
    match home {
        AccountHome::Named | AccountHome::Elsewhere(_) => None,
        AccountHome::Missing => Some(format!(
            "accounts.toml maps this section to financial account {id} in entity {slug}, but no entity has that account (deleted, or the row was edited); map the section again"
        )),
        AccountHome::Unreadable(message) => Some(format!(
            "entity {slug}: the mapped financial account {id} could not be read: {message}"
        )),
    }
}

/// The note for a row whose entity is stale.
pub fn stale_entity_note(named: &str, actual: &str) -> String {
    format!(
        "accounts.toml names entity {named} for this section, but its account is in entity {actual}; it is routed to {actual}"
    )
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
    let mut kernels: KernelCache = HashMap::new();
    let mut repoint: Vec<(String, String)> = Vec::new();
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
                mapping_note: None,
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
            let Some(mut slug) = row_entity(row, default_entity, &entities) else {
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
            if let Err(err) = opened {
                result.status = SectionStatus::Failed {
                    column: "entity".to_string(),
                    message: format!("entity {slug}: {}", err.message),
                };
                routed.sections.push(result);
                continue;
            }
            let home = locate_account(
                &registry,
                &mut kernels,
                &entities,
                &slug,
                &row.financial_account_id,
            );
            if let Some(message) = account_home_problem(&home, &slug, &row.financial_account_id) {
                result.status = SectionStatus::Failed {
                    column: "account".to_string(),
                    message,
                };
                routed.sections.push(result);
                continue;
            }
            if let AccountHome::Elsewhere(actual) = home {
                result.mapping_note = Some(stale_entity_note(&slug, &actual));
                if !repoint
                    .iter()
                    .any(|(id, _)| id == &row.financial_account_id)
                {
                    repoint.push((row.financial_account_id.clone(), actual.clone()));
                }
                slug = actual;
            }
            let Some(Ok((entity, kernel))) = kernels.get_mut(&slug) else {
                result.status = SectionStatus::Failed {
                    column: "entity".to_string(),
                    message: format!("entity {slug} could not be opened"),
                };
                routed.sections.push(result);
                continue;
            };
            let entity = entity.clone();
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
    drop(kernels);
    repoint_rows(data_dir, &repoint, &mut out);
    Ok(out)
}

/// Rewrite stale `entity = ...` on the rows of accounts that were found in
/// another entity, so the next scan is clean. A failed rewrite is noted on the
/// affected sections; the imports themselves already went to the right entity.
fn repoint_rows(data_dir: &Path, repoint: &[(String, String)], out: &mut [RoutedFile]) {
    let config_path = data_dir.join("accounts.toml");
    for (id, slug) in repoint {
        let fixed = fs::read_to_string(&config_path)
            .ok()
            .and_then(|text| repoint_config_text(&text, id, slug).ok())
            .is_some_and(|(text, changed)| {
                changed == 0 || write_config_text(&config_path, &text).is_ok()
            });
        let suffix = if fixed {
            format!(" (accounts.toml now names {slug})")
        } else {
            format!(" (accounts.toml could not be rewritten; set entity = \"{slug}\" on its row)")
        };
        for section in out.iter_mut().flat_map(|file| file.sections.iter_mut()) {
            let routed_here = section
                .entity
                .as_ref()
                .is_some_and(|entity| &entity.slug == slug);
            if let Some(note) = section.mapping_note.as_mut().filter(|_| routed_here) {
                if note.ends_with(&format!("it is routed to {slug}")) {
                    note.push_str(&suffix);
                }
            }
        }
    }
}
