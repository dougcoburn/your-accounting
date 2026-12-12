//! Monarch CSV as a hint feed.
//!
//! Rows are observations of the hint feed named in `accounts.toml`. They are
//! stored, revised and voided like any other observation, and they are not
//! posted. Worklist counts skip that feed. A mapping is a last 4 on a
//! financial account, or a payroll name with no last 4. Errors name a row
//! and a column, never a merchant, amount or description.

use std::collections::BTreeMap;

use accounting_kernel::v2::{worklist_counts, WorklistCounts};
use monarch_adapter::{
    import_resolved_rows, parse_monarch_csv, preview_void, ParsedMonarchRow, ResolvedImport,
    ResolvedRow,
};
use statement_adapter::{append_hint_account, ensure_hint_feed, new_id, HintAccount, ImportConfig};

use crate::error::AppError;
use crate::service::Books;

/// Counts from one import, plus the worklist across every entity with the
/// hint feed left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintImport {
    pub data_rows: u32,
    pub inserted: u32,
    pub revised: u32,
    pub unchanged: u32,
    pub voided: u32,
    /// Rows that were voided earlier and stay voided. A voided row does not
    /// come back by uploading it again (ADR 0012; the restore is U42).
    pub still_voided: u32,
    pub worklist: WorklistCounts,
}

/// What an import would bind, without writing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintPreview {
    pub data_rows: u32,
    pub accounts: Vec<HintPreviewAccount>,
    /// Stored rows a complete-snapshot import would void. 0 unless asked for.
    pub would_void: u32,
    /// Rows in the file that were voided earlier and stay voided.
    pub still_voided: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintPreviewAccount {
    pub last4: Option<String>,
    pub entity: String,
    pub payroll: bool,
    pub rows: u32,
}

struct Bound {
    entity: String,
    last4: Option<String>,
    payroll: bool,
    row: ResolvedRow,
}

/// Save one hint mapping for `slug`. `role` is `last4` or `payroll`.
pub fn save_mapping(
    books: &Books,
    slug: &str,
    role: &str,
    financial_account_id: &str,
    name: &str,
) -> Result<(), AppError> {
    let (_, kernel) = books.entity_kernel(slug)?;
    let row = match role {
        "last4" => {
            let account = kernel
                .financial_account(financial_account_id)?
                .ok_or_else(|| AppError::new("account", "pick an account in this entity"))?;
            if account.currency != "USD" {
                return Err(AppError::new(
                    "account",
                    "map this account to an existing financial account or create one",
                ));
            }
            let Some(last4) = account.last4 else {
                return Err(AppError::new(
                    "account",
                    "that account has no last 4; map a payroll name instead",
                ));
            };
            HintAccount {
                last4: Some(last4),
                name: None,
                financial_account_id: Some(account.id),
                entity: Some(slug.to_string()),
                payroll: false,
            }
        }
        "payroll" => {
            let name = name.trim();
            if name.is_empty() {
                return Err(AppError::new(
                    "mapping",
                    "a payroll mapping needs the Monarch account name",
                ));
            }
            HintAccount {
                last4: None,
                name: Some(name.to_string()),
                financial_account_id: None,
                entity: Some(slug.to_string()),
                payroll: true,
            }
        }
        _ => {
            return Err(AppError::new(
                "mapping",
                "choose a last 4 or a payroll name",
            ))
        }
    };
    drop(kernel);
    books.ensure_config()?;
    ensure_hint_feed(&books.config_path(), &new_id()).map_err(AppError::from)?;
    append_hint_account(&books.config_path(), &row).map_err(|err| match err.to_string().as_str() {
        "column=duplicate" => AppError::new(
            "duplicate",
            "that Monarch account is already mapped; edit local-data/accounts.toml to change it",
        ),
        "column=config_value" => AppError::new(
            "mapping",
            "the account name cannot contain quotes, # or backslashes",
        ),
        _ => AppError::new("config", "cannot update local-data/accounts.toml"),
    })
}

/// Hint rows for `slug`: last 4, or the payroll name.
pub fn mappings_for(config: Option<&ImportConfig>, slug: &str) -> Vec<HintAccount> {
    let Some(config) = config else {
        return Vec::new();
    };
    config
        .hint_account
        .iter()
        .filter(|row| row.entity.as_deref() == Some(slug))
        .cloned()
        .collect()
}

