//! Monarch CSV as a hint feed.
//!
//! Rows are observations of the hint feed named in `accounts.toml`. They are
//! stored, revised and voided like any other observation, and they are not
//! posted. Worklist counts skip that feed. A mapping is a last 4 on a
//! financial account, or a payroll name with no last 4. An explicit mapping
//! (monarch_account) names the full Monarch account and wins over the last 4,
//! so two Monarch accounts that share a last 4 can each map to their own ya
//! account ([resolve_hint_accounts]). Errors name a row and a column, or an
//! ambiguous Monarch account by name and last 4, never a merchant, amount or
//! description.

use std::collections::BTreeMap;

use accounting_kernel::v2::{worklist_counts, WorklistCounts};
use monarch_adapter::{
    import_resolved_rows, parse_monarch_csv, preview_void, ParsedMonarchRow, ResolvedImport,
    ResolvedRow,
};
use statement_adapter::{
    append_hint_account, ensure_hint_feed, monarch_account_key, new_id, HintAccount, ImportConfig,
};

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
    /// The Monarch account name of an explicit mapping; None for a last-4 or payroll row.
    pub monarch_account: Option<String>,
    pub entity: String,
    pub payroll: bool,
    pub rows: u32,
}

struct Bound {
    entity: String,
    last4: Option<String>,
    monarch_account: Option<String>,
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
                ..HintAccount::default()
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
                ..HintAccount::default()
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

/// How a non-payroll mapping row reads on a page: the last 4, or the full
/// Monarch account name of an explicit row.
pub fn mapping_label(row: &HintAccount) -> String {
    let last4 = row.last4.as_deref().unwrap_or("");
    match &row.monarch_account {
        Some(name) => format!("Monarch account \"{name}\" (last 4 {last4})"),
        None => format!("Last 4 {last4}"),
    }
}

/// A Monarch account as one CSV names it: the Account column and its last 4.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonarchAccountRef {
    pub account_name: String,
    pub last4: Option<String>,
}

/// How one Monarch account resolved to a hint mapping (an index into the
/// configured hint rows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintResolution {
    /// A row whose monarch_account names this account.
    Explicit(usize),
    /// The only row for this last 4, and the only Monarch account in the file with it.
    Last4(usize),
    /// A payroll row with this name (an account with no last 4).
    Payroll(usize),
    Unmapped,
}

/// A Monarch account whose last 4 cannot pick one ya account. Name and last 4 only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmbiguousHintAccount {
    pub account_name: String,
    pub last4: String,
}

impl AmbiguousHintAccount {
    pub fn to_error(&self) -> AppError {
        AppError::new(
            "ambiguous_hint_account",
            format!(
                "Monarch account \"{}\" (last 4 {}) shares its last 4 with another account, so the last 4 cannot pick one. Map it by its full name: add monarch_account = \"{}\" to its [[hint_account]] row in local-data/accounts.toml (see accounts.example.toml), then import again. Nothing was imported.",
                self.account_name, self.last4, self.account_name
            ),
        )
    }
}

