//! Monarch CSV feed (U23).
//!
//! Translates a Monarch export into observation rows and writes them through
//! the observation import context. The kernel learns no Monarch column. With
//! a feed id, identity is that id plus the financial account. The raw-text
//! hash only detects change: the same hash is a no-op, and a different hash
//! appends a revision while the first snapshot stays. `Date` is both the
//! occurred date and the posted date. `Reviewed` is the status word
//! `Reviewed` or blank (`true` and `false` are aliases). `Pending` is an
//! attribute. Neither is a reconciliation and neither skips the row.
//! Category is a hint in the payload. This feed creates no ledger accounts
//! and no financial accounts, and it does not post kernel events. A
//! configured name with no last 4 is stored as a payroll cross-check
//! observation and is not posted.
//!
//! An ordinary upload only adds and updates; it never voids. A caller that
//! knows the file is a complete snapshot opts in with `void_missing`. Then a
//! pull voids an observation only when it, for the same account, covers at
//! least seven days on either side of the observation's date and the id is
//! absent. Payroll rows share one cross-check account. Absence uses the
//! Monarch account name in the payload, so a pull of one payroll account does
//! not void another. The void is the import-context tombstone (commit kind
//! `import`, no kernel reversal). A voided identity that reappears stays
//! voided (ADR 0012, U42 is the explicit restore); the report counts it in
//! `still_voided`.
//!
//! The kernel must be opened with the observation-import participant.

mod csv;
mod dates;
mod error;
mod identity;
mod row;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use accounting_kernel::v2::{
    Code, Error as KernelError, ImportBatch, Kernel, NewFeed, ObservationInput,
};

pub use dates::Coverage;
pub use error::{ImportError, RowFault, COLUMNS};
pub use identity::{FeedIdStrategy, FeedIdentity, IdLessStrategy, IdentityError, IdentityStrategy};

pub const IMPORTER_ID: &str = "monarch_csv";
pub const IMPORTER_VERSION: &str = "1";

/// One import of a Monarch export. Financial accounts must already exist.
pub struct ImportRequest<'a> {
    pub csv: &'a str,
    pub feed_id: &'a str,
    pub feed_name: &'a str,
    pub expected_revision: i64,
    /// Monarch account name, with no last 4, that binds to the payroll
    /// cross-check role. `None` leaves a name-only account unmapped.
    pub payroll_cross_check_name: Option<&'a str>,
    /// Treat the file as a complete snapshot: void stored rows of the same
    /// accounts that are absent from it and sit inside its coverage. Off by
    /// default; a partial or filtered export must never void anything.
    pub void_missing: bool,
}

/// A financial-movement observation already bound to one account.
#[derive(Clone)]
pub struct FinancialObservation {
    pub external_id: String,
    pub occurred_date: String,
    pub posted_date: Option<String>,
    pub direction: String,
    pub amount_minor: i64,
    pub description: String,
    pub row_hash: String,
    pub payload_json: String,
}

/// App-layer entry. Every observation is for `financial_account_id`.
/// `coverage` is the pull's date span for that account. `None`, and an empty
/// list, void nothing.
pub struct AddObservations<'a> {
    pub financial_account_id: &'a str,
    pub feed_id: &'a str,
    pub feed_name: &'a str,
    pub expected_revision: i64,
    pub strategy: &'a dyn IdentityStrategy,
    pub observations: &'a [FinancialObservation],
    pub coverage: Option<Coverage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub feed_id: String,
    pub data_rows: u32,
    pub inserted: u32,
    pub revised: u32,
    pub unchanged: u32,
    pub voided: u32,
    /// Rows in this import whose identity was voided earlier. They stay
    /// voided (ADR 0012); the owner has to know.
    pub still_voided: u32,
    pub observation_ids: Vec<String>,
    pub noop: bool,
    pub seq: i64,
}

struct ResolvedAccount {
    id: String,
}

/// JSON path of the Monarch account name. The kernel compares this label and
/// does not learn the column.
const SOURCE_ACCOUNT_PATH: &str = "$.columns.Account";

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct ScopeKey {
    account_id: String,
    /// Empty for a financial account. The Monarch account name for payroll.
    source_account: String,
}

