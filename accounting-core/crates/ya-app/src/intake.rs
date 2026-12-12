//! Statement intake for agents (`ya mcp`): allowlisted roots, file
//! discovery, a scan that does not change the books with per-section mapping and dedupe state,
//! section references, and routed import. The web UI and the MCP server
//! share [`crate::service::Books`], [`crate::accounts`] and
//! [`crate::routing`]; this module adds only what an agent needs on top.
//!
//! Nothing here returns or logs a description or an amount. Keys pass
//! through [`crate::accounts::display_key`] before they leave.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::{AccountIssue, CoverageGap};
use statement_adapter::{
    error_column, extract_statement_files, is_placeholder_key, preview_statement_sections,
    statement_sections, AccountBinding, ImportConfig, ImportPreview, ImportRequest,
    StatementSection, UnmappedHeading, UnsupportedDetail,
};

use crate::accounts::{create_account, suggested_kind, AccountForm, CreatedAccount};
use crate::error::AppError;
use crate::institutions::institution_for;
use crate::registry::RegisteredEntity;
use crate::routing::{
    account_home_problem, import_routed, locate_account, pass_through_sections, row_entity,
    stale_entity_note, AccountHome, KernelCache, RoutedFile,
};
use crate::service::{Books, Mapping};

/// Most files one scan or import walks. A larger folder is refused rather
/// than truncated, so the agent narrows the path instead.
pub const MAX_FILES: usize = 2000;
const MAX_DEPTH: usize = 12;

/// Why a path tool cannot run when the server has no import root.
pub const NO_ROOT: &str = "ya mcp has no import root, so it cannot read statement files. \
Add the folder you keep statements in: put --root <folder> in the server's args (repeat it for \
more folders) or set YA_IMPORT_ROOTS=<folder>[:<folder>...] in the server's env, then restart or \
reconnect the ya MCP server. Entity and account tools work without a root.";

/// Extensions recognised as statements that this build cannot import yet.
const UNSUPPORTED: &[&str] = &["qfx", "ofx", "qbo", "csv"];

/// The import roots as configured (`--root`, `YA_IMPORT_ROOTS`). They are
/// resolved on every check, so a folder that appears later (a drive that
/// gets mounted) works without a restart, and one that disappears stops
/// matching.
///
/// Mixed valid and missing roots: paths inside a root that exists work
/// normally, and scan and import results carry a `bad_root` warning per
/// missing root. A path that is not inside any existing root gets
/// `bad_root` (naming the missing roots) instead of `outside_root`, since it
/// may belong to the root that is missing. When no configured root exists,
/// every statement tool returns `bad_root`.
#[derive(Debug, Clone)]
pub struct Roots(Vec<PathBuf>);

/// Roots as they are right now: canonical existing directories, and the
/// configured paths that are not existing directories (as configured).
#[derive(Debug, Clone, Default)]
pub struct ResolvedRoots {
    pub valid: Vec<PathBuf>,
    pub missing: Vec<PathBuf>,
}

/// The `bad_root` message for one or more missing roots.
pub fn bad_root_message(missing: &[PathBuf]) -> String {
    let names: Vec<String> = missing
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    format!(
        "import root {} does not exist or is not a folder. Fix the path in the ya MCP server's \
--root args or YA_IMPORT_ROOTS env (or mount the drive it is on); the server re-checks roots on \
every call, so once the folder exists no restart is needed. Entity and account tools work meanwhile.",
        names.join(", ")
    )
}

impl Roots {
    pub fn new(paths: &[PathBuf]) -> Self {
        let mut out: Vec<PathBuf> = Vec::new();
        for path in paths {
            if !path.as_os_str().is_empty() && !out.contains(path) {
                out.push(path.clone());
            }
        }
        Self(out)
    }