/// Resolve each Monarch account (one entry per account, in the order given).
/// Pure. Order: an explicit row (monarch_account equals the Account name,
/// case and spacing ignored) first; then the last 4, only when exactly one
/// row without monarch_account has it, no explicit row shares it, and no
/// other unresolved account in the file has it; otherwise a refusal naming the
/// account by name and last 4. An account with no last 4 resolves only to a
/// payroll row with its name.
pub fn resolve_hint_accounts(
    accounts: &[MonarchAccountRef],
    hints: &[HintAccount],
) -> Result<Vec<HintResolution>, AmbiguousHintAccount> {
    let explicit = |name: &str| {
        let key = monarch_account_key(name);
        hints.iter().position(|hint| {
            !hint.payroll
                && hint
                    .monarch_account
                    .as_deref()
                    .is_some_and(|configured| monarch_account_key(configured) == key)
        })
    };
    // Distinct unresolved account names per last 4, to see a shared last 4.
    let mut sharing: BTreeMap<&str, std::collections::BTreeSet<String>> = BTreeMap::new();
    for account in accounts {
        if let (Some(last4), None) = (&account.last4, explicit(&account.account_name)) {
            sharing
                .entry(last4.as_str())
                .or_default()
                .insert(monarch_account_key(&account.account_name));
        }
    }
    let mut out = Vec::with_capacity(accounts.len());
    let mut refused: Option<AmbiguousHintAccount> = None;
    for account in accounts {
        if let Some(index) = explicit(&account.account_name) {
            out.push(HintResolution::Explicit(index));
            continue;
        }
        let Some(last4) = account.last4.as_deref() else {
            let name = account.account_name.trim();
            out.push(
                hints
                    .iter()
                    .position(|hint| {
                        hint.payroll
                            && hint
                                .name
                                .as_deref()
                                .is_some_and(|configured| configured.trim() == name)
                    })
                    .map_or(HintResolution::Unmapped, HintResolution::Payroll),
            );
            continue;
        };
        let with_last4 = |explicit_rows: bool| {
            hints
                .iter()
                .enumerate()
                .filter(move |(_, hint)| {
                    !hint.payroll
                        && hint.last4.as_deref() == Some(last4)
                        && hint.monarch_account.is_some() == explicit_rows
                })
                .map(|(index, _)| index)
        };
        let plain: Vec<usize> = with_last4(false).collect();
        let shared_in_file = sharing.get(last4).is_some_and(|names| names.len() > 1);
        let shared_in_config = with_last4(true).next().is_some() || plain.len() > 1;
        if shared_in_file || shared_in_config {
            let candidate = AmbiguousHintAccount {
                account_name: account.account_name.trim().to_string(),
                last4: last4.to_string(),
            };
            // Report the first ambiguous account by name, for a stable message.
            if refused
                .as_ref()
                .is_none_or(|seen| candidate.account_name < seen.account_name)
            {
                refused = Some(candidate);
            }
            out.push(HintResolution::Unmapped);
            continue;
        }
        out.push(match plain.as_slice() {
            [only] => HintResolution::Last4(*only),
            _ => HintResolution::Unmapped,
        });
    }
    match refused {
        Some(ambiguous) => Err(ambiguous),
        None => Ok(out),
    }
}