struct AccountScope {
    present: HashSet<String>,
    dates: Vec<String>,
    cross_check: bool,
}

/// One parsed Monarch data row, not yet bound to an account.
#[derive(Clone)]
pub struct ParsedMonarchRow {
    pub line: u32,
    pub external_id: String,
    pub last4: Option<String>,
    pub account_name: String,
    pub observation: FinancialObservation,
}

/// A row the application has bound to one financial account, or to payroll.
#[derive(Clone)]
pub struct ResolvedRow {
    pub payroll: bool,
    /// Financial account id when `payroll` is false. Ignored for a payroll row.
    pub financial_account_id: String,
    pub observation: FinancialObservation,
}

/// Import rows that are already bound. An empty slice writes nothing.
pub struct ResolvedImport<'a> {
    pub feed_id: &'a str,
    pub feed_name: &'a str,
    pub expected_revision: i64,
    pub rows: &'a [ResolvedRow],
    /// Void stored rows of the same accounts that are absent from `rows` and
    /// inside their coverage. Off for an ordinary upload, which only adds and
    /// updates.
    pub void_missing: bool,
}

/// What an import would do to rows already stored. Writes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoidPreview {
    /// Live rows a complete-snapshot import would void.
    pub would_void: u32,
    /// Rows in the import that were voided earlier and stay voided.
    pub still_voided: u32,
}

/// Parse a Monarch CSV into unbound rows. A fault names a row and a column.
pub fn parse_monarch_csv(csv: &str) -> Result<Vec<ParsedMonarchRow>, ImportError> {
    Ok(read_sources(csv)?
        .into_iter()
        .map(|source| {
            let line = source.line;
            let external_id = source.external_id.clone();
            let last4 = source.last4.clone();
            let account_name = source.account_name.clone();
            let observation = financial_observation(&source, false);
            ParsedMonarchRow {
                line,
                external_id,
                last4,
                account_name,
                observation,
            }
        })
        .collect())
}

/// Store rows the caller already bound. Payroll rows are marked in the payload
/// inside the commit. A financial account must exist and be USD. Nothing is
/// written when `rows` is empty or when a check fails before the commit.
pub fn import_resolved_rows(
    kernel: &mut Kernel,
    request: &ResolvedImport<'_>,
) -> Result<ImportReport, ImportError> {
    let data_rows = u32::try_from(request.rows.len()).unwrap_or(u32::MAX);
    if request.rows.is_empty() {
        return Ok(empty_report(
            request.feed_id,
            data_rows,
            request.expected_revision,
        ));
    }
    let mut seen: HashMap<String, HashSet<String>> = HashMap::new();
    for row in request.rows {
        let key = if row.payroll {
            "payroll".to_string()
        } else if row.financial_account_id.is_empty() {
            return Err(ImportError::kernel(KernelError::new(
                Code::UnknownTarget,
                &[],
                vec![],
            )));
        } else {
            let account = kernel
                .financial_account(&row.financial_account_id)
                .map_err(ImportError::kernel)?
                .ok_or_else(|| {
                    ImportError::kernel(KernelError::new(Code::UnknownTarget, &[], vec![]))
                })?;
            if account.currency != "USD" {
                return Err(ImportError::kernel(KernelError::new(
                    Code::CurrencyMismatch,
                    &[],
                    vec![],
                )));
            }
            row.financial_account_id.clone()
        };
        if !seen
            .entry(key)
            .or_default()
            .insert(row.observation.external_id.clone())
        {
            return Err(ImportError::rows(vec![RowFault {
                row: 0,
                column: "Id",
            }]));
        }
    }

    let strategy = FeedIdStrategy;
    let mut rows = Vec::with_capacity(request.rows.len());
    let mut payroll_rows = Vec::new();
    for row in request.rows {
        if row.payroll {
            payroll_rows.push(row);
            continue;
        }
        let identity = strategy
            .identify(&row.observation.external_id, &row.financial_account_id)
            .map_err(ImportError::Identity)?;
        rows.push(observation_input(identity, "USD", &row.observation, None));
    }
    let scopes = scopes_for(kernel, request.rows)?;
    let still_voided = still_voided_count(kernel, request.feed_id, &scopes)?;
    let voids = if request.void_missing {
        absent_ids(kernel, request.feed_id, &scopes)?
    } else {
        Vec::new()
    };
    let mut tx = kernel
        .begin_transaction(Some(request.expected_revision))
        .map_err(ImportError::kernel)?;
    if !payroll_rows.is_empty() {
        let account_id = tx
            .ensure_cross_check_account("payroll")
            .map_err(ImportError::kernel)?;
        for row in payroll_rows {
            let identity = strategy
                .identify(&row.observation.external_id, &account_id)
                .map_err(ImportError::Identity)?;
            let mut observation = row.observation.clone();
            observation.payload_json = row::mark_payroll(&observation.payload_json);
            rows.push(observation_input(
                identity,
                "USD",
                &observation,
                Some(account_id.clone()),
            ));
        }
    }
    tx.ensure_feed(NewFeed {
        id: Some(request.feed_id.to_string()),
        kind: "monarch_csv".to_string(),
        name: request.feed_name.to_string(),
    })
    .map_err(ImportError::kernel)?;
    let imported = tx
        .import_observations(ImportBatch {
            feed_id: request.feed_id.to_string(),
            importer_id: IMPORTER_ID.to_string(),
            importer_version: IMPORTER_VERSION.to_string(),
            document_id: None,
            rows,
        })
        .map_err(ImportError::kernel)?;
    for id in &voids {
        tx.void_observation(id, "other")
            .map_err(ImportError::kernel)?;
    }
    let sealed = tx.commit().map_err(ImportError::kernel)?;
    Ok(finish(
        request.feed_id,
        &sealed,
        data_rows,
        &imported,
        voids.len(),
        still_voided,
    ))
}