    /// The roots as configured.
    pub fn configured(&self) -> &[PathBuf] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn resolve(&self) -> ResolvedRoots {
        let mut resolved = ResolvedRoots::default();
        for path in &self.0 {
            match path.canonicalize().ok().filter(|path| path.is_dir()) {
                Some(canonical) => {
                    if !resolved.valid.contains(&canonical) {
                        resolved.valid.push(canonical);
                    }
                }
                None => resolved.missing.push(path.clone()),
            }
        }
        resolved
    }

    /// The canonical path, when it exists and is inside an existing root.
    /// `..`, symlinks and relative paths are resolved before the check.
    pub fn check(&self, path: &Path) -> Result<PathBuf, AppError> {
        if self.0.is_empty() {
            return Err(AppError::new("no_root", NO_ROOT));
        }
        let roots = self.resolve();
        if roots.valid.is_empty() {
            return Err(AppError::new("bad_root", bad_root_message(&roots.missing)));
        }
        let Ok(canonical) = path.canonicalize() else {
            // A path under a missing root cannot exist yet: say why.
            let under: Vec<PathBuf> = roots
                .missing
                .iter()
                .filter(|root| path.starts_with(root))
                .cloned()
                .collect();
            if !under.is_empty() {
                return Err(AppError::new("bad_root", bad_root_message(&under)));
            }
            return Err(AppError::new(
                "path",
                "that path does not exist or cannot be read",
            ));
        };
        if roots.valid.iter().any(|root| canonical.starts_with(root)) {
            Ok(canonical)
        } else if !roots.missing.is_empty() {
            Err(AppError::new(
                "bad_root",
                format!(
                    "that path is not inside an import root that exists. {}",
                    bad_root_message(&roots.missing)
                ),
            ))
        } else {
            Err(AppError::new(
                "outside_root",
                "that path is outside the allowed import roots; refused",
            ))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    Pdf,
    Unsupported,
}

impl Format {
    pub fn of(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "json" => Some(Self::Json),
            "pdf" => Some(Self::Pdf),
            other if UNSUPPORTED.contains(&other) => Some(Self::Unsupported),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Pdf => "pdf",
            Self::Unsupported => "unsupported",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub path: PathBuf,
    pub format: Format,
}

#[derive(Debug, Clone, Default)]
pub struct Discovered {
    pub files: Vec<Candidate>,
    /// Files skipped because their extension is not a statement format.
    pub ignored: u32,
}

/// The statement files under `paths` (files or directories), each checked
/// against the roots. Hidden entries are skipped. A symlink is followed only
/// when its target is inside a root.
pub fn discover(roots: &Roots, paths: &[PathBuf], recursive: bool) -> Result<Discovered, AppError> {
    let mut found = Discovered::default();
    for path in paths {
        let canonical = roots.check(path)?;
        if canonical.is_dir() {
            walk(roots, &canonical, recursive, 0, &mut found)?;
        } else {
            match Format::of(&canonical) {
                Some(format) => push(&mut found, canonical, format)?,
                None => {
                    return Err(AppError::new(
                        "format",
                        "that file is not a PDF, JSON, QFX, OFX, QBO or CSV statement",
                    ))
                }
            }
        }
    }
    Ok(found)
}

fn push(found: &mut Discovered, path: PathBuf, format: Format) -> Result<(), AppError> {
    if found.files.iter().any(|file| file.path == path) {
        return Ok(());
    }
    if found.files.len() >= MAX_FILES {
        return Err(AppError::new(
            "too_many",
            format!("more than {MAX_FILES} statement files; pass a narrower folder"),
        ));
    }
    found.files.push(Candidate { path, format });
    Ok(())
}

fn walk(
    roots: &Roots,
    dir: &Path,
    recursive: bool,
    depth: usize,
    found: &mut Discovered,
) -> Result<(), AppError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|_| AppError::new("path", "a folder cannot be read"))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| !name.starts_with('.'))
        })
        .collect();
    entries.sort();
    for entry in entries {
        // Re-check every entry: a symlink inside a root may point outside it.
        let Ok(canonical) = roots.check(&entry) else {
            continue;
        };
        if canonical.is_dir() {
            if recursive && depth < MAX_DEPTH {
                walk(roots, &canonical, recursive, depth + 1, found)?;
            }
        } else if canonical.is_file() {
            match Format::of(&canonical) {
                Some(format) => push(found, canonical, format)?,
                None => found.ignored += 1,
            }
        }
    }
    Ok(())
}

