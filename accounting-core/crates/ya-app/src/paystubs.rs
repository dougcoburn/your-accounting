//! Paystubs as a document kind: detection, the label map, and the
//! evidence store. A paystub needs no financial account mapping.
//!
//! Parsed stubs are stored as evidence in `<data>/paystubs.sqlite`, not in
//! an entity's books: the `paycheck_gross_to_net` recipe (U28) that would
//! post them is not built yet (see docs/MCP.md, "Paystubs"). The store is
//! append-only and keyed by the stub's identity (employer code, employee
//! number, pay date, voucher; kept only as a hash) and its printed content:
//! the same stub again is a no-op, a changed one appends a revision.
//! Labels' recipe roles are not stored; they are applied from the current
//! label map whenever a stub is read, so remapping a label needs no
//! re-import.

use std::fs;
use std::path::{Path, PathBuf};

use paystub_adapter::{
    extract_text, looks_like_paystub, parse_document, pdftotext_command, sha256_hex, CheckedStub,
    Finding, LabelMap, PaystubError, PrintedStub, Section,
};
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::AppError;
use crate::intake::{Candidate, Format};
use crate::service::Books;

pub const LABELS_FILE: &str = "local/paystub-labels.toml";
pub const EVIDENCE_FILE: &str = "paystubs.sqlite";

pub fn labels_path(data_dir: &Path) -> PathBuf {
    data_dir.join(LABELS_FILE)
}

fn err(error: PaystubError) -> AppError {
    let message = error.to_string();
    AppError::new(error.column(), &message)
}

/// A PDF whose text layer is an earnings statement.
#[derive(Debug, Clone)]
pub struct Detected {
    pub path: PathBuf,
    pub text: String,
}

/// Split candidates into paystub PDFs and everything else (statements).
/// A PDF whose text cannot be read, or with no `pdftotext`, stays a
/// statement candidate: the statement extractor then reports it.
pub fn partition(
    candidates: &[Candidate],
    pdftotext: Option<&str>,
) -> (Vec<Detected>, Vec<Candidate>) {
    let command = pdftotext_command(pdftotext);
    let mut paystubs = Vec::new();
    let mut rest = Vec::new();
    let mut tool_missing = false;
    for candidate in candidates {
        if candidate.format != Format::Pdf || tool_missing {
            rest.push(candidate.clone());
            continue;
        }
        match extract_text(&command, &candidate.path) {
            Ok(text) if looks_like_paystub(&text) => paystubs.push(Detected {
                path: candidate.path.clone(),
                text,
            }),
            Err(PaystubError::MissingTool) => {
                tool_missing = true;
                rest.push(candidate.clone());
            }
            _ => rest.push(candidate.clone()),
        }
    }
    (paystubs, rest)
}

/// What the store already holds for a stub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Known {
    New,
    Same,
    /// Stored with different printed content: importing appends a revision.
    Changed,
}

/// What an import did with a stub.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recorded {
    Inserted,
    Unchanged,
    Revised,
}

/// The append-only evidence store.
pub struct Evidence {
    conn: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS paystub_evidence (
    id              TEXT PRIMARY KEY,
    identity        TEXT NOT NULL,
    revision        INTEGER NOT NULL CHECK (revision >= 1),
    content_hash    TEXT NOT NULL,
    document_sha256 TEXT NOT NULL,
    template        TEXT NOT NULL,
    pay_date        TEXT NOT NULL,
    period_start    TEXT NOT NULL,
    period_end      TEXT NOT NULL,
    voucher         TEXT,
    printed_json    TEXT NOT NULL,
    recorded_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (identity, revision),
    UNIQUE (identity, content_hash)
);
CREATE INDEX IF NOT EXISTS paystub_evidence_pay_date ON paystub_evidence (pay_date);
CREATE TRIGGER IF NOT EXISTS paystub_evidence_no_update
BEFORE UPDATE ON paystub_evidence
BEGIN SELECT RAISE(ABORT, 'paystub evidence is append-only'); END;
CREATE TRIGGER IF NOT EXISTS paystub_evidence_no_delete
BEFORE DELETE ON paystub_evidence
BEGIN SELECT RAISE(ABORT, 'paystub evidence is append-only'); END;
";

fn db(_: rusqlite::Error) -> AppError {
    AppError::new(
        "paystub_store",
        "the paystub evidence store cannot be read or written",
    )
}

impl Evidence {
    /// Open (creating it) for writing.
    pub fn open(data_dir: &Path) -> Result<Self, AppError> {
        fs::create_dir_all(data_dir)
            .map_err(|_| AppError::new("paystub_store", "cannot create the data directory"))?;
        let conn = Connection::open(data_dir.join(EVIDENCE_FILE)).map_err(db)?;
        conn.execute_batch(SCHEMA).map_err(db)?;
        Ok(Self { conn })
    }