/// Bind `csv` and report the mapping. Writes nothing. With
/// `complete_snapshot` it also counts the stored rows that import would void.
pub fn preview_csv(
    books: &Books,
    csv: &str,
    complete_snapshot: bool,
) -> Result<HintPreview, AppError> {
    let parsed = parse_monarch_csv(csv)?;
    if parsed.is_empty() {
        return Ok(HintPreview {
            data_rows: 0,
            accounts: Vec::new(),
            would_void: 0,
            still_voided: 0,
        });
    }
    let bound = bind(books, &parsed)?;
    let mut would_void = 0;
    let mut still_voided = 0;
    // Before the first import there is no hint feed, so nothing is stored.
    if let Some(feed_id) = books.config()?.and_then(|config| config.hint_feed_id) {
        let feed_name = String::new();
        for (slug, rows) in group_by_entity(bound.iter().map(|item| (&item.entity, &item.row))) {
            let (_, kernel) = books.entity_kernel(&slug)?;
            let counts = preview_void(
                &kernel,
                &ResolvedImport {
                    feed_id: &feed_id,
                    feed_name: &feed_name,
                    expected_revision: 0,
                    rows: &rows,
                    void_missing: complete_snapshot,
                },
            )?;
            would_void += counts.would_void;
            still_voided += counts.still_voided;
        }
    }
    Ok(HintPreview {
        data_rows: u32::try_from(parsed.len()).unwrap_or(u32::MAX),
        accounts: summarize(&bound),
        would_void,
        still_voided,
    })
}

fn group_by_entity<'a>(
    items: impl Iterator<Item = (&'a String, &'a ResolvedRow)>,
) -> BTreeMap<String, Vec<ResolvedRow>> {
    let mut grouped: BTreeMap<String, Vec<ResolvedRow>> = BTreeMap::new();
    for (entity, row) in items {
        grouped.entry(entity.clone()).or_default().push(row.clone());
    }
    grouped
}

/// Import `csv` into each mapped entity. Re-importing the same file adds no
/// rows. An ordinary upload only adds and updates: rows missing from the file
/// stay as they are, so a filtered export cannot void anything. Only
/// `complete_snapshot` voids stored rows that the file leaves out.
pub fn import_csv(
    books: &Books,
    csv: &str,
    complete_snapshot: bool,
) -> Result<HintImport, AppError> {
    let parsed = parse_monarch_csv(csv)?;
    let data_rows = u32::try_from(parsed.len()).unwrap_or(u32::MAX);
    if parsed.is_empty() {
        return Ok(HintImport {
            data_rows,
            inserted: 0,
            revised: 0,
            unchanged: 0,
            voided: 0,
            still_voided: 0,
            worklist: WorklistCounts {
                unreviewed: 0,
                interpreted: 0,
                reconciled: 0,
            },
        });
    }
    let bound = bind(books, &parsed)?;
    confirm_accounts(books, &bound)?;
    books.ensure_config()?;
    let feed_id = ensure_hint_feed(&books.config_path(), &new_id()).map_err(AppError::from)?;
    let config = books.config()?.ok_or_else(|| {
        AppError::new(
            "config",
            "local-data/accounts.toml cannot be read; fix it by hand",
        )
    })?;
    let feed_name = config
        .hint_feed_name
        .clone()
        .unwrap_or_else(|| "Monarch hints".to_string());
    let grouped = group_by_entity(bound.iter().map(|item| (&item.entity, &item.row)));
    let mut inserted = 0;
    let mut revised = 0;
    let mut unchanged = 0;
    let mut voided = 0;
    let mut still_voided = 0;
    for (slug, rows) in &grouped {
        let (_, mut kernel) = books.entity_kernel(slug)?;
        let revision = kernel.revision()?;
        let report = import_resolved_rows(
            &mut kernel,
            &ResolvedImport {
                feed_id: &feed_id,
                feed_name: &feed_name,
                expected_revision: revision,
                rows,
                void_missing: complete_snapshot,
            },
        )?;
        inserted += report.inserted;
        revised += report.revised;
        unchanged += report.unchanged;
        voided += report.voided;
        still_voided += report.still_voided;
    }
    Ok(HintImport {
        data_rows,
        inserted,
        revised,
        unchanged,
        voided,
        still_voided,
        worklist: worklist(books, &feed_id)?,
    })
}