/// Where a statement section's mapping row sends it.
#[derive(Debug, Clone)]
pub enum SectionTarget {
    Unmapped,
    /// More than one `[[account]]` row maps it.
    Ambiguous,
    /// The row names no entity and none can be inferred, or its entity or
    /// account is missing.
    Broken {
        column: String,
        message: String,
    },
    Mapped {
        entity: RegisteredEntity,
        financial_account_id: String,
        account_name: String,
        account_kind: String,
        tracking_mode: String,
    },
}

#[derive(Debug, Clone)]
pub enum ImportState {
    /// Not checked: the section is not mapped to one account.
    NotChecked,
    /// Importing would write rows or a closing.
    Ready(ImportPreview),
    /// Every row and the closing are already stored: a no-op.
    AlreadyImported(ImportPreview),
    /// The import would fail with this column (for example `account`).
    WouldFail { column: String, message: String },
}

#[derive(Debug, Clone)]
pub struct ScannedSection {
    pub index: usize,
    pub section: StatementSection,
    pub suggested_kind: &'static str,
    /// Public display name for the statement's bank slug, if known.
    pub institution: Option<&'static str>,
    /// No opening or closing balance printed: a pass-through ("via")
    /// service such as a payment courier. Not a financial account.
    pub pass_through: bool,
    pub target: SectionTarget,
    pub state: ImportState,
    /// Open account issues on the mapped account (ADR 0014).
    pub open_issues: Vec<AccountIssue>,
    /// The mapped account's coverage gaps this section's period overlaps:
    /// importing it fills or narrows them.
    pub fills_gaps: Vec<CoverageGap>,
    /// Set when the mapping row names a stale entity and the scan followed
    /// the account to the entity that holds it.
    pub mapping_note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ScannedFile {
    pub path: PathBuf,
    pub format: Format,
    pub error: Option<(String, String)>,
    /// Why the extractor refused the PDF, for an `unsupported` error.
    pub unsupported: Option<UnsupportedDetail>,
    /// Sections whose heading the extractor's map lacks (not importable),
    /// minus the ignored ones.
    pub unmapped_headings: Vec<UnmappedHeading>,
    /// Sections under a heading the owner ignored.
    pub ignored_headings: u32,
    pub sections: Vec<ScannedSection>,
}

/// An empty config for reading when `accounts.toml` does not exist yet, so
/// a scan writes no config.
fn reading_config(books: &Books) -> Result<(ImportConfig, bool), AppError> {
    Ok(match books.config()? {
        Some(config) => (config, true),
        None => (
            ImportConfig {
                feed_id: String::new(),
                feed_name: String::new(),
                bankstmt_cmd: None,
                bankstmt_debug: false,
                account: Vec::new(),
                hint_feed_id: None,
                hint_feed_name: None,
                hint_account: Vec::new(),
            },
            false,
        ),
    })
}

/// Canonical JSON, or the `(column, message)` that stopped the file, the
/// extractor's reason when it refused a PDF, and unmapped headings.
type Extracted = (
    Result<String, (String, String)>,
    Option<UnsupportedDetail>,
    Vec<UnmappedHeading>,
);

/// Canonical JSON for each candidate (PDFs go through the extractor, which
/// writes only under the data directory), in candidate order.
fn extract_all(
    books: &Books,
    config: &ImportConfig,
    files: &[Candidate],
    command: Option<&str>,
) -> Result<Vec<Extracted>, AppError> {
    let importable: Vec<PathBuf> = files
        .iter()
        .filter(|file| file.format != Format::Unsupported)
        .map(|file| file.path.clone())
        .collect();
    let mut extracted = if importable.is_empty() {
        Vec::new()
    } else {
        extract_statement_files(config, books.data_dir(), &importable, command)?
    }
    .into_iter();
    Ok(files
        .iter()
        .map(|file| {
            if file.format == Format::Unsupported {
                (
                    Err((
                        "unsupported_format".to_string(),
                        "QFX, OFX, QBO and CSV are not imported yet; use the PDF statement or bank-statement JSON".to_string(),
                    )),
                    None,
                    Vec::new(),
                )
            } else {
                extracted
                    .next()
                    .map(|file| (file.json, file.unsupported, file.unmapped_headings))
                    .unwrap_or_else(|| {
                        (
                            Err(("extractor".to_string(), "column=extractor".to_string())),
                            None,
                            Vec::new(),
                        )
                    })
            }
        })
        .collect())
}

/// Scan (does not change the books): per file and section, mapping and dedupe state. Writes no
/// entity database and no config. PDFs are copied into `<data>/inbox/` and
/// extracted into `<data>/extracted/`, as an import would.
pub fn scan(
    books: &Books,
    files: &[Candidate],
    command: Option<&str>,
) -> Result<Vec<ScannedFile>, AppError> {
    let (config, has_config) = reading_config(books)?;
    let registry = books.registry()?;
    let entities = registry.list()?;
    let mut kernels: KernelCache = HashMap::new();
    let jsons = extract_all(books, &config, files, command)?;
    let ignored = registry.ignored_headings()?;
    let mut out = Vec::with_capacity(files.len());
    for (file, (json, unsupported, headings)) in files.iter().zip(jsons) {
        let mut scanned = ScannedFile {
            path: file.path.clone(),
            format: file.format,
            error: None,
            unsupported,
            unmapped_headings: Vec::new(),
            ignored_headings: 0,
            sections: Vec::new(),
        };
        let json = match json {
            Ok(json) => json,
            Err(error) => {
                scanned.error = Some(error);
                out.push(scanned);
                continue;
            }
        };
        let sections = match statement_sections(&json) {
            Ok(sections) => sections,
            Err(err) => {
                scanned.error = Some((error_column(&err).to_string(), err.to_string()));
                out.push(scanned);
                continue;
            }
        };
        for heading in headings {
            if ignored.contains(&heading.heading_ref) {
                scanned.ignored_headings += 1;
            } else {
                scanned.unmapped_headings.push(heading);
            }
        }
        let pass_through = pass_through_sections(&json);
        for (index, section) in sections.into_iter().enumerate() {
            if is_placeholder_key(&section.key) {
                continue;
            }
            let mapping = Books::mapping(
                has_config.then_some(&config),
                &section.bank,
                &section.kind,
                &section.key,
            );
            let mut result = ScannedSection {
                index,
                suggested_kind: suggested_kind(&section.kind),
                institution: institution_for(&section.bank),
                pass_through: pass_through.get(index).copied().unwrap_or(false),
                section,
                target: SectionTarget::Unmapped,
                state: ImportState::NotChecked,
                open_issues: Vec::new(),
                fills_gaps: Vec::new(),
                mapping_note: None,
            };
            let row = match mapping {
                Mapping::Unmapped => {
                    scanned.sections.push(result);
                    continue;
                }
                Mapping::Ambiguous => {
                    result.target = SectionTarget::Ambiguous;
                    scanned.sections.push(result);
                    continue;
                }
                Mapping::One(row) => row,
            };
            let Some(slug) = row_entity(&row, None, &entities) else {
                result.target = SectionTarget::Broken {
                    column: "entity".to_string(),
                    message: "this mapping names no entity; add entity = \"<slug>\" to its row"
                        .to_string(),
                };
                scanned.sections.push(result);
                continue;
            };
            let opened = kernels
                .entry(slug.clone())
                .or_insert_with(|| registry.open_checked(&slug));
            if let Err(err) = opened {
                result.target = SectionTarget::Broken {
                    column: "entity".to_string(),
                    message: format!("entity {slug}: {}", err.message),
                };
                scanned.sections.push(result);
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
                result.target = SectionTarget::Broken {
                    column: "account".to_string(),
                    message,
                };
                scanned.sections.push(result);
                continue;
            }
            let slug = match home {
                AccountHome::Elsewhere(actual) => {
                    result.mapping_note = Some(format!(
                        "{}; importing routes it there and rewrites the row",
                        stale_entity_note(&slug, &actual)
                    ));
                    actual
                }
                _ => slug,
            };
            let (entity, kernel) = match kernels.get(&slug) {
                Some(Ok((entity, kernel))) => (entity.clone(), kernel),
                _ => {
                    result.target = SectionTarget::Broken {
                        column: "entity".to_string(),
                        message: format!("entity {slug} could not be opened"),
                    };
                    scanned.sections.push(result);
                    continue;
                }
            };
            let account = match kernel.financial_account(&row.financial_account_id) {
                Ok(Some(account)) => account,
                _ => {
                    result.target = SectionTarget::Broken {
                        column: "account".to_string(),
                        message: format!(
                            "the mapped financial account {} could not be read in entity {slug}",
                            row.financial_account_id
                        ),
                    };
                    scanned.sections.push(result);
                    continue;
                }
            };
            result.target = SectionTarget::Mapped {
                entity,
                financial_account_id: account.id.clone(),
                account_name: account.name.clone(),
                account_kind: account.kind.clone(),
                tracking_mode: account.tracking_mode.clone(),
            };
            result.open_issues = kernel
                .account_issues(Some(&account.id), true)
                .unwrap_or_default();
            result.fills_gaps = kernel
                .coverage_gaps(&account.id)
                .unwrap_or_default()
                .into_iter()
                .filter(|gap| {
                    result.section.period_start <= gap.gap_end
                        && result.section.period_end >= gap.gap_start
                })
                .collect();
            let binding = [AccountBinding {
                bank: &row.bank,
                kind: &row.kind,
                key: &row.key,
                financial_account_id: &row.financial_account_id,
            }];
            let preview = preview_statement_sections(
                kernel,
                &ImportRequest {
                    json: &json,
                    feed_id: &config.feed_id,
                    feed_name: &config.feed_name,
                    expected_revision: 0,
                    accounts: &binding,
                },
                Some(&[index]),
            );
            result.state = match preview {
                Ok(preview) if preview.already_imported() => ImportState::AlreadyImported(preview),
                Ok(preview) => ImportState::Ready(preview),
                Err(err) => ImportState::WouldFail {
                    column: error_column(&err).to_string(),
                    message: err.to_string(),
                },
            };
            scanned.sections.push(result);
        }
        out.push(scanned);
    }
    Ok(out)
}

/// A statement section re-read from its file.
#[derive(Debug, Clone)]
pub struct ResolvedSection {
    pub section: StatementSection,
    pub pass_through: bool,
}

/// One section of one statement file, re-read from the file so keys never
/// travel through the agent.
pub fn resolve_section(
    books: &Books,
    roots: &Roots,
    file: &Path,
    index: usize,
    command: Option<&str>,
) -> Result<ResolvedSection, AppError> {
    let found = discover(roots, &[file.to_path_buf()], false)?;
    let candidate = match found.files.as_slice() {
        [candidate] if candidate.format != Format::Unsupported => candidate.clone(),
        _ => {
            return Err(AppError::new(
                "file",
                "file must be one PDF or bank-statement JSON inside an import root",
            ))
        }
    };
    let (config, _) = reading_config(books)?;
    let json = extract_all(books, &config, &[candidate], command)?
        .pop()
        .map(|(json, _, _)| json)
        .unwrap_or_else(|| Err(("extractor".to_string(), "column=extractor".to_string())))
        .map_err(|(_, message)| AppError::new("file", message))?;
    let pass_through = pass_through_sections(&json)
        .get(index)
        .copied()
        .unwrap_or(false);
    let section = statement_sections(&json)?
        .into_iter()
        .nth(index)
        .ok_or_else(|| AppError::new("section", "that section is not in the file"))?;
    if is_placeholder_key(&section.key) {
        return Err(AppError::new(
            "unmapped_heading",
            "this section's heading is not in the extractor map yet; map_heading it (or ignore_heading it) and scan again",
        ));
    }
    Ok(ResolvedSection {
        section,
        pass_through,
    })
}

/// A pass-through service is not a financial account (ADR 0005).
pub fn refuse_pass_through(resolved: &ResolvedSection) -> Result<(), AppError> {
    if resolved.pass_through {
        return Err(AppError::new(
            "pass_through",
            "this section prints no opening or closing balance: it is a pass-through service (a payment courier) that only moves money between accounts, not a financial account. Do not create or map an account for it; it stays unimported",
        ));
    }
    Ok(())
}

/// Refuse to map a section that already has a row.
fn ensure_unmapped(books: &Books, section: &StatementSection) -> Result<(), AppError> {
    let config = books.config()?;
    match Books::mapping(config.as_ref(), &section.bank, &section.kind, &section.key) {
        Mapping::Unmapped => Ok(()),
        _ => Err(AppError::new(
            "duplicate",
            "that statement account is already mapped; edit local-data/accounts.toml to change it",
        )),
    }
}

/// Create a financial account (and, when transparent, its ledger account)
/// in `entity`; with a section, also map that section to it. The mapping is
/// checked first, so a refused mapping creates no account.
pub fn create_and_map(
    books: &Books,
    entity: &str,
    form: &AccountForm,
    section: Option<&StatementSection>,
) -> Result<(RegisteredEntity, CreatedAccount), AppError> {
    if let Some(section) = section {
        ensure_unmapped(books, section)?;
    }
    let (registered, mut kernel) = books.entity_kernel(entity)?;
    let created = create_account(&mut kernel, form)?;
    drop(kernel);
    if let Some(section) = section {
        books
            .add_mapping(
                &registered.slug,
                &section.bank,
                &section.kind,
                &section.key,
                &created.financial_account_id,
            )
            .map_err(|err| {
                AppError::new(
                    err.code,
                    format!(
                        "account {} was created, but not mapped: {}",
                        created.financial_account_id, err.message
                    ),
                )
            })?;
    }
    Ok((registered, created))
}

/// Map a section to an existing financial account in `entity`.
pub fn map_existing(
    books: &Books,
    entity: &str,
    financial_account_id: &str,
    section: &StatementSection,
) -> Result<RegisteredEntity, AppError> {
    ensure_unmapped(books, section)?;
    let (registered, kernel) = books.entity_kernel(entity)?;
    if kernel.financial_account(financial_account_id)?.is_none() {
        return Err(AppError::new(
            "account",
            "no financial account with that id in that entity",
        ));
    }
    drop(kernel);
    books.add_mapping(
        &registered.slug,
        &section.bank,
        &section.kind,
        &section.key,
        financial_account_id,
    )?;
    Ok(registered)
}

/// Import the importable candidates, each section into its owning entity.
/// Unsupported formats are returned unchanged for the caller to report.
pub fn import(
    books: &Books,
    files: &[Candidate],
    command: Option<&str>,
) -> Result<Vec<RoutedFile>, AppError> {
    let paths: Vec<PathBuf> = files
        .iter()
        .filter(|file| file.format != Format::Unsupported)
        .map(|file| file.path.clone())
        .collect();
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let config = books.ensure_config()?;
    import_routed(books.data_dir(), &config, None, &paths, command)
}