    /// Open for reading; `None` when nothing was ever stored (a scan
    /// writes no file).
    pub fn open_existing(data_dir: &Path) -> Result<Option<Self>, AppError> {
        if !data_dir.join(EVIDENCE_FILE).exists() {
            return Ok(None);
        }
        Self::open(data_dir).map(Some)
    }

    pub fn known(&self, stub: &PrintedStub) -> Result<Known, AppError> {
        let mut statement = self
            .conn
            .prepare("SELECT content_hash FROM paystub_evidence WHERE identity = ?1")
            .map_err(db)?;
        let hashes: Vec<String> = statement
            .query_map([&stub.identity], |row| row.get(0))
            .map_err(db)?
            .collect::<Result<_, _>>()
            .map_err(db)?;
        Ok(if hashes.is_empty() {
            Known::New
        } else if hashes.contains(&stub.content_hash()) {
            Known::Same
        } else {
            Known::Changed
        })
    }

    pub fn record(
        &mut self,
        stub: &PrintedStub,
        document_sha256: &str,
    ) -> Result<Recorded, AppError> {
        let tx = self.conn.transaction().map_err(db)?;
        let hash = stub.content_hash();
        let exists: Option<i64> = tx
            .query_row(
                "SELECT revision FROM paystub_evidence WHERE identity = ?1 AND content_hash = ?2",
                params![stub.identity, hash],
                |row| row.get(0),
            )
            .optional()
            .map_err(db)?;
        if exists.is_some() {
            return Ok(Recorded::Unchanged);
        }
        let latest: Option<i64> = tx
            .query_row(
                "SELECT MAX(revision) FROM paystub_evidence WHERE identity = ?1",
                [&stub.identity],
                |row| row.get(0),
            )
            .map_err(db)?;
        let revision = latest.unwrap_or(0) + 1;
        let json = serde_json::to_string(stub)
            .map_err(|_| AppError::new("paystub_store", "cannot encode the stub"))?;
        tx.execute(
            "INSERT INTO paystub_evidence
                (id, identity, revision, content_hash, document_sha256, template,
                 pay_date, period_start, period_end, voucher, printed_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                format!(
                    "{}-r{revision}",
                    &stub.identity[..32.min(stub.identity.len())]
                ),
                stub.identity,
                revision,
                hash,
                document_sha256,
                stub.template,
                stub.pay_date,
                stub.period_start,
                stub.period_end,
                stub.voucher,
                json,
            ],
        )
        .map_err(db)?;
        tx.commit().map_err(db)?;
        Ok(if latest.is_some() {
            Recorded::Revised
        } else {
            Recorded::Inserted
        })
    }

    /// The latest revision of each stored stub, newest pay date first.
    pub fn current(&self, limit: u32) -> Result<Vec<StoredStub>, AppError> {
        let mut statement = self
            .conn
            .prepare(
                "SELECT e.id, e.revision, e.recorded_at, e.printed_json FROM paystub_evidence e
                 WHERE e.revision = (SELECT MAX(revision) FROM paystub_evidence x WHERE x.identity = e.identity)
                 ORDER BY e.pay_date DESC, e.id LIMIT ?1",
            )
            .map_err(db)?;
        let rows = statement
            .query_map([limit], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(db)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, revision, recorded_at, json) = row.map_err(db)?;
            let printed: PrintedStub = serde_json::from_str(&json)
                .map_err(|_| AppError::new("paystub_store", "a stored stub cannot be decoded"))?;
            out.push(StoredStub {
                id,
                revision,
                recorded_at,
                printed,
            });
        }
        Ok(out)
    }