fn bind(books: &Books, parsed: &[ParsedMonarchRow]) -> Result<Vec<Bound>, AppError> {
    let config = books.config()?;
    let hints = config
        .as_ref()
        .map(|config| config.hint_account.as_slice())
        .unwrap_or(&[]);
    let mut accounts: Vec<MonarchAccountRef> = Vec::new();
    let mut account_of: Vec<usize> = Vec::with_capacity(parsed.len());
    for row in parsed {
        let key = monarch_account_key(&row.account_name);
        let at = match accounts.iter().position(|account| {
            monarch_account_key(&account.account_name) == key && account.last4 == row.last4
        }) {
            Some(at) => at,
            None => {
                accounts.push(MonarchAccountRef {
                    account_name: row.account_name.clone(),
                    last4: row.last4.clone(),
                });
                accounts.len() - 1
            }
        };
        account_of.push(at);
    }
    let resolved = resolve_hint_accounts(&accounts, hints).map_err(|err| err.to_error())?;
    let mut unmapped = Vec::new();
    let mut bound = Vec::with_capacity(parsed.len());
    for (row, at) in parsed.iter().zip(account_of) {
        let hint = match resolved[at] {
            HintResolution::Explicit(index)
            | HintResolution::Last4(index)
            | HintResolution::Payroll(index) => &hints[index],
            HintResolution::Unmapped => {
                unmapped.push(row.line);
                continue;
            }
        };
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
            monarch_account: hint.monarch_account.clone(),
            payroll,
            row: ResolvedRow {
                payroll,
                financial_account_id,
                observation: row.observation.clone(),
            },
        });
    }
    if !unmapped.is_empty() {
        return Err(monarch_adapter::ImportError::unmapped(unmapped).into());
    }
    Ok(bound)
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
    type Key = (String, String, Option<String>, bool);
    let mut grouped: BTreeMap<Key, u32> = BTreeMap::new();
    for item in bound {
        let key = (
            item.entity.clone(),
            item.last4.clone().unwrap_or_default(),
            item.monarch_account.clone(),
            item.payroll,
        );
        *grouped.entry(key).or_insert(0) += 1;
    }
    grouped
        .into_iter()
        .map(
            |((entity, last4, monarch_account, payroll), rows)| HintPreviewAccount {
                last4: (!last4.is_empty()).then_some(last4),
                monarch_account,
                entity,
                payroll,
                rows,
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(last4: &str, id: &str, monarch: Option<&str>) -> HintAccount {
        HintAccount {
            last4: Some(last4.into()),
            financial_account_id: Some(id.into()),
            entity: Some("household".into()),
            monarch_account: monarch.map(str::to_string),
            ..HintAccount::default()
        }
    }

    fn named(name: &str, last4: Option<&str>) -> MonarchAccountRef {
        MonarchAccountRef {
            account_name: name.into(),
            last4: last4.map(str::to_string),
        }
    }

    #[test]
    fn explicit_mapping_resolves_a_shared_last_4() {
        let hints = [
            card("5582", "CARD1", Some("Cinder Visa (...5582)")),
            card("5582", "CARD2", Some("Ember Rewards (...5582)")),
        ];
        let accounts = [
            named("Ember Rewards (...5582)", Some("5582")),
            named("  cinder visa (...5582)", Some("5582")),
        ];
        assert_eq!(
            resolve_hint_accounts(&accounts, &hints),
            Ok(vec![
                HintResolution::Explicit(1),
                HintResolution::Explicit(0)
            ])
        );
    }

    #[test]
    fn a_unique_last_4_is_the_fallback() {
        let hints = [
            card("2210", "CHK", None),
            card("5582", "CARD1", Some("Cinder Visa (...5582)")),
            HintAccount {
                name: Some("Payroll Tracking".into()),
                payroll: true,
                entity: Some("household".into()),
                ..HintAccount::default()
            },
        ];
        let accounts = [
            named("Pebble Checking (...2210)", Some("2210")),
            named("Cinder Visa (...5582)", Some("5582")),
            named("Payroll Tracking", None),
            named("Unknown (...9999)", Some("9999")),
        ];
        assert_eq!(
            resolve_hint_accounts(&accounts, &hints),
            Ok(vec![
                HintResolution::Last4(0),
                HintResolution::Explicit(1),
                HintResolution::Payroll(2),
                HintResolution::Unmapped,
            ])
        );
    }

    #[test]
    fn a_shared_last_4_without_a_mapping_is_refused_by_name_and_last_4() {
        // Two Monarch accounts in the file share a last 4 and one plain row has it.
        let hints = [card("5582", "CARD1", None)];
        let accounts = [
            named("Ember Rewards (...5582)", Some("5582")),
            named("Cinder Visa (...5582)", Some("5582")),
        ];
        let refused = resolve_hint_accounts(&accounts, &hints).unwrap_err();
        assert_eq!(
            refused,
            AmbiguousHintAccount {
                account_name: "Cinder Visa (...5582)".into(),
                last4: "5582".into(),
            }
        );
        let err = refused.to_error();
        assert_eq!(err.code, "ambiguous_hint_account");
        assert!(err.message.contains("Cinder Visa (...5582)"));
        assert!(err.message.contains("last 4 5582"));
        // One explicit row for another account with that last 4: the last 4 is
        // known to be shared, so an unmapped name is refused, not guessed.
        let hints = [
            card("5582", "CARD1", Some("Cinder Visa (...5582)")),
            card("5582", "CARD3", None),
        ];
        let accounts = [named("Ember Rewards (...5582)", Some("5582"))];
        assert_eq!(
            resolve_hint_accounts(&accounts, &hints)
                .unwrap_err()
                .account_name,
            "Ember Rewards (...5582)"
        );
    }

    #[test]
    fn mapping_label_names_an_explicit_row() {
        assert_eq!(mapping_label(&card("2210", "CHK", None)), "Last 4 2210");
        assert_eq!(
            mapping_label(&card("5582", "CARD1", Some("Cinder Visa (...5582)"))),
            "Monarch account \"Cinder Visa (...5582)\" (last 4 5582)"
        );
    }
}