/// What `import_resolved_rows` would void, and what already-voided rows it
/// would leave voided. Reads only.
pub fn preview_void(
    kernel: &Kernel,
    request: &ResolvedImport<'_>,
) -> Result<VoidPreview, ImportError> {
    let scopes = scopes_for(kernel, request.rows)?;
    let would_void = if request.void_missing {
        absent_ids(kernel, request.feed_id, &scopes)?.len()
    } else {
        0
    };
    Ok(VoidPreview {
        would_void: u32::try_from(would_void).unwrap_or(u32::MAX),
        still_voided: still_voided_count(kernel, request.feed_id, &scopes)?,
    })
}

/// Import `request.csv`. A parse fault or an account that is not exactly one
/// usable account writes nothing.
pub fn import_monarch_csv(
    kernel: &mut Kernel,
    request: &ImportRequest<'_>,
) -> Result<ImportReport, ImportError> {
    let sources = read_sources(request.csv)?;
    let data_rows = u32::try_from(sources.len()).unwrap_or(u32::MAX);
    if sources.is_empty() {
        return Ok(empty_report(
            request.feed_id,
            data_rows,
            request.expected_revision,
        ));
    }
    let resolved = resolve_accounts(kernel, request, &sources)?;
    let mut financial = Vec::new();
    let mut payroll = Vec::new();
    for source in &sources {
        let observation = financial_observation(source, false);
        let Some(last4) = &source.last4 else {
            payroll.push(ResolvedRow {
                payroll: true,
                financial_account_id: String::new(),
                observation,
            });
            continue;
        };
        let Some(account) = resolved.get(last4) else {
            return Err(ImportError::unmapped(vec![source.line]));
        };
        financial.push(ResolvedRow {
            payroll: false,
            financial_account_id: account.id.clone(),
            observation,
        });
    }
    financial.append(&mut payroll);
    import_resolved_rows(
        kernel,
        &ResolvedImport {
            feed_id: request.feed_id,
            feed_name: request.feed_name,
            expected_revision: request.expected_revision,
            rows: &financial,
            void_missing: request.void_missing,
        },
    )
}