    pub fn count(&self) -> Result<i64, AppError> {
        self.conn
            .query_row(
                "SELECT COUNT(DISTINCT identity) FROM paystub_evidence",
                [],
                |row| row.get(0),
            )
            .map_err(db)
    }
}

#[derive(Debug, Clone)]
pub struct StoredStub {
    pub id: String,
    pub revision: i64,
    pub recorded_at: String,
    pub printed: PrintedStub,
}

/// One account a deposit leg's last 4 points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedAccount {
    pub entity: String,
    pub financial_account_id: String,
    pub name: String,
    pub kind: String,
}

/// Deposit-capable kinds a net pay leg can land in.
const DEPOSIT_KINDS: [&str; 5] = ["checking", "savings", "hsa", "cash", "brokerage"];

/// Accounts in any entity whose last 4 is `last4` and that can take a
/// deposit.
pub fn link_last4(
    accounts: &[(
        crate::registry::RegisteredEntity,
        crate::accounts::AccountListing,
    )],
    last4: &str,
) -> Vec<LinkedAccount> {
    accounts
        .iter()
        .filter(|(_, listing)| {
            listing.account.last4.as_deref() == Some(last4)
                && DEPOSIT_KINDS.contains(&listing.account.kind.as_str())
        })
        .map(|(entity, listing)| LinkedAccount {
            entity: entity.slug.clone(),
            financial_account_id: listing.account.id.clone(),
            name: listing.account.name.clone(),
            kind: listing.account.kind.clone(),
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StubStatus {
    /// Scan: not stored yet.
    Ready,
    /// Scan or import: stored with the same content; nothing to do.
    AlreadyImported,
    /// Scan: stored with different content; importing appends a revision.
    WouldRevise,
    Imported,
    Revised,
}

impl StubStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::AlreadyImported => "already_imported",
            Self::WouldRevise => "would_revise",
            Self::Imported => "imported",
            Self::Revised => "revised",
        }
    }
}

#[derive(Debug, Clone)]
pub struct StubResult {
    pub checked: CheckedStub,
    pub status: StubStatus,
    /// Per deposit leg (in order): the accounts its last 4 points at.
    pub links: Vec<Vec<LinkedAccount>>,
}

#[derive(Debug, Clone)]
pub struct PaystubFile {
    pub path: PathBuf,
    pub error: Option<(String, String)>,
    pub stubs: Vec<StubResult>,
    /// Findings that span stubs (year-to-date continuity).
    pub warnings: Vec<Finding>,
}

fn links_for(
    stub: &CheckedStub,
    accounts: &[(
        crate::registry::RegisteredEntity,
        crate::accounts::AccountListing,
    )],
) -> Vec<Vec<LinkedAccount>> {
    stub.lines
        .iter()
        .filter(|line| line.line.section == Section::Distribution)
        .map(|line| {
            line.line
                .account_last4
                .as_deref()
                .map(|last4| link_last4(accounts, last4))
                .unwrap_or_default()
        })
        .collect()
}

/// Parse and check each detected paystub; with `write`, store the stubs
/// as evidence. A scan writes nothing.
pub fn process(
    books: &Books,
    detected: &[Detected],
    write: bool,
) -> Result<Vec<PaystubFile>, AppError> {
    if detected.is_empty() {
        return Ok(Vec::new());
    }
    let map = LabelMap::load(&labels_path(books.data_dir()));
    let accounts = books.all_accounts().unwrap_or_default();
    let mut store = if write {
        Some(Evidence::open(books.data_dir())?)
    } else {
        Evidence::open_existing(books.data_dir())?
    };
    let mut out = Vec::with_capacity(detected.len());
    for file in detected {
        let mut result = PaystubFile {
            path: file.path.clone(),
            error: None,
            stubs: Vec::new(),
            warnings: Vec::new(),
        };
        let parsed = map
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|map| parse_document(&file.text, map));
        let doc = match parsed {
            Ok(doc) => doc,
            Err(error) => {
                result.error = Some((error.column().to_string(), error.to_string()));
                out.push(result);
                continue;
            }
        };
        let document_sha = fs::read(&file.path)
            .map(|bytes| sha256_hex(&bytes))
            .unwrap_or_default();
        result.warnings = doc.warnings;
        for checked in doc.stubs {
            let status = match store.as_mut() {
                None => StubStatus::Ready,
                Some(store) if write => match store.record(&checked.printed, &document_sha)? {
                    Recorded::Inserted => StubStatus::Imported,
                    Recorded::Unchanged => StubStatus::AlreadyImported,
                    Recorded::Revised => StubStatus::Revised,
                },
                Some(store) => match store.known(&checked.printed)? {
                    Known::New => StubStatus::Ready,
                    Known::Same => StubStatus::AlreadyImported,
                    Known::Changed => StubStatus::WouldRevise,
                },
            };
            let links = links_for(&checked, &accounts);
            result.stubs.push(StubResult {
                checked,
                status,
                links,
            });
        }
        out.push(result);
    }
    Ok(out)
}