/// Worklist counts for every entity, with `hint_feed_id` left out when set.
pub fn worklist(books: &Books, hint_feed_id: &str) -> Result<WorklistCounts, AppError> {
    let mut total = WorklistCounts {
        unreviewed: 0,
        interpreted: 0,
        reconciled: 0,
    };
    let ids = vec![hint_feed_id.to_string()];
    for entity in books.registry()?.list()? {
        let (_, kernel) = books.entity_kernel(&entity.slug)?;
        let counts = worklist_counts(&kernel, &ids)?;
        total.unreviewed += counts.unreviewed;
        total.interpreted += counts.interpreted;
        total.reconciled += counts.reconciled;
    }
    Ok(total)
}

fn bind(books: &Books, parsed: &[ParsedMonarchRow]) -> Result<Vec<Bound>, AppError> {
    let config = books.config()?;
    let hints = config
        .as_ref()
        .map(|config| config.hint_account.as_slice())
        .unwrap_or(&[]);
    let mut unmapped = Vec::new();
    let mut bound = Vec::with_capacity(parsed.len());
    for row in parsed {
        match find_hint(row, hints) {
            Some(hint) => {
                let entity = hint.entity.clone().unwrap_or_default();
                let payroll = hint.payroll;
                let financial_account_id = if payroll {
                    String::new()
                } else {
                    hint.financial_account_id.clone().unwrap_or_default()
                };
                bound.push(Bound {
                    entity,
                    last4: hint.last4.clone(),
                    payroll,
                    row: ResolvedRow {
                        payroll,
                        financial_account_id,
                        observation: row.observation.clone(),
                    },
                });
            }
            None => unmapped.push(row.line),
        }
    }
    if !unmapped.is_empty() {
        return Err(monarch_adapter::ImportError::unmapped(unmapped).into());
    }
    Ok(bound)
}

fn find_hint<'a>(row: &ParsedMonarchRow, hints: &'a [HintAccount]) -> Option<&'a HintAccount> {
    if let Some(last4) = &row.last4 {
        return hints
            .iter()
            .find(|hint| !hint.payroll && hint.last4.as_deref() == Some(last4.as_str()));
    }
    let name = row.account_name.trim();
    hints.iter().find(|hint| {
        hint.payroll
            && hint
                .name
                .as_deref()
                .is_some_and(|configured| configured.trim() == name)
    })
}

fn confirm_accounts(books: &Books, bound: &[Bound]) -> Result<(), AppError> {
    let mut seen = BTreeMap::<(String, String), u32>::new();
    for item in bound {
        if item.entity.is_empty() {
            return Err(AppError::new(
                "account",
                "row column=Account: map this account to an existing financial account or create one",
            ));
        }
        if item.payroll {
            // The entity must exist. Opening it is the check; the payroll
            // cross-check account is created on import.
            drop(books.entity_kernel(&item.entity)?);
            continue;
        }
        let line = seen
            .entry((item.entity.clone(), item.row.financial_account_id.clone()))
            .or_insert(0);
        if *line == 0 {
            *line = 1;
            let (_, kernel) = books.entity_kernel(&item.entity)?;
            let account = kernel
                .financial_account(&item.row.financial_account_id)?
                .filter(|account| account.currency == "USD");
            if account.is_none() {
                return Err(AppError::new(
                    "account",
                    "map this account to an existing financial account or create one",
                ));
            }
        }
    }
    Ok(())
}

fn summarize(bound: &[Bound]) -> Vec<HintPreviewAccount> {
    let mut grouped: BTreeMap<(String, String, bool), u32> = BTreeMap::new();
    for item in bound {
        let key = (
            item.entity.clone(),
            item.last4.clone().unwrap_or_default(),
            item.payroll,
        );
        *grouped.entry(key).or_insert(0) += 1;
    }
    grouped
        .into_iter()
        .map(|((entity, last4, payroll), rows)| HintPreviewAccount {
            last4: (!last4.is_empty()).then_some(last4),
            entity,
            payroll,
            rows,
        })
        .collect()
}