/// Store observations that are already bound to one financial account.
pub fn add_observations(
    kernel: &mut Kernel,
    request: &AddObservations<'_>,
) -> Result<ImportReport, ImportError> {
    let data_rows = u32::try_from(request.observations.len()).unwrap_or(u32::MAX);
    if request.observations.is_empty() {
        return Ok(empty_report(
            request.feed_id,
            data_rows,
            request.expected_revision,
        ));
    }
    let account = kernel
        .financial_account(request.financial_account_id)
        .map_err(ImportError::kernel)?
        .ok_or_else(|| ImportError::kernel(KernelError::new(Code::UnknownTarget, &[], vec![])))?;
    let mut seen = HashSet::new();
    let mut rows = Vec::with_capacity(request.observations.len());
    let mut present = HashSet::new();
    for observation in request.observations {
        let identity = request
            .strategy
            .identify(&observation.external_id, request.financial_account_id)
            .map_err(ImportError::Identity)?;
        if !seen.insert(identity.external_id.clone()) {
            return Err(ImportError::rows(vec![RowFault {
                row: 0,
                column: "Id",
            }]));
        }
        present.insert(identity.external_id.clone());
        rows.push(observation_input(
            identity,
            &account.currency,
            observation,
            None,
        ));
    }
    let voids = if let Some(coverage) = &request.coverage {
        let live = kernel
            .live_observations_for_account(request.feed_id, request.financial_account_id)
            .map_err(ImportError::kernel)?;
        live.into_iter()
            .filter(|obs| {
                !present.contains(&obs.external_id) && dates::covers(coverage, &obs.occurred_date)
            })
            .map(|obs| obs.id)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let still_voided = kernel
        .voided_external_ids(request.feed_id, request.financial_account_id)
        .map_err(ImportError::kernel)?
        .iter()
        .filter(|id| present.contains(*id))
        .count();
    let mut tx = kernel
        .begin_transaction(Some(request.expected_revision))
        .map_err(ImportError::kernel)?;
    tx.ensure_feed(NewFeed {
        id: Some(request.feed_id.to_string()),
        kind: "monarch_csv".to_string(),
        name: request.feed_name.to_string(),
    })
    .map_err(ImportError::kernel)?;
    let imported = tx
        .import_observations(ImportBatch {
            feed_id: request.feed_id.to_string(),
            importer_id: IMPORTER_ID.to_string(),
            importer_version: IMPORTER_VERSION.to_string(),
            document_id: None,
            rows,
        })
        .map_err(ImportError::kernel)?;
    for id in &voids {
        tx.void_observation(id, "other")
            .map_err(ImportError::kernel)?;
    }
    let sealed = tx.commit().map_err(ImportError::kernel)?;
    Ok(finish(
        request.feed_id,
        &sealed,
        data_rows,
        &imported,
        voids.len(),
        u32::try_from(still_voided).unwrap_or(u32::MAX),
    ))
}

/// Per-account scope of the rows: which ids are present and their dates.
/// Payroll rows join the existing payroll cross-check account, if any.
fn scopes_for(
    kernel: &Kernel,
    resolved: &[ResolvedRow],
) -> Result<BTreeMap<ScopeKey, AccountScope>, ImportError> {
    let strategy = FeedIdStrategy;
    let mut scopes: BTreeMap<ScopeKey, AccountScope> = BTreeMap::new();
    let mut payroll_rows = Vec::new();
    for row in resolved {
        if row.payroll {
            payroll_rows.push(row);
            continue;
        }
        let identity = strategy
            .identify(&row.observation.external_id, &row.financial_account_id)
            .map_err(ImportError::Identity)?;
        push_scope(
            &mut scopes,
            &identity,
            &row.observation.occurred_date,
            false,
            None,
        );
    }
    if payroll_rows.is_empty() {
        return Ok(scopes);
    }
    let existing = kernel
        .cross_check_account_id("payroll")
        .map_err(ImportError::kernel)?;
    if let Some(account_id) = &existing {
        for row in payroll_rows {
            // A row with no account name must not join another payroll
            // account's window. Parser rows always carry the column.
            let Some(source) = row::source_account(&row.observation.payload_json) else {
                continue;
            };
            let identity = strategy
                .identify(&row.observation.external_id, account_id)
                .map_err(ImportError::Identity)?;
            push_scope(
                &mut scopes,
                &identity,
                &row.observation.occurred_date,
                true,
                Some(source.as_str()),
            );
        }
    }
    Ok(scopes)
}

fn still_voided_count(
    kernel: &Kernel,
    feed_id: &str,
    scopes: &BTreeMap<ScopeKey, AccountScope>,
) -> Result<u32, ImportError> {
    let mut count = 0usize;
    for (key, scope) in scopes {
        count += kernel
            .voided_external_ids(feed_id, &key.account_id)
            .map_err(ImportError::kernel)?
            .iter()
            .filter(|id| scope.present.contains(*id))
            .count();
    }
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

fn push_scope(
    scopes: &mut BTreeMap<ScopeKey, AccountScope>,
    identity: &FeedIdentity,
    occurred_date: &str,
    cross_check: bool,
    source_account: Option<&str>,
) {
    let key = ScopeKey {
        account_id: identity.financial_account_id.clone(),
        source_account: source_account.unwrap_or("").to_string(),
    };
    let scope = scopes.entry(key).or_insert_with(|| AccountScope {
        present: HashSet::new(),
        dates: Vec::new(),
        cross_check,
    });
    scope.present.insert(identity.external_id.clone());
    scope.dates.push(occurred_date.to_string());
}

fn financial_observation(source: &row::SourceRow, payroll: bool) -> FinancialObservation {
    let payload_json = if payroll {
        row::mark_payroll(&source.payload_json)
    } else {
        source.payload_json.clone()
    };
    FinancialObservation {
        external_id: source.external_id.clone(),
        occurred_date: source.occurred_date.clone(),
        posted_date: Some(source.occurred_date.clone()),
        direction: source.direction.to_string(),
        amount_minor: source.amount_minor,
        description: source.description.clone(),
        row_hash: source.row_hash.clone(),
        payload_json,
    }
}

fn observation_input(
    identity: FeedIdentity,
    currency: &str,
    observation: &FinancialObservation,
    cross_check_account_id: Option<String>,
) -> ObservationInput {
    ObservationInput {
        id: None,
        external_id: identity.external_id,
        financial_account_id: if cross_check_account_id.is_some() {
            String::new()
        } else {
            identity.financial_account_id
        },
        cross_check_account_id,
        occurred_date: observation.occurred_date.clone(),
        posted_date: observation.posted_date.clone(),
        direction: observation.direction.clone(),
        amount_minor: observation.amount_minor,
        currency: currency.to_string(),
        description: observation.description.clone(),
        row_hash: observation.row_hash.clone(),
        payload_json: observation.payload_json.clone(),
        corroborates_id: None,
    }
}

fn absent_ids(
    kernel: &Kernel,
    feed_id: &str,
    scopes: &BTreeMap<ScopeKey, AccountScope>,
) -> Result<Vec<String>, ImportError> {
    let mut voids = Vec::new();
    for (key, scope) in scopes {
        let Some(coverage) = dates::span(scope.dates.iter().map(String::as_str)) else {
            continue;
        };
        let live = if scope.cross_check {
            kernel.live_observations_for_cross_check_label(
                feed_id,
                &key.account_id,
                SOURCE_ACCOUNT_PATH,
                &key.source_account,
            )
        } else {
            kernel.live_observations_for_account(feed_id, &key.account_id)
        }
        .map_err(ImportError::kernel)?;
        for obs in live {
            if scope.present.contains(&obs.external_id) {
                continue;
            }
            if dates::covers(&coverage, &obs.occurred_date) {
                voids.push(obs.id);
            }
        }
    }
    Ok(voids)
}

fn empty_report(feed_id: &str, data_rows: u32, seq: i64) -> ImportReport {
    ImportReport {
        feed_id: feed_id.to_string(),
        data_rows,
        inserted: 0,
        revised: 0,
        unchanged: 0,
        voided: 0,
        still_voided: 0,
        observation_ids: Vec::new(),
        noop: true,
        seq,
    }
}

fn finish(
    feed_id: &str,
    sealed: &accounting_kernel::v2::CommitResult,
    data_rows: u32,
    imported: &accounting_kernel::v2::ImportOutcome,
    voided: usize,
    still_voided: u32,
) -> ImportReport {
    let unchanged = u32::try_from(imported.observation_ids.len())
        .unwrap_or(u32::MAX)
        .saturating_sub(imported.inserted)
        .saturating_sub(imported.revised);
    ImportReport {
        feed_id: feed_id.to_string(),
        data_rows,
        inserted: imported.inserted,
        revised: imported.revised,
        unchanged,
        voided: u32::try_from(voided).unwrap_or(u32::MAX),
        still_voided,
        observation_ids: imported.observation_ids.clone(),
        noop: sealed.noop,
        seq: sealed.seq,
    }
}

fn read_sources(csv: &str) -> Result<Vec<row::SourceRow>, ImportError> {
    let records = csv::parse_records(csv)?;
    let mut header = None;
    let mut data = Vec::new();
    for record in records {
        let comment = record.fields.len() == 1 && record.fields[0].starts_with('#');
        if header.is_none() && comment {
            continue;
        }
        if header.is_none() {
            header = Some(record);
            continue;
        }
        data.push(record);
    }
    let Some(header) = header else {
        return Err(ImportError::rows(vec![RowFault {
            row: 1,
            column: "Date",
        }]));
    };
    if header.fields.len() != COLUMNS.len()
        || header
            .fields
            .iter()
            .zip(COLUMNS)
            .any(|(field, column)| field != column)
    {
        let mut faults = Vec::new();
        for (index, column) in COLUMNS.iter().enumerate() {
            if header.fields.get(index).map(String::as_str) != Some(*column) {
                faults.push(RowFault {
                    row: header.line,
                    column,
                });
            }
        }
        if faults.is_empty() {
            faults.push(RowFault {
                row: header.line,
                column: "Id",
            });
        }
        return Err(ImportError::rows(faults));
    }
    let mut faults = Vec::new();
    let mut sources = Vec::new();
    for record in data {
        match row::interpret(record.line, &record.fields) {
            Ok(source) => sources.push(source),
            Err(row_faults) => faults.extend(row_faults),
        }
    }
    let mut seen = HashSet::new();
    for source in &sources {
        if !seen.insert((account_key(source), source.external_id.clone())) {
            faults.push(RowFault {
                row: source.line,
                column: "Id",
            });
        }
    }
    if !faults.is_empty() {
        faults.sort_by_key(|fault| (fault.row, fault.column));
        faults.dedup();
        return Err(ImportError::rows(faults));
    }
    Ok(sources)
}

fn account_key(source: &row::SourceRow) -> String {
    match &source.last4 {
        Some(last4) => format!("4:{last4}"),
        None => format!("n:{}", source.account_name),
    }
}

fn payroll_name(request: &ImportRequest<'_>, source: &row::SourceRow) -> bool {
    source.last4.is_none()
        && request
            .payroll_cross_check_name
            .is_some_and(|name| source.account_name == name.trim())
}

fn resolve_accounts(
    kernel: &Kernel,
    request: &ImportRequest<'_>,
    sources: &[row::SourceRow],
) -> Result<HashMap<String, ResolvedAccount>, ImportError> {
    let mut resolved = HashMap::new();
    let mut unmapped = Vec::new();
    let mut last4s = BTreeSet::new();
    for source in sources {
        if let Some(last4) = &source.last4 {
            last4s.insert(last4.clone());
        } else if !payroll_name(request, source) {
            unmapped.push(source.line);
        }
    }
    for last4 in last4s {
        let found = kernel
            .financial_accounts_with_last4(&last4)
            .map_err(ImportError::kernel)?;
        if found.len() != 1 || found[0].currency != "USD" {
            for source in sources
                .iter()
                .filter(|source| source.last4.as_deref() == Some(last4.as_str()))
            {
                unmapped.push(source.line);
            }
            continue;
        }
        resolved.insert(
            last4,
            ResolvedAccount {
                id: found[0].id.clone(),
            },
        );
    }
    if !unmapped.is_empty() {
        unmapped.sort_unstable();
        unmapped.dedup();
        return Err(ImportError::unmapped(unmapped));
    }
    Ok(resolved)
}