/// Stored stubs re-checked against the current label map.
pub fn stored(books: &Books, limit: u32) -> Result<Vec<(StoredStub, StubResult)>, AppError> {
    let Some(store) = Evidence::open_existing(books.data_dir())? else {
        return Ok(Vec::new());
    };
    let map = LabelMap::load(&labels_path(books.data_dir())).map_err(err)?;
    let accounts = books.all_accounts().unwrap_or_default();
    let mut out = Vec::new();
    for stub in store.current(limit)? {
        let checked = paystub_adapter::check_stub(stub.printed.clone(), &map);
        let links = links_for(&checked, &accounts);
        out.push((
            stub,
            StubResult {
                checked,
                status: StubStatus::AlreadyImported,
                links,
            },
        ));
    }
    Ok(out)
}

/// Map a printed label to a recipe role in the owner's label map.
pub fn map_label(books: &Books, section: &str, label: &str, role: &str) -> Result<(), AppError> {
    let section = Section::parse(section).ok_or_else(|| {
        AppError::new(
            "section",
            "section must be earnings, taxes, deductions or employer_paid",
        )
    })?;
    let path = labels_path(books.data_dir());
    let text = if path.exists() {
        fs::read_to_string(&path)
            .map_err(|_| AppError::new("paystub_map", "cannot read the paystub label map"))?
    } else {
        "# Paystub label map (local, never committed). See paystub-labels.example.toml.\n"
            .to_string()
    };
    let updated = paystub_adapter::labels::upsert(&text, section, label, role).map_err(err)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|_| AppError::new("paystub_map", "cannot create the local directory"))?;
    }
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, updated)
        .and_then(|()| fs::rename(&tmp, &path))
        .map_err(|_| AppError::new("paystub_map", "cannot write the paystub label map"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub() -> PrintedStub {
        let text = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../fixtures/paystubs/synthetic-paystub.txt"),
        )
        .unwrap();
        paystub_adapter::parse_stubs(&text).unwrap().remove(0)
    }

    #[test]
    fn evidence_is_append_only_and_deduplicated() {
        let dir = std::env::temp_dir().join(format!("ya-paystub-evidence-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(Evidence::open_existing(&dir).unwrap().is_none());
        let mut store = Evidence::open(&dir).unwrap();
        let first = stub();
        assert_eq!(store.known(&first).unwrap(), Known::New);
        assert_eq!(store.record(&first, "doc").unwrap(), Recorded::Inserted);
        assert_eq!(
            store.record(&first, "other-doc").unwrap(),
            Recorded::Unchanged
        );
        assert_eq!(store.known(&first).unwrap(), Known::Same);
        let mut reprint = first.clone();
        reprint.net.current_minor = Some(1);
        assert_eq!(store.known(&reprint).unwrap(), Known::Changed);
        assert_eq!(store.record(&reprint, "doc").unwrap(), Recorded::Revised);
        assert_eq!(store.count().unwrap(), 1);
        let current = store.current(10).unwrap();
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].revision, 2);
        assert_eq!(current[0].printed.content_hash(), reprint.content_hash());
        assert!(store
            .conn
            .execute("UPDATE paystub_evidence SET voucher = 'x'", [])
            .is_err());
        assert!(store
            .conn
            .execute("DELETE FROM paystub_evidence", [])
            .is_err());
        drop(store);
        fs::remove_dir_all(&dir).unwrap();
    }
}
