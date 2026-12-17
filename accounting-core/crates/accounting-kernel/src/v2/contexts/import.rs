//! Observation import (U22, ADR 0011).
//!
//! Stores already-keyed feed rows and links them to kernel lines by position.
//! A void tombstones the observation and ends its live links. It does not
//! reverse or correct the kernel event. `row_hash` is the adapter's hash of
//! the raw source row. The same identity and the same hash is a no-op. A
//! different hash appends `observation_revisions` and leaves the first snapshot
//! in place (ADR 0012, Accepted 2026-11-27). A Monarch `Date` is the posted date when the
//! adapter copies it into `posted_date` (U23). This module does not read feed files.
//! A hint join is computed on read from live observations. It pairs a hint-feed
//! row with a statement row and writes nothing.
//!
//! Evidence bytes are not a schema column. `put_evidence` writes them into the
//! directory given at registration, then stores `sha256` and size. A file with
//! no committed `evidence_objects` row is `OrphanEvidence`. A committed hash
//! whose file is missing or does not hash back is `EvidenceHashMismatch`.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{params, params_from_iter, Connection};
use sha2::{Digest, Sha256};

use crate::v2::doctor::{DoctorCheck, Finding, Scope, Severity};
use crate::v2::error::{Code, Error};
use crate::v2::participant::{
    CommitStagedSet, ContextParticipant, ContextTx, KernelStaged, ParticipantPayload,
    ParticipantPayloads, StageOutcome, Subject,
};
use crate::v2::sqlmap::{map_sql, SqlSite};
use crate::v2::store::{
    map_stored_observation, Kernel, StoredObservation, Transaction, STORED_OBSERVATION_SQL,
};
use crate::v2::types::is_ulid;

pub const PARTICIPANT_ID: &str = "observation_import";
pub const CHECK_DOUBLE_CONSUMED: &str = "import.observation_double_consumed";
pub const CHECK_UNSEALED: &str = "import.unsealed_rows";
pub const CHECK_EVIDENCE_HASH: &str = "import.evidence_hash";
pub const CHECK_ORPHAN_EVIDENCE: &str = "import.orphan_evidence";
/// A posting links an Observation whose feed the application marked as a hint feed.
pub const CHECK_HINT_FEED_POSTED: &str = "import.hint_feed_posted";

const CONTEXT: &str = "observation_import";

const TABLES: &[&str] = &[
    "feeds",
    "import_runs",
    "observations",
    "observation_revisions",
    "observation_voids",
    "posting_observations",
    "evidence_objects",
    "evidence_documents",
    "evidence_deletions",
    "evidence_links",
];

const CODES: &[Code] = &[
    Code::ImportConflict,
    Code::CorroborationMismatch,
    Code::ObservationMismatch,
    Code::ObservationDoubleConsumed,
    Code::VoidedObservation,
    Code::ObservationAlreadyVoided,
    Code::DissolveWithoutRepost,
    Code::OrphanEvidence,
    Code::EvidenceHashMismatch,
];

const UNSEALED_TABLES: &[&str] = &[
    "evidence_deletions",
    "evidence_links",
    "import_runs",
    "observations",
    "observation_revisions",
    "observation_voids",
    "posting_observations",
];

/// Registered at `open`. Doctor checks are registered separately so the kernel
/// runner stays free of import table names.
#[derive(Clone)]
pub struct ObservationImport {
    evidence_dir: PathBuf,
}

impl ObservationImport {
    pub fn new(evidence_dir: impl Into<PathBuf>) -> Self {
        Self {
            evidence_dir: evidence_dir.into(),
        }
    }

    pub fn participant(&self) -> Box<dyn ContextParticipant> {
        Box::new(self.clone())
    }

    /// Double-consumed, import-table unsealed rows, evidence hash, and orphan bytes.
    pub fn register_doctor_checks(&self, kernel: &mut Kernel) {
        kernel.register_doctor_check(Box::new(DoubleConsumedCheck));
        kernel.register_doctor_check(Box::new(UnsealedCheck));
        kernel.register_doctor_check(Box::new(EvidenceHashCheck {
            dir: self.evidence_dir.clone(),
        }));
        kernel.register_doctor_check(Box::new(OrphanEvidenceCheck {
            dir: self.evidence_dir.clone(),
        }));
    }
}

impl ContextParticipant for ObservationImport {
    fn id(&self) -> &str {
        PARTICIPANT_ID
    }

    fn owned_tables(&self) -> &'static [&'static str] {
        TABLES
    }

    fn declared_codes(&self) -> &'static [Code] {
        CODES
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn stage(
        &self,
        tx: &mut ContextTx<'_>,
        staged: &KernelStaged,
        payload: Option<&ParticipantPayload>,
    ) -> Result<StageOutcome, Error> {
        let Some(payload) = payload else {
            return Ok(StageOutcome::empty());
        };
        let Some(links) = payload.downcast_ref::<Vec<ObservationLink>>() else {
            return Err(Error::new(Code::InvalidShape, &[], vec![]));
        };
        let mut rows = 0u32;
        for link in links {
            let posting_id = staged.line_ids.get(link.line_index).ok_or_else(|| {
                Error::new(Code::InvalidShape, &[], vec![link.observation_id.clone()])
            })?;
            link_posting(tx, posting_id, &link.observation_id)?;
            rows += 1;
        }
        Ok(StageOutcome {
            rows_staged: rows,
            subjects: Vec::new(),
        })
    }

    fn validate(&self, tx: &ContextTx<'_>, set: &CommitStagedSet) -> Result<(), Error> {
        reject_double_consumed(tx, set)?;
        reject_missing_repost(tx)?;
        Ok(())
    }
}

/// A feed row. Re-saving the same id, kind, and name stages nothing.
pub struct NewFeed {
    pub id: Option<String>,
    pub kind: String,
    pub name: String,
}

/// One already-keyed source row. `row_hash` is 64 lowercase hex characters.
pub struct ObservationInput {
    pub id: Option<String>,
    pub external_id: String,
    pub financial_account_id: String,
    /// Set for a payroll cross-check row. `financial_account_id` is then empty
    /// and is stored as NULL. Exactly one binding is set.
    pub cross_check_account_id: Option<String>,
    pub occurred_date: String,
    pub posted_date: Option<String>,
    pub direction: String,
    pub amount_minor: i64,
    pub currency: String,
    pub description: String,
    pub row_hash: String,
    pub payload_json: String,
    pub corroborates_id: Option<String>,
}

pub struct ImportBatch {
    pub feed_id: String,
    pub importer_id: String,
    pub importer_version: String,
    pub document_id: Option<String>,
    pub rows: Vec<ObservationInput>,
}

#[derive(Debug)]
pub struct ImportOutcome {
    pub import_run_id: Option<String>,
    pub inserted: u32,
    pub revised: u32,
    pub observation_ids: Vec<String>,
}

/// Link a staged line by its position in the event's line list, not by a caller-sent id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationLink {
    pub line_index: usize,
    pub observation_id: String,
}

pub struct NewEvidence {
    pub bytes: Vec<u8>,
    pub filename: Option<String>,
    pub media_type: Option<String>,
}

pub struct EvidenceRecord {
    pub hash: String,
    pub document_id: String,
}

pub enum EvidenceTarget {
    Event(String),
    Observation(String),
}

/// Live observations on the worklist, by review state. Hint feeds are omitted
/// by the caller: the kernel does not store the hint role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorklistCounts {
    pub unreviewed: i64,
    pub interpreted: i64,
    pub reconciled: i64,
}

impl WorklistCounts {
    pub fn total(self) -> i64 {
        self.unreviewed + self.interpreted + self.reconciled
    }
}

/// Count live observations in `observation_review_state`, skipping `hint_feed_ids`.
/// An id that is not a ULID is ignored. An empty list counts every live observation.
pub fn worklist_counts(kernel: &Kernel, hint_feed_ids: &[String]) -> Result<WorklistCounts, Error> {
    let ids: Vec<&str> = hint_feed_ids
        .iter()
        .map(String::as_str)
        .filter(|id| is_ulid(id))
        .collect();
    let sql = if ids.is_empty() {
        "SELECT
            coalesce(sum(review_state = 'unreviewed'), 0),
            coalesce(sum(review_state = 'interpreted'), 0),
            coalesce(sum(review_state = 'reconciled'), 0)
         FROM observation_review_state"
            .to_string()
    } else {
        let marks = vec!["?"; ids.len()].join(", ");
        format!(
            "SELECT
                coalesce(sum(s.review_state = 'unreviewed'), 0),
                coalesce(sum(s.review_state = 'interpreted'), 0),
                coalesce(sum(s.review_state = 'reconciled'), 0)
             FROM observation_review_state s
             JOIN observations o ON o.id = s.observation_id
             WHERE o.feed_id NOT IN ({marks})"
        )
    };
    let (unreviewed, interpreted, reconciled) = if ids.is_empty() {
        kernel
            .connection()
            .query_row(&sql, [], read_counts)
            .map_err(read_err)?
    } else {
        kernel
            .connection()
            .query_row(&sql, params_from_iter(ids), read_counts)
            .map_err(read_err)?
    };
    Ok(WorklistCounts {
        unreviewed,
        interpreted,
        reconciled,
    })
}

fn read_counts(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, i64, i64)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

/// One non-hint observation for the worklist strip, live or voided.
///
/// `review_state` is `None` when the observation is voided (it is off
/// `observation_review_state`). No description, amount, or external id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorklistObservation {
    pub id: String,
    pub occurred_date: String,
    pub voided: bool,
    pub review_state: Option<String>,
}

/// One member of a current draft group. An expected slot has no observation.
/// `expected_json` is not loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftParticipant {
    pub group_id: String,
    pub recipe_id: String,
    pub recipe_version: String,
    pub role: String,
    pub observation_id: Option<String>,
    pub expected: bool,
    pub amount_minor: Option<i64>,
    pub direction: Option<String>,
    pub currency: Option<String>,
    pub occurred_date: Option<String>,
}

/// A current reconciled group. Members are loaded separately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledGroupRow {
    pub group_id: String,
    pub recipe_id: String,
}

/// A live observation link on a current reconciled group's posting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledLink {
    pub group_id: String,
    pub observation_id: String,
    pub occurred_date: String,
}

/// Books stamp for the strip. The rules version is not stored here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorklistStamp {
    pub commit_seq: i64,
    pub recorded_at: Option<String>,
    pub import_runs: i64,
}

/// Rows the worklist classifies. Hint feeds are omitted. Corroborating rows
/// are omitted. Voided rows stay, so the strip can still add up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorklistFacts {
    pub observations: Vec<WorklistObservation>,
    pub draft_participants: Vec<DraftParticipant>,
    pub reconciled_groups: Vec<ReconciledGroupRow>,
    pub reconciled_links: Vec<ReconciledLink>,
    pub stamp: WorklistStamp,
}

/// Load the observation and settlement rows the worklist classifies.
///
/// An id in `hint_feed_ids` that is not a ULID is ignored. An empty list
/// keeps every non-corroborating observation. This read writes nothing.
pub fn worklist_facts(kernel: &Kernel, hint_feed_ids: &[String]) -> Result<WorklistFacts, Error> {
    let ids: Vec<&str> = hint_feed_ids
        .iter()
        .map(String::as_str)
        .filter(|id| is_ulid(id))
        .collect();
    Ok(WorklistFacts {
        observations: load_worklist_observations(kernel, &ids)?,
        draft_participants: load_draft_participants(kernel)?,
        reconciled_groups: load_reconciled_groups(kernel)?,
        reconciled_links: load_reconciled_links(kernel)?,
        stamp: load_worklist_stamp(kernel)?,
    })
}

fn load_worklist_observations(
    kernel: &Kernel,
    hint_ids: &[&str],
) -> Result<Vec<WorklistObservation>, Error> {
    let skip = if hint_ids.is_empty() {
        String::new()
    } else {
        format!(
            " AND o.feed_id NOT IN ({})",
            vec!["?"; hint_ids.len()].join(", ")
        )
    };
    let sql = format!(
        "SELECT o.id, c.occurred_date,
                CASE WHEN EXISTS (
                    SELECT 1 FROM observation_voids v WHERE v.observation_id = o.id
                ) THEN 1 ELSE 0 END,
                (SELECT s.review_state FROM observation_review_state s
                  WHERE s.observation_id = o.id)
         FROM observations o
         JOIN observation_current c ON c.id = o.id
         WHERE o.corroborates_id IS NULL
           {skip}
         ORDER BY c.occurred_date, o.id"
    );
    let mut stmt = kernel.connection().prepare(&sql).map_err(read_err)?;
    let rows = if hint_ids.is_empty() {
        stmt.query_map([], read_worklist_observation)
            .map_err(read_err)?
    } else {
        stmt.query_map(
            params_from_iter(hint_ids.iter().copied()),
            read_worklist_observation,
        )
        .map_err(read_err)?
    };
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(read_err)?);
    }
    Ok(out)
}

fn read_worklist_observation(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorklistObservation> {
    let voided: i64 = row.get(2)?;
    Ok(WorklistObservation {
        id: row.get(0)?,
        occurred_date: row.get(1)?,
        voided: voided != 0,
        review_state: row.get(3)?,
    })
}

fn load_draft_participants(kernel: &Kernel) -> Result<Vec<DraftParticipant>, Error> {
    let mut stmt = kernel
        .connection()
        .prepare(
            "SELECT g.group_id, sg.recipe_id, sg.recipe_version, dp.role, dp.observation_id,
                    CASE WHEN dp.expected_json IS NOT NULL THEN 1 ELSE 0 END,
                    c.amount_minor, c.direction, c.currency, c.occurred_date
             FROM settlement_group_current g
             JOIN settlement_groups sg ON sg.id = g.group_id
             JOIN settlement_group_states s ON s.group_id = g.group_id AND s.seq = g.seq
             JOIN settlement_draft_participants dp ON dp.group_state_id = s.id
             LEFT JOIN observation_current c ON c.id = dp.observation_id
             WHERE g.state = 'draft'
             ORDER BY g.group_id, dp.role, dp.observation_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([], read_draft_participant)
        .map_err(read_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(read_err)?);
    }
    Ok(out)
}

fn read_draft_participant(row: &rusqlite::Row<'_>) -> rusqlite::Result<DraftParticipant> {
    let expected: i64 = row.get(5)?;
    Ok(DraftParticipant {
        group_id: row.get(0)?,
        recipe_id: row.get(1)?,
        recipe_version: row.get(2)?,
        role: row.get(3)?,
        observation_id: row.get(4)?,
        expected: expected != 0,
        amount_minor: row.get(6)?,
        direction: row.get(7)?,
        currency: row.get(8)?,
        occurred_date: row.get(9)?,
    })
}

fn load_reconciled_groups(kernel: &Kernel) -> Result<Vec<ReconciledGroupRow>, Error> {
    let mut stmt = kernel
        .connection()
        .prepare(
            "SELECT g.group_id, sg.recipe_id
             FROM settlement_group_current g
             JOIN settlement_groups sg ON sg.id = g.group_id
             WHERE g.state = 'reconciled'
             ORDER BY g.group_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ReconciledGroupRow {
                group_id: row.get(0)?,
                recipe_id: row.get(1)?,
            })
        })
        .map_err(read_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(read_err)?);
    }
    Ok(out)
}

fn load_reconciled_links(kernel: &Kernel) -> Result<Vec<ReconciledLink>, Error> {
    let mut stmt = kernel
        .connection()
        .prepare(
            "SELECT DISTINCT g.group_id, po.observation_id, c.occurred_date
             FROM settlement_group_current g
             JOIN settlement_postings sp ON sp.group_id = g.group_id
             JOIN journal_postings p ON p.id = sp.posting_id
             JOIN accounting_events e ON e.id = p.event_id
             JOIN posting_observations po ON po.posting_id = p.id
             JOIN observation_current c ON c.id = po.observation_id
             WHERE g.state = 'reconciled'
               AND e.superseded_by IS NULL
               AND e.reverses_id IS NULL
             ORDER BY g.group_id, po.observation_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ReconciledLink {
                group_id: row.get(0)?,
                observation_id: row.get(1)?,
                occurred_date: row.get(2)?,
            })
        })
        .map_err(read_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(read_err)?);
    }
    Ok(out)
}

fn load_worklist_stamp(kernel: &Kernel) -> Result<WorklistStamp, Error> {
    let (commit_seq, recorded_at) = match kernel.connection().query_row(
        "SELECT seq, recorded_at FROM commits ORDER BY seq DESC LIMIT 1",
        [],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
    ) {
        Ok((seq, recorded_at)) => (seq, Some(recorded_at)),
        Err(rusqlite::Error::QueryReturnedNoRows) => (0, None),
        Err(err) => return Err(read_err(err)),
    };
    let import_runs: i64 = kernel
        .connection()
        .query_row("SELECT count(*) FROM import_runs", [], |row| row.get(0))
        .map_err(read_err)?;
    Ok(WorklistStamp {
        commit_seq,
        recorded_at,
        import_runs,
    })
}

/// One observation a review command may void or correct. No description,
/// external id, or payload. `review_state` is `None` when the observation is
/// voided or is not on the review view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationStanding {
    pub id: String,
    pub voided: bool,
    pub review_state: Option<String>,
}

/// One line of an event the correction plan reads. No memo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventLineFact {
    pub ledger_account_id: String,
    pub currency: String,
    pub side: String,
    pub amount_minor: i64,
}

/// An event named by the caller, or the current interpretation of a named
/// observation. `observation_ids` are live links only. `group_ids` are the
/// reconciled groups that hold this event's postings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFact {
    pub event_id: String,
    pub is_reversal: bool,
    pub superseded: bool,
    pub effective_date: String,
    pub lines: Vec<EventLineFact>,
    pub observation_ids: Vec<String>,
    pub group_ids: Vec<String>,
}

/// Live observations and current events of one reconciled group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupLegFact {
    pub group_id: String,
    pub live_observation_ids: Vec<String>,
    pub event_ids: Vec<String>,
}

/// One member of a current draft. `expected_json` is present only for an
/// expected slot, and it is not copied into an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftMemberRow {
    pub role: String,
    pub observation_id: Option<String>,
    pub expected: bool,
    pub expected_json: Option<String>,
}

/// A current draft that names one of the requested observations, with every
/// member so the caller can redraft without the voided one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftGroupFact {
    pub group_id: String,
    pub members: Vec<DraftMemberRow>,
}

/// Rows a Correct or Void command needs. This read writes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewCommandFacts {
    pub observations: Vec<ObservationStanding>,
    pub events: Vec<EventFact>,
    pub groups: Vec<GroupLegFact>,
    pub drafts: Vec<DraftGroupFact>,
}

/// Load standings, current interpretations, reconciled groups, and drafts for
/// a review command.
///
/// An id that is not a ULID is ignored. A named event that does not exist is
/// omitted, so the planner can refuse it as not current. Observations the
/// caller did not name are still included when they share a reconciled group
/// with a loaded event: the group's live legs and current events come back
/// with that group. No description, external id, or payload is selected.
pub fn review_command_facts(
    kernel: &Kernel,
    observation_ids: &[String],
    event_ids: &[String],
) -> Result<ReviewCommandFacts, Error> {
    let mut observations = Vec::new();
    let mut seen_observations = BTreeSet::new();
    let mut event_id_set = BTreeSet::new();
    for id in observation_ids {
        if !is_ulid(id) || !seen_observations.insert(id.clone()) {
            continue;
        }
        if let Some(standing) = load_standing(kernel, id)? {
            observations.push(standing);
        }
        for event_id in current_event_ids(kernel, id)? {
            event_id_set.insert(event_id);
        }
    }
    for id in event_ids {
        if is_ulid(id) {
            event_id_set.insert(id.clone());
        }
    }
    let mut events = Vec::new();
    let mut group_ids = BTreeSet::new();
    for event_id in &event_id_set {
        if let Some(event) = load_event_fact(kernel, event_id)? {
            group_ids.extend(event.group_ids.iter().cloned());
            events.push(event);
        }
    }
    events.sort_by(|left, right| left.event_id.cmp(&right.event_id));
    let mut groups = Vec::new();
    for group_id in &group_ids {
        groups.push(load_group_legs(kernel, group_id)?);
    }
    Ok(ReviewCommandFacts {
        observations,
        events,
        groups,
        drafts: load_drafts_for(kernel, observation_ids)?,
    })
}

fn load_standing(kernel: &Kernel, id: &str) -> Result<Option<ObservationStanding>, Error> {
    match kernel.connection().query_row(
        "SELECT
            CASE WHEN EXISTS (
                SELECT 1 FROM observation_voids v WHERE v.observation_id = o.id
            ) THEN 1 ELSE 0 END,
            (SELECT s.review_state FROM observation_review_state s
              WHERE s.observation_id = o.id)
         FROM observations o WHERE o.id = ?1",
        [id],
        |row| {
            let voided: i64 = row.get(0)?;
            Ok(ObservationStanding {
                id: id.to_string(),
                voided: voided != 0,
                review_state: row.get(1)?,
            })
        },
    ) {
        Ok(standing) => Ok(Some(standing)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(err) => Err(read_err(err)),
    }
}

fn current_event_ids(kernel: &Kernel, observation_id: &str) -> Result<Vec<String>, Error> {
    query_strings(
        kernel,
        "SELECT DISTINCT e.id
         FROM posting_observations po
         JOIN journal_postings p ON p.id = po.posting_id
         JOIN accounting_events e ON e.id = p.event_id
         WHERE po.observation_id = ?1
           AND e.superseded_by IS NULL
           AND e.reverses_id IS NULL
         ORDER BY e.id",
        observation_id,
    )
}

fn load_event_fact(kernel: &Kernel, event_id: &str) -> Result<Option<EventFact>, Error> {
    let header = match kernel.connection().query_row(
        "SELECT reverses_id IS NOT NULL, superseded_by IS NOT NULL, effective_date
         FROM accounting_events WHERE id = ?1",
        [event_id],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    ) {
        Ok(header) => header,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(err) => return Err(read_err(err)),
    };
    let mut stmt = kernel
        .connection()
        .prepare(
            "SELECT ledger_account_id, currency, side, amount_minor
             FROM journal_postings WHERE event_id = ?1 ORDER BY rowid",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([event_id], |row| {
            Ok(EventLineFact {
                ledger_account_id: row.get(0)?,
                currency: row.get(1)?,
                side: row.get(2)?,
                amount_minor: row.get(3)?,
            })
        })
        .map_err(read_err)?;
    let mut lines = Vec::new();
    for row in rows {
        lines.push(row.map_err(read_err)?);
    }
    Ok(Some(EventFact {
        event_id: event_id.to_string(),
        is_reversal: header.0 != 0,
        superseded: header.1 != 0,
        effective_date: header.2,
        lines,
        observation_ids: query_strings(
            kernel,
            "SELECT DISTINCT po.observation_id
             FROM journal_postings p
             JOIN posting_observations po ON po.posting_id = p.id
             WHERE p.event_id = ?1
               AND NOT EXISTS (
                 SELECT 1 FROM observation_voids v WHERE v.observation_id = po.observation_id
               )
             ORDER BY po.observation_id",
            event_id,
        )?,
        group_ids: query_strings(
            kernel,
            "SELECT DISTINCT sp.group_id
             FROM journal_postings p
             JOIN settlement_postings sp ON sp.posting_id = p.id
             JOIN settlement_group_current g
               ON g.group_id = sp.group_id AND g.state = 'reconciled'
             WHERE p.event_id = ?1
             ORDER BY sp.group_id",
            event_id,
        )?,
    }))
}

fn load_group_legs(kernel: &Kernel, group_id: &str) -> Result<GroupLegFact, Error> {
    Ok(GroupLegFact {
        live_observation_ids: query_strings(
            kernel,
            "SELECT DISTINCT po.observation_id
             FROM settlement_postings sp
             JOIN posting_observations po ON po.posting_id = sp.posting_id
             WHERE sp.group_id = ?1
               AND NOT EXISTS (
                 SELECT 1 FROM observation_voids v WHERE v.observation_id = po.observation_id
               )
             ORDER BY po.observation_id",
            group_id,
        )?,
        event_ids: query_strings(
            kernel,
            "SELECT DISTINCT p.event_id
             FROM settlement_postings sp
             JOIN journal_postings p ON p.id = sp.posting_id
             JOIN accounting_events e ON e.id = p.event_id
             WHERE sp.group_id = ?1
               AND e.superseded_by IS NULL
               AND e.reverses_id IS NULL
             ORDER BY p.event_id",
            group_id,
        )?,
        group_id: group_id.to_string(),
    })
}

fn load_drafts_for(
    kernel: &Kernel,
    observation_ids: &[String],
) -> Result<Vec<DraftGroupFact>, Error> {
    let mut group_ids = BTreeSet::new();
    for id in observation_ids {
        if !is_ulid(id) {
            continue;
        }
        let found = query_strings(
            kernel,
            "SELECT DISTINCT g.group_id
             FROM settlement_group_current g
             JOIN settlement_group_states s ON s.group_id = g.group_id AND s.seq = g.seq
             JOIN settlement_draft_participants dp ON dp.group_state_id = s.id
             WHERE g.state = 'draft' AND dp.observation_id = ?1
             ORDER BY g.group_id",
            id,
        )?;
        group_ids.extend(found);
    }
    let mut drafts = Vec::new();
    for group_id in group_ids {
        drafts.push(DraftGroupFact {
            members: load_draft_members(kernel, &group_id)?,
            group_id,
        });
    }
    Ok(drafts)
}

fn load_draft_members(kernel: &Kernel, group_id: &str) -> Result<Vec<DraftMemberRow>, Error> {
    let mut stmt = kernel
        .connection()
        .prepare(
            "SELECT dp.role, dp.observation_id, dp.expected_json
             FROM settlement_group_current g
             JOIN settlement_group_states s ON s.group_id = g.group_id AND s.seq = g.seq
             JOIN settlement_draft_participants dp ON dp.group_state_id = s.id
             WHERE g.group_id = ?1 AND g.state = 'draft'
             ORDER BY dp.role, dp.observation_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([group_id], |row| {
            let expected_json: Option<String> = row.get(2)?;
            Ok(DraftMemberRow {
                role: row.get(0)?,
                observation_id: row.get(1)?,
                expected: expected_json.is_some(),
                expected_json,
            })
        })
        .map_err(read_err)?;
    let mut members = Vec::new();
    for row in rows {
        members.push(row.map_err(read_err)?);
    }
    Ok(members)
}

fn query_strings(kernel: &Kernel, sql: &str, id: &str) -> Result<Vec<String>, Error> {
    let mut stmt = kernel.connection().prepare(sql).map_err(read_err)?;
    let rows = stmt
        .query_map([id], |row| row.get::<_, String>(0))
        .map_err(read_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(read_err)?);
    }
    Ok(out)
}

/// Distinct recipe instance ids on settlement groups of one recipe, in any
/// state. The review page uses it so a paycheck instance commits once.
pub fn recipe_instance_ids(kernel: &Kernel, recipe_id: &str) -> Result<Vec<String>, Error> {
    query_strings(
        kernel,
        "SELECT DISTINCT recipe_instance_id FROM settlement_groups
         WHERE recipe_id = ?1 AND recipe_instance_id IS NOT NULL
         ORDER BY recipe_instance_id",
        recipe_id,
    )
}

/// One live observation a recipe may match. No description and no payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchObservation {
    pub id: String,
    pub external_id: String,
    pub financial_account_id: String,
    pub occurred_date: String,
    pub direction: String,
    pub amount_minor: i64,
    pub currency: String,
    pub account_kind: String,
    pub tracking_mode: String,
    pub ledger_account_id: Option<String>,
    pub account_type: Option<String>,
}

/// Live, non-void, non-corroborating observations that have a financial account.
/// Payroll cross-check rows are omitted. `hint_feed_ids` are skipped; an id that
/// is not a ULID is ignored, and an empty list returns every such observation.
/// Ordered by occurred date, external id, then id. The lowest ledger account id
/// on the financial account is included when one exists.
pub fn match_observations(
    kernel: &Kernel,
    hint_feed_ids: &[String],
) -> Result<Vec<MatchObservation>, Error> {
    let ids: Vec<&str> = hint_feed_ids
        .iter()
        .map(String::as_str)
        .filter(|id| is_ulid(id))
        .collect();
    let hint = if ids.is_empty() {
        String::new()
    } else {
        let marks = vec!["?"; ids.len()].join(", ");
        format!(" AND o.feed_id NOT IN ({marks})")
    };
    let sql = format!(
        "SELECT c.id, c.external_id, c.financial_account_id, c.occurred_date, c.direction,
                c.amount_minor, c.currency, f.kind, f.tracking_mode,
                (SELECT a.id FROM ledger_accounts a
                  WHERE a.financial_account_id = c.financial_account_id
                  ORDER BY a.id LIMIT 1),
                (SELECT a.account_type FROM ledger_accounts a
                  WHERE a.financial_account_id = c.financial_account_id
                  ORDER BY a.id LIMIT 1)
         FROM observation_current c
         JOIN observations o ON o.id = c.id
         JOIN financial_accounts f ON f.id = c.financial_account_id
         WHERE c.corroborates_id IS NULL
           AND NOT EXISTS (SELECT 1 FROM observation_voids v WHERE v.observation_id = c.id)
           {hint}
         ORDER BY c.occurred_date, c.external_id, c.id"
    );
    let mut stmt = kernel.connection().prepare(&sql).map_err(read_err)?;
    let rows = if ids.is_empty() {
        stmt.query_map([], read_match).map_err(read_err)?
    } else {
        stmt.query_map(params_from_iter(ids), read_match)
            .map_err(read_err)?
    };
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(read_err)?);
    }
    Ok(out)
}

/// Descriptions of live observations by id, for the one caller that normalizes
/// them and matches a saved rule's regex (ya_app::review::normalized_descriptions)
/// in memory. The text is never logged, stored or shown. Unknown ids are
/// skipped; non-ULID ids are ignored.
pub fn observation_descriptions(
    kernel: &Kernel,
    observation_ids: &[String],
) -> Result<Vec<(String, String)>, Error> {
    let ids: Vec<&str> = observation_ids
        .iter()
        .map(String::as_str)
        .filter(|id| is_ulid(id))
        .collect();
    let mut out = Vec::new();
    for chunk in ids.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(", ");
        let sql = format!("SELECT id, description FROM observation_current WHERE id IN ({marks})");
        let mut stmt = kernel.connection().prepare(&sql).map_err(read_err)?;
        let rows = stmt
            .query_map(params_from_iter(chunk.iter().copied()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(read_err)?;
        for row in rows {
            out.push(row.map_err(read_err)?);
        }
    }
    Ok(out)
}

/// One stored evidence document of a media type and the observations it is
/// linked to (sorted, deduplicated). Read the bytes with [evidence_bytes].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceDocument {
    pub id: String,
    pub sha256: String,
    pub filename: Option<String>,
    pub recorded_at: String,
    pub observation_ids: Vec<String>,
}

/// Evidence documents whose media type is media_type, oldest id first, with
/// the observations each is linked to. A read; nothing is logged.
pub fn evidence_documents(
    kernel: &Kernel,
    media_type: &str,
) -> Result<Vec<EvidenceDocument>, Error> {
    let conn = kernel.connection();
    let mut stmt = conn
        .prepare(
            "SELECT id, sha256, filename, recorded_at FROM evidence_documents
             WHERE media_type = ?1 ORDER BY id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([media_type], |row| {
            Ok(EvidenceDocument {
                id: row.get(0)?,
                sha256: row.get(1)?,
                filename: row.get(2)?,
                recorded_at: row.get(3)?,
                observation_ids: Vec::new(),
            })
        })
        .map_err(read_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(read_err)?);
    }
    let mut links = conn
        .prepare(
            "SELECT DISTINCT observation_id FROM evidence_links
             WHERE document_id = ?1 AND observation_id IS NOT NULL
             ORDER BY observation_id",
        )
        .map_err(read_err)?;
    for doc in &mut out {
        let ids = links
            .query_map([&doc.id], |row| row.get::<_, String>(0))
            .map_err(read_err)?;
        for id in ids {
            doc.observation_ids.push(id.map_err(read_err)?);
        }
    }
    Ok(out)
}

/// One mortgage payment or escrow disbursement event, with its commit, its
/// reversal state and the observations its lines link. A read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MortgageEventRow {
    pub event_id: String,
    pub commit_id: String,
    pub recipe_id: String,
    /// `escrow_disbursement` on a disbursement entry.
    pub description: String,
    pub effective_date: String,
    pub is_reversal: bool,
    pub superseded: bool,
    /// The reconciled groups that hold its lines and are not dissolved.
    pub group_ids: Vec<String>,
    pub observation_ids: Vec<String>,
    /// (ledger account id, side, amount) of its lines.
    pub lines: Vec<(String, String, i64)>,
}

/// One escrow-disbursement marker link to a debit, with the commit that wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerLinkRow {
    pub sha256: String,
    pub observation_id: String,
    pub commit_id: String,
}

/// Mortgage payment and escrow disbursement events (every state) and the
/// disbursement marker links. Ids only; nothing is logged.
pub fn mortgage_event_facts(
    kernel: &Kernel,
    marker_media_type: &str,
) -> Result<(Vec<MortgageEventRow>, Vec<MarkerLinkRow>), Error> {
    let conn = kernel.connection();
    let mut stmt = conn
        .prepare(
            "SELECT id, commit_id, recipe_id, description, effective_date,
                    reverses_id IS NOT NULL, superseded_by IS NOT NULL
             FROM accounting_events
             WHERE recipe_id = 'mortgage_payment' OR description = 'escrow_disbursement'
             ORDER BY id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([], |row| {
            let reversal: i64 = row.get(5)?;
            let superseded: i64 = row.get(6)?;
            Ok(MortgageEventRow {
                event_id: row.get(0)?,
                commit_id: row.get(1)?,
                recipe_id: row.get(2)?,
                description: row.get(3)?,
                effective_date: row.get(4)?,
                is_reversal: reversal != 0,
                superseded: superseded != 0,
                group_ids: Vec::new(),
                observation_ids: Vec::new(),
                lines: Vec::new(),
            })
        })
        .map_err(read_err)?;
    let mut events = Vec::new();
    for row in rows {
        events.push(row.map_err(read_err)?);
    }
    let mut lines = conn
        .prepare(
            "SELECT ledger_account_id, side, amount_minor FROM journal_postings
             WHERE event_id = ?1 ORDER BY id",
        )
        .map_err(read_err)?;
    let mut observations = conn
        .prepare(
            "SELECT DISTINCT po.observation_id FROM posting_observations po
             JOIN journal_postings p ON p.id = po.posting_id
             WHERE p.event_id = ?1 ORDER BY po.observation_id",
        )
        .map_err(read_err)?;
    let mut groups = conn
        .prepare(
            "SELECT DISTINCT sp.group_id FROM settlement_postings sp
             JOIN journal_postings p ON p.id = sp.posting_id
             JOIN settlement_group_current g ON g.group_id = sp.group_id
             WHERE p.event_id = ?1 AND g.state <> 'dissolved'
             ORDER BY sp.group_id",
        )
        .map_err(read_err)?;
    for event in &mut events {
        let found = lines
            .query_map([&event.event_id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(read_err)?;
        for line in found {
            event.lines.push(line.map_err(read_err)?);
        }
        let found = observations
            .query_map([&event.event_id], |row| row.get::<_, String>(0))
            .map_err(read_err)?;
        for id in found {
            event.observation_ids.push(id.map_err(read_err)?);
        }
        let found = groups
            .query_map([&event.event_id], |row| row.get::<_, String>(0))
            .map_err(read_err)?;
        for id in found {
            event.group_ids.push(id.map_err(read_err)?);
        }
    }
    let mut stmt = conn
        .prepare(
            "SELECT d.sha256, l.observation_id, l.commit_id
             FROM evidence_documents d
             JOIN evidence_links l ON l.document_id = d.id
             WHERE d.media_type = ?1 AND l.observation_id IS NOT NULL
             ORDER BY d.sha256, l.observation_id, l.commit_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([marker_media_type], |row| {
            Ok(MarkerLinkRow {
                sha256: row.get(0)?,
                observation_id: row.get(1)?,
                commit_id: row.get(2)?,
            })
        })
        .map_err(read_err)?;
    let mut markers = Vec::new();
    for row in rows {
        markers.push(row.map_err(read_err)?);
    }
    Ok((events, markers))
}

/// The stored bytes of one evidence document, checked against its hash.
/// None when the document id is unknown or its bytes are missing; a hash
/// mismatch is EvidenceHashMismatch.
pub fn evidence_bytes(kernel: &Kernel, document_id: &str) -> Result<Option<Vec<u8>>, Error> {
    use rusqlite::OptionalExtension;
    if !is_ulid(document_id) {
        return Ok(None);
    }
    let Some(hash) = kernel
        .connection()
        .query_row(
            "SELECT sha256 FROM evidence_documents WHERE id = ?1",
            [document_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(read_err)?
    else {
        return Ok(None);
    };
    let dir = kernel
        .downcast_participant::<ObservationImport>()
        .map(|import| import.evidence_dir.clone())
        .ok_or_else(|| {
            Error::new(
                Code::UnknownTarget,
                &["ADR 0011"],
                vec![PARTICIPANT_ID.to_string()],
            )
        })?;
    let Ok(bytes) = std::fs::read(dir.join(&hash)) else {
        return Ok(None);
    };
    if sha256_hex(&bytes) != hash {
        return Err(Error::new(
            Code::EvidenceHashMismatch,
            &[],
            vec![document_id.to_string()],
        ));
    }
    Ok(Some(bytes))
}

fn read_match(row: &rusqlite::Row<'_>) -> rusqlite::Result<MatchObservation> {
    Ok(MatchObservation {
        id: row.get(0)?,
        external_id: row.get(1)?,
        financial_account_id: row.get(2)?,
        occurred_date: row.get(3)?,
        direction: row.get(4)?,
        amount_minor: row.get(5)?,
        currency: row.get(6)?,
        account_kind: row.get(7)?,
        tracking_mode: row.get(8)?,
        ledger_account_id: row.get(9)?,
        account_type: row.get(10)?,
    })
}

/// Inclusive Occurred-date window for [`hint_join`], in calendar days.
///
/// The default from the recipe-review plan, set for posting lag. Pass a
/// different `window_days` to change it. Not a kernel column.
pub const HINT_JOIN_WINDOW_DAYS: i64 = 3;

/// One pair whose assignment is the only maximum matching in its component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinedHint {
    pub hint_observation_id: String,
    pub statement_observation_id: String,
    /// Absolute Occurred-date difference, in calendar days.
    pub day_difference: i64,
}

/// A component with more than one maximum assignment. Nothing in it is joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmbiguousHintTie {
    pub hint_observation_ids: Vec<String>,
    pub statement_observation_ids: Vec<String>,
}

/// Hint-feed observations corresponded to statement observations.
///
/// Computed on read. A voided observation and a corroborating row are absent.
/// Payroll cross-check hints have no financial account, so they are unjoined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintJoin {
    /// Pairs in components whose maximum matching is unique.
    pub joined: Vec<JoinedHint>,
    /// Hint observations with no statement candidate, including cross-check rows.
    pub unjoined_hint_ids: Vec<String>,
    /// Statement observations with no hint candidate.
    pub unhinted_statement_ids: Vec<String>,
    /// Ties, from the 1:1 join or from split candidates. Each row in a tie is
    /// in none of the other lists.
    pub ambiguous: Vec<AmbiguousHintTie>,
    /// Split hints: several hint rows that together are one statement line
    /// (see [match_splits]). Their rows are in none of the other lists.
    pub split: Vec<SplitHintMatch>,
}

/// Counts from a [`HintJoin`]. `ambiguous` is the number of ties, not rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HintJoinCounts {
    pub joined: i64,
    pub unjoined: i64,
    pub unhinted: i64,
    pub ambiguous: i64,
    /// Statement lines matched by a split hint.
    pub split: i64,
}

impl HintJoin {
    pub fn counts(&self) -> HintJoinCounts {
        HintJoinCounts {
            joined: i64::try_from(self.joined.len()).unwrap_or(i64::MAX),
            unjoined: i64::try_from(self.unjoined_hint_ids.len()).unwrap_or(i64::MAX),
            unhinted: i64::try_from(self.unhinted_statement_ids.len()).unwrap_or(i64::MAX),
            ambiguous: i64::try_from(self.ambiguous.len()).unwrap_or(i64::MAX),
            split: i64::try_from(self.split.len()).unwrap_or(i64::MAX),
        }
    }
}

/// Correspond hint-feed observations to statement observations.
///
/// A candidate pair shares the financial account, direction and `amount_minor`,
/// and the absolute Occurred-date difference is at most `window_days`. Posted
/// date is not used. Pairs are ordered by that difference, then the hint's
/// external id, then the statement observation id.
///
/// A connected component is joined only when exactly one maximum assignment
/// exists. That assignment is the one reported, including when a closer date
/// is not part of it. When more than one maximum assignment exists, the
/// component is an ambiguous tie and none of its rows are joined. An id that
/// is not a ULID is ignored. An empty list joins nothing: every financial-account
/// observation is unhinted.
///
/// After the 1:1 join, hint rows with no 1:1 candidate and statement rows with
/// no hint candidate are offered to [match_splits]: several hint rows with the
/// same account, direction, date and payee whose amounts sum exactly to one
/// statement line are a split hint. The payee is compared in memory only.
pub fn hint_join(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    window_days: i64,
) -> Result<HintJoin, Error> {
    let hint_feeds: HashSet<&str> = hint_feed_ids
        .iter()
        .map(String::as_str)
        .filter(|id| is_ulid(id))
        .collect();
    let mut hints = Vec::new();
    let mut statements = Vec::new();
    let mut unjoined = Vec::new();
    let mut unhinted = Vec::new();
    for row in load_live_join_rows(kernel)? {
        let hint = hint_feeds.contains(row.feed_id.as_str());
        let Some(account_id) = row.financial_account_id else {
            if hint {
                unjoined.push((row.external_id, row.id));
            }
            continue;
        };
        let Some(day) = day_index(&row.occurred_date) else {
            if hint {
                unjoined.push((row.external_id, row.id));
            } else {
                unhinted.push(row.id);
            }
            continue;
        };
        let side = JoinSide {
            id: row.id,
            external_id: row.external_id,
            account_id,
            day,
            direction: row.direction,
            amount_minor: row.amount_minor,
            payee: if hint {
                normalize_payee(row.description.as_deref().unwrap_or_default())
            } else {
                String::new()
            },
        };
        if hint {
            hints.push(side);
        } else {
            statements.push(side);
        }
    }
    hints.sort_by(|a, b| {
        a.external_id
            .cmp(&b.external_id)
            .then_with(|| a.id.cmp(&b.id))
    });
    statements.sort_by(|a, b| a.id.cmp(&b.id));

    let mut adjacent: Vec<Vec<Candidate>> = (0..hints.len()).map(|_| Vec::new()).collect();
    for (hint_index, hint) in hints.iter().enumerate() {
        for (statement_index, statement) in statements.iter().enumerate() {
            if hint.account_id != statement.account_id
                || hint.direction != statement.direction
                || hint.amount_minor != statement.amount_minor
            {
                continue;
            }
            let day_difference = (hint.day - statement.day).abs();
            if day_difference <= window_days {
                adjacent[hint_index].push(Candidate {
                    statement: statement_index,
                    day_difference,
                });
            }
        }
        adjacent[hint_index].sort_by(|a, b| {
            a.day_difference
                .cmp(&b.day_difference)
                .then_with(|| statements[a.statement].id.cmp(&statements[b.statement].id))
        });
    }
    let reverse = reverse_candidates(&adjacent, statements.len());
    let mut seen_hints = vec![false; hints.len()];
    let mut seen_statements = vec![false; statements.len()];
    let mut joined = Vec::new();
    let mut ambiguous = Vec::new();
    for start in 0..hints.len() {
        if seen_hints[start] || adjacent[start].is_empty() {
            continue;
        }
        let (hint_nodes, statement_nodes) = walk_component(
            start,
            &adjacent,
            &reverse,
            &mut seen_hints,
            &mut seen_statements,
        );
        match assign_component(
            &hints,
            &statements,
            &adjacent,
            &hint_nodes,
            &statement_nodes,
        ) {
            ComponentAssignment::Joined(pairs) => joined.extend(pairs),
            ComponentAssignment::Ambiguous(tie) => ambiguous.push(tie),
        }
    }
    let split_hints: Vec<SplitHintRow> = hints
        .iter()
        .enumerate()
        .filter(|(index, _)| !seen_hints[*index])
        .map(|(_, h)| SplitHintRow {
            id: h.id.clone(),
            external_id: h.external_id.clone(),
            account_id: h.account_id.clone(),
            day: h.day,
            direction: h.direction.clone(),
            amount_minor: h.amount_minor,
            payee: h.payee.clone(),
        })
        .collect();
    let split_statements: Vec<SplitStatementRow> = statements
        .iter()
        .enumerate()
        .filter(|(index, _)| !seen_statements[*index])
        .map(|(_, s)| SplitStatementRow {
            id: s.id.clone(),
            account_id: s.account_id.clone(),
            day: s.day,
            direction: s.direction.clone(),
            amount_minor: s.amount_minor,
        })
        .collect();
    let splits = match_splits(&split_hints, &split_statements, window_days);
    let mut in_split: HashSet<String> = HashSet::new();
    for found in &splits.matched {
        in_split.extend(found.hint_observation_ids.iter().cloned());
        in_split.insert(found.statement_observation_id.clone());
    }
    for tie in &splits.ties {
        in_split.extend(tie.hint_observation_ids.iter().cloned());
        in_split.extend(tie.statement_observation_ids.iter().cloned());
        let first_external = hints
            .iter()
            .filter(|h| tie.hint_observation_ids.contains(&h.id))
            .map(|h| h.external_id.clone())
            .min()
            .unwrap_or_default();
        let first_statement = tie
            .statement_observation_ids
            .first()
            .cloned()
            .unwrap_or_default();
        ambiguous.push(TieDraft {
            sort_key: (first_external, first_statement),
            tie: tie.clone(),
        });
    }
    for (index, hint) in hints.iter().enumerate() {
        if !seen_hints[index] && !in_split.contains(&hint.id) {
            unjoined.push((hint.external_id.clone(), hint.id.clone()));
        }
    }
    for (index, statement) in statements.iter().enumerate() {
        if !seen_statements[index] && !in_split.contains(&statement.id) {
            unhinted.push(statement.id.clone());
        }
    }
    unjoined.sort();
    unhinted.sort();
    joined.sort_by(|a, b| {
        a.day_difference
            .cmp(&b.day_difference)
            .then_with(|| a.hint_external_id.cmp(&b.hint_external_id))
            .then_with(|| a.statement_id.cmp(&b.statement_id))
    });
    ambiguous.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
    Ok(HintJoin {
        joined: joined
            .into_iter()
            .map(|pair| JoinedHint {
                hint_observation_id: pair.hint_id,
                statement_observation_id: pair.statement_id,
                day_difference: pair.day_difference,
            })
            .collect(),
        unjoined_hint_ids: unjoined.into_iter().map(|(_, id)| id).collect(),
        unhinted_statement_ids: unhinted,
        ambiguous: ambiguous.into_iter().map(|tie| tie.tie).collect(),
        split: splits.matched,
    })
}

// ---------------------------------------------------------------- split hints

/// One hint row offered to [match_splits]. The payee is normalized
/// (lowercase, single spaces) and is only compared, never returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitHintRow {
    pub id: String,
    pub external_id: String,
    pub account_id: String,
    pub day: i64,
    pub direction: String,
    pub amount_minor: i64,
    pub payee: String,
}

/// One statement row offered to [match_splits].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitStatementRow {
    pub id: String,
    pub account_id: String,
    pub day: i64,
    pub direction: String,
    pub amount_minor: i64,
}

/// A split hint: several hint rows that together are one statement line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitHintMatch {
    /// Hint observation ids, ordered by external id, then id.
    pub hint_observation_ids: Vec<String>,
    pub statement_observation_id: String,
    /// Absolute Occurred-date difference, in calendar days.
    pub day_difference: i64,
}

/// What [match_splits] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SplitOutcome {
    pub matched: Vec<SplitHintMatch>,
    /// Split candidates that compete for the same statement lines. Never guessed.
    pub ties: Vec<AmbiguousHintTie>,
}

/// Normalized payee text: lowercase, whitespace collapsed, trimmed.
pub fn normalize_payee(raw: &str) -> String {
    raw.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Match split hints to statement lines. Pure; no SQLite.
///
/// The caller passes only rows the 1:1 join left over, so an exact 1:1 match
/// always wins. A split candidate is every offered hint row with the same
/// account, direction, Occurred date and non-empty payee, at least two rows,
/// each amount positive. Its rows sum (in integer minor units) to its amount;
/// a subset is never tried, so a partial sum never matches. A candidate
/// corresponds to a statement row on the same account and direction with
/// exactly that amount, within window_days. As in the 1:1 join, a connected
/// component is matched only when its maximum assignment is unique; otherwise
/// it is a tie and nothing in it matches.
pub fn match_splits(
    hints: &[SplitHintRow],
    statements: &[SplitStatementRow],
    window_days: i64,
) -> SplitOutcome {
    type BucketKey<'a> = (&'a str, &'a str, i64, &'a str);
    let mut buckets: std::collections::BTreeMap<BucketKey<'_>, Vec<&SplitHintRow>> =
        std::collections::BTreeMap::new();
    for hint in hints.iter().filter(|h| !h.payee.is_empty()) {
        buckets
            .entry((
                hint.account_id.as_str(),
                hint.direction.as_str(),
                hint.day,
                hint.payee.as_str(),
            ))
            .or_default()
            .push(hint);
    }
    let mut candidates: Vec<(Vec<&SplitHintRow>, i64)> = Vec::new();
    for (_, mut rows) in buckets {
        if rows.len() < 2 || rows.iter().any(|row| row.amount_minor <= 0) {
            continue;
        }
        let Some(total) = rows
            .iter()
            .try_fold(0i64, |sum, row| sum.checked_add(row.amount_minor))
        else {
            continue;
        };
        rows.sort_by(|a, b| {
            a.external_id
                .cmp(&b.external_id)
                .then_with(|| a.id.cmp(&b.id))
        });
        candidates.push((rows, total));
    }
    candidates
        .sort_by(|a, b| (&a.0[0].external_id, &a.0[0].id).cmp(&(&b.0[0].external_id, &b.0[0].id)));
    let mut order: Vec<&SplitStatementRow> = statements.iter().collect();
    order.sort_by(|a, b| a.id.cmp(&b.id));
    let adjacent: Vec<Vec<usize>> = candidates
        .iter()
        .map(|(rows, total)| {
            let first = rows[0];
            order
                .iter()
                .enumerate()
                .filter(|(_, s)| {
                    s.account_id == first.account_id
                        && s.direction == first.direction
                        && s.amount_minor == *total
                        && (s.day - first.day).abs() <= window_days
                })
                .map(|(index, _)| index)
                .collect()
        })
        .collect();
    let mut outcome = SplitOutcome::default();
    let mut seen_left = vec![false; candidates.len()];
    let mut seen_right = vec![false; order.len()];
    for start in 0..candidates.len() {
        if seen_left[start] || adjacent[start].is_empty() {
            continue;
        }
        // Connected component over candidates and statement rows.
        let (mut lefts, mut rights) = (vec![start], Vec::new());
        seen_left[start] = true;
        let mut cursor = 0;
        while cursor < lefts.len() {
            let left = lefts[cursor];
            cursor += 1;
            for &right in &adjacent[left] {
                if !seen_right[right] {
                    seen_right[right] = true;
                    rights.push(right);
                    for (other, list) in adjacent.iter().enumerate() {
                        if !seen_left[other] && list.contains(&right) {
                            seen_left[other] = true;
                            lefts.push(other);
                        }
                    }
                }
            }
        }
        lefts.sort_unstable();
        rights.sort_unstable();
        let local: Vec<Vec<usize>> = lefts
            .iter()
            .map(|&left| {
                adjacent[left]
                    .iter()
                    .filter_map(|right| rights.iter().position(|r| r == right))
                    .collect()
            })
            .collect();
        match unique_maximum_matching(&local, rights.len()) {
            Some(pairs) => {
                for (left, right) in pairs {
                    let (rows, _) = &candidates[lefts[left]];
                    let statement = order[rights[right]];
                    outcome.matched.push(SplitHintMatch {
                        hint_observation_ids: rows.iter().map(|row| row.id.clone()).collect(),
                        statement_observation_id: statement.id.clone(),
                        day_difference: (statement.day - rows[0].day).abs(),
                    });
                }
            }
            None => {
                let mut hint_ids: Vec<(String, String)> = lefts
                    .iter()
                    .flat_map(|&left| {
                        candidates[left]
                            .0
                            .iter()
                            .map(|row| (row.external_id.clone(), row.id.clone()))
                    })
                    .collect();
                hint_ids.sort();
                outcome.ties.push(AmbiguousHintTie {
                    hint_observation_ids: hint_ids.into_iter().map(|(_, id)| id).collect(),
                    statement_observation_ids: rights
                        .iter()
                        .map(|&right| order[right].id.clone())
                        .collect(),
                });
            }
        }
    }
    outcome.matched.sort_by(|a, b| {
        a.day_difference
            .cmp(&b.day_difference)
            .then_with(|| a.statement_observation_id.cmp(&b.statement_observation_id))
    });
    outcome
}

/// One hint row's amount and Monarch category, for a split's anticipated legs.
/// The category is the hint text the owner saw in Monarch; no description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintLegFact {
    pub id: String,
    pub amount_minor: i64,
    pub currency: String,
    pub category: String,
}

/// Amount, currency and Monarch category of hint observations, in the order
/// asked. Non-ULID and unknown ids are skipped. Reads no description.
pub fn hint_leg_facts(
    kernel: &Kernel,
    observation_ids: &[String],
) -> Result<Vec<HintLegFact>, Error> {
    let mut out = Vec::new();
    let mut statement = kernel
        .connection()
        .prepare(
            "SELECT id, amount_minor, currency,
                    COALESCE(json_extract(payload_json, '$.columns.Category'), '')
             FROM observation_current WHERE id = ?1",
        )
        .map_err(read_err)?;
    for id in observation_ids.iter().filter(|id| is_ulid(id)) {
        let mut rows = statement
            .query_map([id], |row| {
                Ok(HintLegFact {
                    id: row.get(0)?,
                    amount_minor: row.get(1)?,
                    currency: row.get(2)?,
                    category: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                })
            })
            .map_err(read_err)?;
        if let Some(row) = rows.next() {
            out.push(row.map_err(read_err)?);
        }
    }
    Ok(out)
}

struct LiveJoinRow {
    id: String,
    feed_id: String,
    external_id: String,
    financial_account_id: Option<String>,
    occurred_date: String,
    direction: String,
    amount_minor: i64,
    /// In memory only, to compare split payees. Never returned or logged.
    description: Option<String>,
}

struct JoinSide {
    id: String,
    external_id: String,
    account_id: String,
    day: i64,
    direction: String,
    amount_minor: i64,
    payee: String,
}

struct Candidate {
    statement: usize,
    day_difference: i64,
}

struct PairDraft {
    day_difference: i64,
    hint_external_id: String,
    hint_id: String,
    statement_id: String,
}

struct TieDraft {
    sort_key: (String, String),
    tie: AmbiguousHintTie,
}

enum ComponentAssignment {
    Joined(Vec<PairDraft>),
    Ambiguous(TieDraft),
}

fn load_live_join_rows(kernel: &Kernel) -> Result<Vec<LiveJoinRow>, Error> {
    let connection = kernel.connection();
    let mut statement = connection
        .prepare(
            "SELECT c.id, c.feed_id, c.external_id, c.financial_account_id,
                    c.occurred_date, c.direction, c.amount_minor, c.description
             FROM observation_current c
             JOIN observations o ON o.id = c.id
             WHERE o.corroborates_id IS NULL
               AND NOT EXISTS (
                   SELECT 1 FROM observation_voids v WHERE v.observation_id = o.id
               )",
        )
        .map_err(read_err)?;
    let rows = statement
        .query_map([], |row| {
            Ok(LiveJoinRow {
                id: row.get(0)?,
                feed_id: row.get(1)?,
                external_id: row.get(2)?,
                financial_account_id: row.get(3)?,
                occurred_date: row.get(4)?,
                direction: row.get(5)?,
                amount_minor: row.get(6)?,
                description: row.get(7)?,
            })
        })
        .map_err(read_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(read_err)
}

fn day_index(date: &str) -> Option<i64> {
    crate::v2::chain::days_apart("1970-01-01", date)
}

fn reverse_candidates(adjacent: &[Vec<Candidate>], statement_count: usize) -> Vec<Vec<usize>> {
    let mut reverse = vec![Vec::new(); statement_count];
    for (hint, candidates) in adjacent.iter().enumerate() {
        for candidate in candidates {
            reverse[candidate.statement].push(hint);
        }
    }
    reverse
}

fn walk_component(
    start: usize,
    adjacent: &[Vec<Candidate>],
    reverse: &[Vec<usize>],
    seen_hints: &mut [bool],
    seen_statements: &mut [bool],
) -> (Vec<usize>, Vec<usize>) {
    let mut hint_nodes = Vec::new();
    let mut statement_nodes = Vec::new();
    let mut stack = vec![ComponentNode::Hint(start)];
    while let Some(node) = stack.pop() {
        match node {
            ComponentNode::Hint(hint) => {
                if seen_hints[hint] {
                    continue;
                }
                seen_hints[hint] = true;
                hint_nodes.push(hint);
                for candidate in &adjacent[hint] {
                    stack.push(ComponentNode::Statement(candidate.statement));
                }
            }
            ComponentNode::Statement(statement) => {
                if seen_statements[statement] {
                    continue;
                }
                seen_statements[statement] = true;
                statement_nodes.push(statement);
                for &hint in &reverse[statement] {
                    stack.push(ComponentNode::Hint(hint));
                }
            }
        }
    }
    (hint_nodes, statement_nodes)
}

enum ComponentNode {
    Hint(usize),
    Statement(usize),
}

fn assign_component(
    hints: &[JoinSide],
    statements: &[JoinSide],
    adjacent: &[Vec<Candidate>],
    hint_nodes: &[usize],
    statement_nodes: &[usize],
) -> ComponentAssignment {
    let mut statement_local = vec![None; statements.len()];
    for (local, &global) in statement_nodes.iter().enumerate() {
        statement_local[global] = Some(local);
    }
    let local_adjacent: Vec<Vec<usize>> = hint_nodes
        .iter()
        .map(|&hint| {
            adjacent[hint]
                .iter()
                .filter_map(|candidate| statement_local[candidate.statement])
                .collect()
        })
        .collect();
    if let Some(pairs) = unique_maximum_matching(&local_adjacent, statement_nodes.len()) {
        let joined = pairs
            .into_iter()
            .map(|(local_hint, local_statement)| {
                let hint = &hints[hint_nodes[local_hint]];
                let statement_index = statement_nodes[local_statement];
                let day_difference = adjacent[hint_nodes[local_hint]]
                    .iter()
                    .find(|candidate| candidate.statement == statement_index)
                    .map(|candidate| candidate.day_difference)
                    .unwrap_or(0);
                PairDraft {
                    day_difference,
                    hint_external_id: hint.external_id.clone(),
                    hint_id: hint.id.clone(),
                    statement_id: statements[statement_index].id.clone(),
                }
            })
            .collect();
        return ComponentAssignment::Joined(joined);
    }
    let mut hint_keys: Vec<(String, String)> = hint_nodes
        .iter()
        .map(|&index| (hints[index].external_id.clone(), hints[index].id.clone()))
        .collect();
    hint_keys.sort();
    let mut statement_ids: Vec<String> = statement_nodes
        .iter()
        .map(|&index| statements[index].id.clone())
        .collect();
    statement_ids.sort();
    let sort_key = (
        hint_keys
            .first()
            .map(|(external_id, _)| external_id.clone())
            .unwrap_or_default(),
        statement_ids.first().cloned().unwrap_or_default(),
    );
    ComponentAssignment::Ambiguous(TieDraft {
        sort_key,
        tie: AmbiguousHintTie {
            hint_observation_ids: hint_keys.into_iter().map(|(_, id)| id).collect(),
            statement_observation_ids: statement_ids,
        },
    })
}

/// The unique maximum matching, as `(left, right)` pairs, when there is exactly one.
///
/// A closer date does not win when it is not part of that matching. A component
/// whose maximum matching is not unique returns `None` (a tie, never a guess).
fn unique_maximum_matching(
    adjacent: &[Vec<usize>],
    right_count: usize,
) -> Option<Vec<(usize, usize)>> {
    if adjacent.is_empty() || right_count == 0 {
        return None;
    }
    let match_right = maximum_matching(adjacent, right_count);
    if !maximum_matching_is_unique(adjacent, &match_right) {
        return None;
    }
    let pairs: Vec<(usize, usize)> = match_right
        .iter()
        .enumerate()
        .filter_map(|(right, left)| left.map(|left| (left, right)))
        .collect();
    if pairs.len() != adjacent.len() || pairs.len() != right_count {
        return None;
    }
    Some(pairs)
}

fn maximum_matching(adjacent: &[Vec<usize>], right_count: usize) -> Vec<Option<usize>> {
    fn search(
        left: usize,
        adjacent: &[Vec<usize>],
        match_right: &mut [Option<usize>],
        seen: &mut [bool],
    ) -> bool {
        for &right in &adjacent[left] {
            if seen[right] {
                continue;
            }
            seen[right] = true;
            let free = match match_right[right] {
                Some(partner) => search(partner, adjacent, match_right, seen),
                None => true,
            };
            if free {
                match_right[right] = Some(left);
                return true;
            }
        }
        false
    }

    let mut match_right = vec![None; right_count];
    for left in 0..adjacent.len() {
        let mut seen = vec![false; right_count];
        search(left, adjacent, &mut match_right, &mut seen);
    }
    match_right
}

/// Another maximum matching exists when an alternating cycle does, or an
/// alternating path can start at an unmatched vertex and end on the same side.
fn maximum_matching_is_unique(adjacent: &[Vec<usize>], match_right: &[Option<usize>]) -> bool {
    let left_count = adjacent.len();
    let right_count = match_right.len();
    let mut match_left = vec![None; left_count];
    for (right, left) in match_right.iter().enumerate() {
        if let Some(left) = left {
            match_left[*left] = Some(right);
        }
    }
    let mut directed = vec![Vec::new(); left_count + right_count];
    for (left, rights) in adjacent.iter().enumerate() {
        for &right in rights {
            if match_left[left] == Some(right) {
                directed[left_count + right].push(left);
            } else {
                directed[left].push(left_count + right);
            }
        }
    }
    if has_directed_cycle(&directed) {
        return false;
    }
    for (left, partner) in match_left.iter().enumerate() {
        if partner.is_some() {
            continue;
        }
        let seen = reachable(&directed, left);
        if (0..left_count).any(|other| other != left && seen[other]) {
            return false;
        }
    }
    let reversed = reverse_directed(&directed);
    for (right, partner) in match_right.iter().enumerate() {
        if partner.is_some() {
            continue;
        }
        let seen = reachable(&reversed, left_count + right);
        if (0..right_count).any(|other| other != right && seen[left_count + other]) {
            return false;
        }
    }
    true
}

fn reverse_directed(graph: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut reversed = vec![Vec::new(); graph.len()];
    for (from, tos) in graph.iter().enumerate() {
        for &to in tos {
            reversed[to].push(from);
        }
    }
    reversed
}

fn reachable(graph: &[Vec<usize>], start: usize) -> Vec<bool> {
    let mut seen = vec![false; graph.len()];
    let mut stack = vec![start];
    seen[start] = true;
    while let Some(node) = stack.pop() {
        for &next in &graph[node] {
            if !seen[next] {
                seen[next] = true;
                stack.push(next);
            }
        }
    }
    seen
}

fn has_directed_cycle(graph: &[Vec<usize>]) -> bool {
    fn visit(node: usize, graph: &[Vec<usize>], color: &mut [u8]) -> bool {
        color[node] = 1;
        for &next in &graph[node] {
            if color[next] == 1 || (color[next] == 0 && visit(next, graph, color)) {
                return true;
            }
        }
        color[node] = 2;
        false
    }

    let mut color = vec![0u8; graph.len()];
    (0..graph.len()).any(|node| color[node] == 0 && visit(node, graph, &mut color))
}

/// Register the hint-feed posting backstop when the application has a hint feed id.
/// An empty list, or ids that are not ULIDs, registers nothing.
pub fn register_hint_feed_check(kernel: &mut Kernel, hint_feed_ids: &[String]) {
    let check = HintFeedPostingCheck::new(hint_feed_ids.iter().cloned());
    if check.feed_ids.is_empty() {
        return;
    }
    kernel.register_doctor_check(Box::new(check));
}

/// Doctor backstop: no posting may link a hint-feed Observation.
/// The feed ids come from the application's config. Severity is `import`
/// (fails doctor, does not freeze) because the role is not a kernel column.
pub struct HintFeedPostingCheck {
    feed_ids: Vec<String>,
}

impl HintFeedPostingCheck {
    pub fn new(feed_ids: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            feed_ids: feed_ids
                .into_iter()
                .map(Into::into)
                .filter(|id| is_ulid(id))
                .collect(),
        }
    }
}

/// Payloads for `append_event_with` / `correct_event_with`.
pub fn observation_links(links: Vec<ObservationLink>) -> ParticipantPayloads {
    let mut payloads = ParticipantPayloads::new();
    if !links.is_empty() {
        payloads.insert(PARTICIPANT_ID, ParticipantPayload::new(links));
    }
    payloads
}

impl Transaction<'_> {
    pub fn ensure_feed(&mut self, feed: NewFeed) -> Result<String, Error> {
        self.ensure_open()?;
        if !matches!(
            feed.kind.as_str(),
            "monarch_csv" | "bankstmt_json" | "manual"
        ) {
            return Err(
                self.fail(Error::new(Code::InvalidShape, &[], vec![]).with_token("feed_kind"))
            );
        }
        if feed.name.is_empty() {
            return Err(self.fail(Error::new(Code::InvalidShape, &[], vec![])));
        }
        let id = self.allocate(feed.id.clone())?;
        let kind = feed.kind.clone();
        let name = feed.name.clone();
        self.with_participant(PARTICIPANT_ID, true, |tx| {
            if let Some((stored_kind, stored_name)) =
                tx.query_optional("SELECT kind, name FROM feeds WHERE id = ?1", [&id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
            {
                if stored_kind == kind && stored_name == name {
                    return Ok(());
                }
                return Err(Error::new(Code::DuplicateId, &[], vec![id.clone()]));
            }
            tx.insert_row(
                "feeds",
                &id,
                "INSERT INTO feeds(id, kind, name) VALUES (?1, ?2, ?3)",
                params![id, kind, name],
            )?;
            Ok(())
        })?;
        Ok(id)
    }

    pub fn import_observations(&mut self, batch: ImportBatch) -> Result<ImportOutcome, Error> {
        self.ensure_open()?;
        if !is_ulid(&batch.feed_id) {
            return Err(self.fail(Error::new(Code::InvalidId, &[], vec![])));
        }
        if batch.importer_id.is_empty() || batch.importer_version.is_empty() {
            return Err(self.fail(Error::new(Code::InvalidShape, &[], vec![])));
        }
        let mut allocated = Vec::with_capacity(batch.rows.len());
        let mut revision_ids = Vec::with_capacity(batch.rows.len());
        for row in &batch.rows {
            allocated.push(self.allocate(row.id.clone())?);
            revision_ids.push(self.allocate(None)?);
        }
        let run_id = self.allocate(None)?;
        let work = self.with_participant(PARTICIPANT_ID, true, |tx| {
            stage_import(tx, &batch, &allocated, &revision_ids, &run_id)
        })?;
        for subject in work.subjects {
            self.note_subject(subject)?;
        }
        Ok(work.outcome)
    }

    /// Tombstone the observation. Live links to it end. Kernel events and lines stay.
    pub fn void_observation(&mut self, observation_id: &str, reason: &str) -> Result<(), Error> {
        self.ensure_open()?;
        if !is_ulid(observation_id) {
            return Err(self.fail(Error::new(Code::InvalidId, &[], vec![])));
        }
        if !matches!(reason, "duplicate" | "extraction_error" | "other") {
            return Err(
                self.fail(Error::new(Code::InvalidShape, &[], vec![]).with_token("void_reason"))
            );
        }
        let present = match scalar(
            self.db(),
            "SELECT count(*) FROM observations WHERE id = ?1",
            observation_id,
        ) {
            Ok(count) => count,
            Err(err) => return Err(self.fail(map_sql(err, SqlSite::Read))),
        };
        if present == 0 {
            return Err(self.fail(Error::new(
                Code::UnknownTarget,
                &[],
                vec![observation_id.to_string()],
            )));
        }
        let voided = match scalar(
            self.db(),
            "SELECT count(*) FROM observation_voids WHERE observation_id = ?1",
            observation_id,
        ) {
            Ok(count) => count,
            Err(err) => return Err(self.fail(map_sql(err, SqlSite::Read))),
        };
        if voided > 0 {
            return Err(self.fail(Error::new(
                Code::ObservationAlreadyVoided,
                &[],
                vec![observation_id.to_string()],
            )));
        }
        let void_id = self.allocate(None)?;
        let observation_id = observation_id.to_string();
        let reason = reason.to_string();
        self.with_participant(PARTICIPANT_ID, true, |tx| {
            let commit_id = tx.commit_id().to_string();
            let recorded_at = tx.recorded_at().to_string();
            tx.insert_row(
                "observation_voids",
                &void_id,
                "INSERT INTO observation_voids(id, observation_id, reason, commit_id, recorded_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![void_id, observation_id, reason, commit_id, recorded_at],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    pub fn put_evidence(&mut self, evidence: NewEvidence) -> Result<EvidenceRecord, Error> {
        self.ensure_open()?;
        let hash = sha256_hex(&evidence.bytes);
        let size = i64::try_from(evidence.bytes.len())
            .map_err(|_| self.fail(Error::new(Code::InvalidShape, &[], vec![])))?;
        let dir = evidence_dir_of(self)?;
        stage_bytes(&dir, &hash, &evidence.bytes).map_err(|err| self.fail(err))?;
        let document_id = self.allocate(None)?;
        let filename = evidence.filename.clone();
        let media_type = evidence.media_type.clone();
        self.with_participant(PARTICIPANT_ID, true, |tx| {
            let recorded_at = tx.recorded_at().to_string();
            let stored = tx.query_optional(
                "SELECT size_bytes FROM evidence_objects WHERE sha256 = ?1",
                [&hash],
                |row| row.get::<_, i64>(0),
            )?;
            if let Some(stored_size) = stored {
                if stored_size != size {
                    return Err(Error::new(Code::EvidenceHashMismatch, &[], vec![]));
                }
            } else {
                tx.insert_row(
                    "evidence_objects",
                    &hash,
                    "INSERT INTO evidence_objects(sha256, size_bytes, recorded_at)
                     VALUES (?1, ?2, ?3)",
                    params![hash, size, recorded_at],
                )?;
            }
            tx.insert_row(
                "evidence_documents",
                &document_id,
                "INSERT INTO evidence_documents(id, sha256, filename, media_type, recorded_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![document_id, hash, filename, media_type, recorded_at],
            )?;
            Ok(())
        })?;
        Ok(EvidenceRecord { hash, document_id })
    }

    pub fn link_evidence(
        &mut self,
        document_id: &str,
        target: EvidenceTarget,
    ) -> Result<String, Error> {
        self.ensure_open()?;
        if !is_ulid(document_id) {
            return Err(self.fail(Error::new(Code::InvalidId, &[], vec![])));
        }
        let (event_id, observation_id, target_sql) = match &target {
            EvidenceTarget::Event(id) => {
                require_ulid_target(self, id)?;
                (
                    Some(id.clone()),
                    None,
                    "SELECT count(*) FROM accounting_events WHERE id = ?1",
                )
            }
            EvidenceTarget::Observation(id) => {
                require_ulid_target(self, id)?;
                (
                    None,
                    Some(id.clone()),
                    "SELECT count(*) FROM observations WHERE id = ?1",
                )
            }
        };
        let documents = match scalar(
            self.db(),
            "SELECT count(*) FROM evidence_documents WHERE id = ?1",
            document_id,
        ) {
            Ok(count) => count,
            Err(err) => return Err(self.fail(map_sql(err, SqlSite::Read))),
        };
        if documents == 0 {
            return Err(self.fail(Error::new(
                Code::UnknownTarget,
                &[],
                vec![document_id.to_string()],
            )));
        }
        let target_id = event_id
            .clone()
            .unwrap_or_else(|| observation_id.clone().unwrap_or_default());
        let targets = match scalar(self.db(), target_sql, &target_id) {
            Ok(count) => count,
            Err(err) => return Err(self.fail(map_sql(err, SqlSite::Read))),
        };
        if targets == 0 {
            return Err(self.fail(Error::new(Code::UnknownTarget, &[], vec![target_id])));
        }
        let link_id = self.allocate(None)?;
        let document_id = document_id.to_string();
        self.with_participant(PARTICIPANT_ID, true, |tx| {
            let commit_id = tx.commit_id().to_string();
            tx.insert_row(
                "evidence_links",
                &link_id,
                "INSERT INTO evidence_links(id, document_id, event_id, observation_id, commit_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![link_id, document_id, event_id, observation_id, commit_id],
            )?;
            Ok(())
        })?;
        Ok(link_id)
    }
}

struct ImportWork {
    outcome: ImportOutcome,
    subjects: Vec<Subject>,
}

fn stage_import(
    tx: &mut ContextTx<'_>,
    batch: &ImportBatch,
    allocated: &[String],
    revision_ids: &[String],
    run_id: &str,
) -> Result<ImportWork, Error> {
    let feed = tx.query_optional(
        "SELECT count(*) FROM feeds WHERE id = ?1",
        [&batch.feed_id],
        |row| row.get::<_, i64>(0),
    )?;
    if feed.unwrap_or(0) == 0 {
        return Err(Error::new(
            Code::UnknownTarget,
            &[],
            vec![batch.feed_id.clone()],
        ));
    }
    if let Some(document_id) = &batch.document_id {
        if !is_ulid(document_id) {
            return Err(Error::new(Code::InvalidId, &[], vec![]));
        }
        let found = tx.query_row(
            "SELECT count(*) FROM evidence_documents WHERE id = ?1",
            [document_id],
            |row| row.get::<_, i64>(0),
        )?;
        if found == 0 {
            return Err(Error::new(
                Code::UnknownTarget,
                &[],
                vec![document_id.clone()],
            ));
        }
    }
    let mut inserted_ids = Vec::new();
    let mut revisions = Vec::new();
    let mut observation_ids = Vec::with_capacity(batch.rows.len());
    let mut subjects = Vec::new();
    for (index, (row, new_id)) in batch.rows.iter().zip(allocated.iter()).enumerate() {
        check_row(tx, row, new_id)?;
        let account_id = row
            .cross_check_account_id
            .as_deref()
            .unwrap_or(row.financial_account_id.as_str());
        if let Some(stored) = stored_observation(tx, &batch.feed_id, &row.external_id, account_id)?
        {
            if stored.voided || stored.row_hash == row.row_hash {
                subjects.push(Subject::Observation {
                    feed_id: batch.feed_id.clone(),
                    external_id: row.external_id.clone(),
                    commit_id: stored.commit_id,
                    seq: stored.seq,
                });
                observation_ids.push(stored.id);
                continue;
            }
            observation_ids.push(stored.id.clone());
            revisions.push((revision_ids[index].clone(), stored.id, row));
            continue;
        }
        inserted_ids.push((new_id.clone(), row));
        observation_ids.push(new_id.clone());
    }
    let import_run_id = if inserted_ids.is_empty() && revisions.is_empty() {
        None
    } else {
        let commit_id = tx.commit_id().to_string();
        let recorded_at = tx.recorded_at().to_string();
        tx.insert_row(
            "import_runs",
            run_id,
            "INSERT INTO import_runs(
                id, feed_id, document_id, importer_id, importer_version, commit_id, recorded_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                run_id,
                batch.feed_id,
                batch.document_id,
                batch.importer_id,
                batch.importer_version,
                commit_id,
                recorded_at
            ],
        )?;
        for (id, row) in &inserted_ids {
            insert_observation(tx, id, &batch.feed_id, run_id, row)?;
        }
        for (id, observation_id, row) in &revisions {
            insert_revision(tx, id, observation_id, run_id, row)?;
        }
        Some(run_id.to_string())
    };
    Ok(ImportWork {
        outcome: ImportOutcome {
            import_run_id,
            inserted: u32::try_from(inserted_ids.len()).unwrap_or(u32::MAX),
            revised: u32::try_from(revisions.len()).unwrap_or(u32::MAX),
            observation_ids,
        },
        subjects,
    })
}

fn check_row(tx: &ContextTx<'_>, row: &ObservationInput, new_id: &str) -> Result<(), Error> {
    if row.external_id.is_empty() || row.external_id.contains('\n') {
        return Err(Error::new(Code::InvalidShape, &[], vec![]));
    }
    if !is_hash(&row.row_hash) {
        return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("hash"));
    }
    if !matches!(row.direction.as_str(), "inflow" | "outflow") {
        return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("observation_direction"));
    }
    if row.amount_minor <= 0 {
        return Err(Error::new(Code::InvalidMoney, &[], vec![]));
    }
    if row.cross_check_account_id.is_some() {
        check_cross_check(tx, row)?;
    } else if !is_ulid(&row.financial_account_id) {
        return Err(Error::new(Code::InvalidId, &[], vec![]));
    }
    if !date_ok(tx, &row.occurred_date)? {
        return Err(Error::new(Code::InvalidDate, &[], vec![]));
    }
    if let Some(posted) = &row.posted_date {
        if !date_ok(tx, posted)? {
            return Err(Error::new(Code::InvalidDate, &[], vec![]));
        }
    }
    let json_ok: i64 = tx.query_row("SELECT json_valid(?1)", [&row.payload_json], |r| r.get(0))?;
    if json_ok != 1 {
        return Err(Error::new(Code::InvalidShape, &[], vec![]));
    }
    if row.cross_check_account_id.is_some() {
        return Ok(());
    }
    let account_currency = tx.query_optional(
        "SELECT currency FROM financial_accounts WHERE id = ?1",
        [&row.financial_account_id],
        |r| r.get::<_, String>(0),
    )?;
    let Some(account_currency) = account_currency else {
        return Err(Error::new(
            Code::UnknownTarget,
            &[],
            vec![row.financial_account_id.clone()],
        ));
    };
    if account_currency != row.currency {
        return Err(Error::new(
            Code::CurrencyMismatch,
            &["INV-005"],
            vec![row.financial_account_id.clone()],
        ));
    }
    if let Some(corroborates) = &row.corroborates_id {
        if corroborates == new_id || !is_ulid(corroborates) {
            return Err(Error::new(
                Code::CorroborationMismatch,
                &["ADR 0007"],
                vec![corroborates.clone()],
            ));
        }
        let other = tx.query_optional(
            "SELECT financial_account_id FROM observations WHERE id = ?1",
            [corroborates],
            |r| r.get::<_, String>(0),
        )?;
        let Some(other_account) = other else {
            return Err(Error::new(
                Code::UnknownTarget,
                &[],
                vec![corroborates.clone()],
            ));
        };
        if other_account != row.financial_account_id {
            return Err(Error::new(
                Code::CorroborationMismatch,
                &["ADR 0007"],
                vec![corroborates.clone(), row.financial_account_id.clone()],
            ));
        }
    }
    Ok(())
}

fn financial_binding(financial_account_id: &str, cross_check: bool) -> Option<&str> {
    if cross_check {
        None
    } else {
        Some(financial_account_id)
    }
}

fn check_cross_check(tx: &ContextTx<'_>, row: &ObservationInput) -> Result<(), Error> {
    if !row.financial_account_id.is_empty() {
        return Err(Error::new(Code::InvalidShape, &[], vec![]));
    }
    let Some(cross_id) = &row.cross_check_account_id else {
        return Err(Error::new(Code::InvalidShape, &[], vec![]));
    };
    if !is_ulid(cross_id) {
        return Err(Error::new(Code::InvalidId, &[], vec![]));
    }
    if row.currency != "USD" {
        return Err(Error::new(Code::CurrencyMismatch, &["INV-005"], vec![]));
    }
    let found = tx.query_optional(
        "SELECT id FROM cross_check_accounts WHERE id = ?1 AND role = 'payroll'",
        [cross_id.as_str()],
        |r| r.get::<_, String>(0),
    )?;
    if found.is_none() {
        return Err(Error::new(Code::UnknownTarget, &[], vec![]));
    }
    Ok(())
}

fn stored_observation(
    tx: &ContextTx<'_>,
    feed_id: &str,
    external_id: &str,
    financial_account_id: &str,
) -> Result<Option<StoredObservation>, Error> {
    tx.query_optional(
        STORED_OBSERVATION_SQL,
        params![feed_id, external_id, financial_account_id],
        map_stored_observation,
    )
}

fn insert_revision(
    tx: &mut ContextTx<'_>,
    id: &str,
    observation_id: &str,
    run_id: &str,
    row: &ObservationInput,
) -> Result<(), Error> {
    let commit_id = tx.commit_id().to_string();
    let recorded_at = tx.recorded_at().to_string();
    tx.insert_row(
        "observation_revisions",
        id,
        "INSERT INTO observation_revisions(
            id, observation_id, import_run_id, occurred_date, posted_date, direction,
            amount_minor, currency, description, row_hash, payload_json, commit_id, recorded_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            id,
            observation_id,
            run_id,
            row.occurred_date,
            row.posted_date,
            row.direction,
            row.amount_minor,
            row.currency,
            row.description,
            row.row_hash,
            row.payload_json,
            commit_id,
            recorded_at
        ],
    )
}

fn insert_observation(
    tx: &mut ContextTx<'_>,
    id: &str,
    feed_id: &str,
    run_id: &str,
    row: &ObservationInput,
) -> Result<(), Error> {
    let commit_id = tx.commit_id().to_string();
    let recorded_at = tx.recorded_at().to_string();
    tx.insert_row(
        "observations",
        id,
        "INSERT INTO observations(
            id, feed_id, external_id, import_run_id, financial_account_id,
            cross_check_account_id, occurred_date, posted_date, direction, amount_minor, currency,
            description, row_hash, payload_json, corroborates_id, commit_id, recorded_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            id,
            feed_id,
            row.external_id,
            run_id,
            financial_binding(
                &row.financial_account_id,
                row.cross_check_account_id.is_some()
            ),
            row.cross_check_account_id,
            row.occurred_date,
            row.posted_date,
            row.direction,
            row.amount_minor,
            row.currency,
            row.description,
            row.row_hash,
            row.payload_json,
            row.corroborates_id,
            commit_id,
            recorded_at
        ],
    )
}

fn link_posting(
    tx: &mut ContextTx<'_>,
    posting_id: &str,
    observation_id: &str,
) -> Result<(), Error> {
    if !is_ulid(observation_id) {
        return Err(Error::new(Code::InvalidId, &[], vec![]));
    }
    let posting = tx.query_optional(
        "SELECT a.financial_account_id, p.amount_minor, p.currency, p.side
         FROM journal_postings p
         JOIN ledger_accounts a ON a.id = p.ledger_account_id
         WHERE p.id = ?1",
        [posting_id],
        |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        },
    )?;
    let Some((account, amount, currency, side)) = posting else {
        return Err(Error::new(
            Code::UnknownTarget,
            &[],
            vec![posting_id.to_string()],
        ));
    };
    let observation = tx.query_optional(
        "SELECT financial_account_id, amount_minor, currency, direction,
                EXISTS(SELECT 1 FROM observation_voids v WHERE v.observation_id = o.id)
         FROM observation_current o WHERE o.id = ?1",
        [observation_id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
            ))
        },
    )?;
    let Some((obs_account, obs_amount, obs_currency, direction, voided)) = observation else {
        return Err(Error::new(
            Code::UnknownTarget,
            &[],
            vec![observation_id.to_string()],
        ));
    };
    if voided != 0 {
        return Err(Error::new(
            Code::VoidedObservation,
            &["ADR 0002"],
            vec![observation_id.to_string()],
        ));
    }
    let expected_side = if direction == "inflow" {
        "debit"
    } else {
        "credit"
    };
    if account.as_deref() != Some(obs_account.as_str())
        || amount != obs_amount
        || currency != obs_currency
        || side != expected_side
    {
        return Err(Error::new(
            Code::ObservationMismatch,
            &["INV-007"],
            vec![posting_id.to_string(), observation_id.to_string()],
        ));
    }
    tx.insert_row(
        "posting_observations",
        observation_id,
        "INSERT INTO posting_observations(posting_id, observation_id) VALUES (?1, ?2)",
        params![posting_id, observation_id],
    )
}

fn reject_double_consumed(tx: &ContextTx<'_>, set: &CommitStagedSet) -> Result<(), Error> {
    let mut seen = Vec::new();
    for row in &set.own_rows {
        if row.table != "posting_observations" || seen.contains(&row.row_id) {
            continue;
        }
        seen.push(row.row_id.clone());
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM posting_observations po
             JOIN journal_postings p ON p.id = po.posting_id
             JOIN accounting_events e ON e.id = p.event_id
             WHERE po.observation_id = ?1
               AND e.superseded_by IS NULL
               AND e.reverses_id IS NULL
               AND NOT EXISTS (
                 SELECT 1 FROM observation_voids v WHERE v.observation_id = po.observation_id
               )",
            [&row.row_id],
            |r| r.get(0),
        )?;
        if count > 1 {
            return Err(Error::new(
                Code::ObservationDoubleConsumed,
                &["INV-007"],
                vec![row.row_id.clone()],
            ));
        }
    }
    Ok(())
}

fn reject_missing_repost(tx: &ContextTx<'_>) -> Result<(), Error> {
    let missing: i64 = tx.query_row(
        "SELECT count(*) FROM settlement_group_states s
         JOIN settlement_group_states prev
           ON prev.group_id = s.group_id AND prev.seq = s.seq - 1 AND prev.state = 'reconciled'
         JOIN settlement_postings sp ON sp.group_id = s.group_id
         JOIN posting_observations po ON po.posting_id = sp.posting_id
         WHERE s.commit_id = ?1 AND s.state = 'dissolved'
           AND NOT EXISTS (
             SELECT 1 FROM observation_voids v WHERE v.observation_id = po.observation_id
           )
           AND NOT EXISTS (
             SELECT 1 FROM posting_observations po2
             JOIN journal_postings p2 ON p2.id = po2.posting_id
             JOIN accounting_events e2 ON e2.id = p2.event_id
             WHERE po2.observation_id = po.observation_id
               AND e2.superseded_by IS NULL
               AND e2.reverses_id IS NULL
           )",
        [tx.commit_id()],
        |row| row.get(0),
    )?;
    if missing > 0 {
        return Err(Error::new(
            Code::DissolveWithoutRepost,
            &["ADR 0006"],
            vec![],
        ));
    }
    Ok(())
}

fn evidence_dir_of(tx: &Transaction<'_>) -> Result<PathBuf, Error> {
    tx.downcast_participant::<ObservationImport>()
        .map(|import| import.evidence_dir.clone())
        .ok_or_else(|| {
            Error::new(
                Code::UnknownTarget,
                &["ADR 0011"],
                vec![PARTICIPANT_ID.to_string()],
            )
        })
}

fn stage_bytes(dir: &Path, hash: &str, bytes: &[u8]) -> Result<(), Error> {
    std::fs::create_dir_all(dir).map_err(|_| Error::new(Code::StorageFault, &[], vec![]))?;
    let path = dir.join(hash);
    if path.is_file() {
        let existing =
            std::fs::read(&path).map_err(|_| Error::new(Code::StorageFault, &[], vec![]))?;
        if existing.as_slice() != bytes {
            return Err(Error::new(Code::EvidenceHashMismatch, &[], vec![]));
        }
        return Ok(());
    }
    let partial = dir.join(format!("{hash}.partial"));
    std::fs::write(&partial, bytes).map_err(|_| Error::new(Code::StorageFault, &[], vec![]))?;
    std::fs::rename(&partial, &path).map_err(|_| Error::new(Code::StorageFault, &[], vec![]))?;
    Ok(())
}

fn require_ulid_target(tx: &mut Transaction<'_>, id: &str) -> Result<(), Error> {
    if is_ulid(id) {
        Ok(())
    } else {
        Err(tx.fail(Error::new(Code::InvalidId, &[], vec![])))
    }
}

fn date_ok(tx: &ContextTx<'_>, value: &str) -> Result<bool, Error> {
    tx.query_row("SELECT date(?1) IS ?1", [value], |row| row.get(0))
}

fn is_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(Sha256::digest(bytes).as_slice())
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn scalar(conn: &Connection, sql: &str, arg: &str) -> Result<i64, rusqlite::Error> {
    conn.query_row(sql, [arg], |row| row.get(0))
}

struct DoubleConsumedCheck;
struct UnsealedCheck;

struct EvidenceHashCheck {
    dir: PathBuf,
}

struct OrphanEvidenceCheck {
    dir: PathBuf,
}

impl DoctorCheck for DoubleConsumedCheck {
    fn id(&self) -> &'static str {
        CHECK_DOUBLE_CONSUMED
    }
    fn context(&self) -> &'static str {
        CONTEXT
    }
    fn severity(&self) -> Severity {
        Severity::Bugcheck
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, db: &Connection) -> Result<Vec<Finding>, Error> {
        let mut stmt = db
            .prepare(
                "SELECT observation_id FROM doctor_observation_double_consumed
                 ORDER BY observation_id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(read_err)?;
        let mut ids = Vec::new();
        for row in rows {
            push_ulid(&mut ids, row.map_err(read_err)?);
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![finding(
            CHECK_DOUBLE_CONSUMED,
            Severity::Bugcheck,
            Code::DoctorDrift,
            &["INV-007"],
            ids,
        )])
    }
}

impl DoctorCheck for UnsealedCheck {
    fn id(&self) -> &'static str {
        CHECK_UNSEALED
    }
    fn context(&self) -> &'static str {
        CONTEXT
    }
    fn severity(&self) -> Severity {
        Severity::Bugcheck
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, db: &Connection) -> Result<Vec<Finding>, Error> {
        let list = UNSEALED_TABLES
            .iter()
            .map(|table| format!("'{table}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT table_name, row_id, commit_id FROM doctor_unsealed_rows
             WHERE table_name IN ({list})
             ORDER BY table_name, row_id"
        );
        let mut stmt = db.prepare(&sql).map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(read_err)?;
        let mut ids = Vec::new();
        let mut any = false;
        for row in rows {
            let (table, rowid, commit_id) = row.map_err(read_err)?;
            any = true;
            if let Some(id) = subject_id(db, &table, rowid)? {
                push_ulid(&mut ids, id);
            }
            push_ulid(&mut ids, commit_id);
        }
        if !any {
            return Ok(Vec::new());
        }
        Ok(vec![finding(
            CHECK_UNSEALED,
            Severity::Bugcheck,
            Code::UnsealedRows,
            &["PR-19"],
            ids,
        )])
    }
}

impl DoctorCheck for EvidenceHashCheck {
    fn id(&self) -> &'static str {
        CHECK_EVIDENCE_HASH
    }
    fn context(&self) -> &'static str {
        CONTEXT
    }
    fn severity(&self) -> Severity {
        Severity::Bugcheck
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, db: &Connection) -> Result<Vec<Finding>, Error> {
        let mut stmt = db
            .prepare("SELECT sha256, size_bytes FROM evidence_objects ORDER BY sha256")
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(read_err)?;
        let mut ids = Vec::new();
        let mut any = false;
        for row in rows {
            let (hash, size) = row.map_err(read_err)?;
            let bytes = std::fs::read(self.dir.join(&hash)).ok();
            let matches = bytes.as_ref().is_some_and(|bytes| {
                i64::try_from(bytes.len()).ok() == Some(size) && sha256_hex(bytes) == hash
            });
            if matches {
                continue;
            }
            any = true;
            let mut documents = db
                .prepare("SELECT id FROM evidence_documents WHERE sha256 = ?1 ORDER BY id")
                .map_err(read_err)?;
            let document_rows = documents
                .query_map([&hash], |doc| doc.get::<_, String>(0))
                .map_err(read_err)?;
            for document in document_rows {
                push_ulid(&mut ids, document.map_err(read_err)?);
            }
        }
        if !any {
            return Ok(Vec::new());
        }
        Ok(vec![finding(
            CHECK_EVIDENCE_HASH,
            Severity::Bugcheck,
            Code::EvidenceHashMismatch,
            &[],
            ids,
        )])
    }
}

impl DoctorCheck for OrphanEvidenceCheck {
    fn id(&self) -> &'static str {
        CHECK_ORPHAN_EVIDENCE
    }
    fn context(&self) -> &'static str {
        CONTEXT
    }
    fn severity(&self) -> Severity {
        Severity::Import
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, db: &Connection) -> Result<Vec<Finding>, Error> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(Error::new(Code::StorageFault, &[], vec![])),
        };
        let mut orphan = false;
        for entry in entries {
            let entry = entry.map_err(|_| Error::new(Code::StorageFault, &[], vec![]))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !is_hash(name) {
                continue;
            }
            let count: i64 = db
                .query_row(
                    "SELECT count(*) FROM evidence_objects WHERE sha256 = ?1",
                    [name],
                    |row| row.get(0),
                )
                .map_err(read_err)?;
            if count == 0 {
                orphan = true;
            }
        }
        if !orphan {
            return Ok(Vec::new());
        }
        Ok(vec![finding(
            CHECK_ORPHAN_EVIDENCE,
            Severity::Import,
            Code::OrphanEvidence,
            &[],
            vec![],
        )])
    }
}

impl DoctorCheck for HintFeedPostingCheck {
    fn id(&self) -> &'static str {
        CHECK_HINT_FEED_POSTED
    }
    fn context(&self) -> &'static str {
        CONTEXT
    }
    fn severity(&self) -> Severity {
        Severity::Import
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, db: &Connection) -> Result<Vec<Finding>, Error> {
        if self.feed_ids.is_empty() {
            return Ok(Vec::new());
        }
        let marks = vec!["?"; self.feed_ids.len()].join(", ");
        let sql = format!(
            "SELECT po.posting_id, po.observation_id
             FROM posting_observations po
             JOIN observations o ON o.id = po.observation_id
             WHERE o.feed_id IN ({marks})
             ORDER BY po.posting_id, po.observation_id"
        );
        let mut stmt = db.prepare(&sql).map_err(read_err)?;
        let rows = stmt
            .query_map(params_from_iter(self.feed_ids.iter()), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(read_err)?;
        let mut ids = Vec::new();
        for row in rows {
            let (posting, observation) = row.map_err(read_err)?;
            push_ulid(&mut ids, posting);
            push_ulid(&mut ids, observation);
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![finding(
            CHECK_HINT_FEED_POSTED,
            Severity::Import,
            Code::ObservationMismatch,
            &["hint_feed"],
            ids,
        )])
    }
}

fn finding(
    check_id: &'static str,
    severity: Severity,
    code: Code,
    refs: &[&str],
    ids: Vec<String>,
) -> Finding {
    Finding {
        check_id,
        severity,
        code,
        class: code.class(),
        refs: refs.iter().map(|item| (*item).to_string()).collect(),
        ids,
    }
}

fn push_ulid(ids: &mut Vec<String>, id: String) {
    if is_ulid(&id) && !ids.contains(&id) {
        ids.push(id);
    }
}

fn read_err(err: rusqlite::Error) -> Error {
    map_sql(err, SqlSite::Read)
}

fn subject_id(db: &Connection, table: &str, rowid: i64) -> Result<Option<String>, Error> {
    let Some(sql) = subject_sql(table) else {
        return Ok(None);
    };
    match db.query_row(sql, [rowid], |row| row.get::<_, String>(0)) {
        Ok(id) => Ok(Some(id)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(err) => Err(read_err(err)),
    }
}

pub(crate) struct ObservedLeg {
    pub observation_id: String,
    pub voided: bool,
    pub current_posting_ids: Vec<String>,
}

/// Observations linked to `posting_id`, and each live observation's current postings.
pub(crate) fn observed_legs(
    conn: &Connection,
    posting_id: &str,
) -> Result<Vec<ObservedLeg>, Error> {
    let mut stmt = conn
        .prepare(
            "SELECT po.observation_id,
                    EXISTS (SELECT 1 FROM observation_voids v WHERE v.observation_id = po.observation_id)
             FROM posting_observations po
             WHERE po.posting_id = ?1
             ORDER BY po.observation_id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([posting_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
        })
        .map_err(read_err)?;
    let mut found = Vec::new();
    for row in rows {
        found.push(row.map_err(read_err)?);
    }
    drop(stmt);
    let mut legs = Vec::with_capacity(found.len());
    for (observation_id, voided) in found {
        let current_posting_ids = if voided {
            Vec::new()
        } else {
            current_interpreting_postings(conn, &observation_id)?
        };
        legs.push(ObservedLeg {
            observation_id,
            voided,
            current_posting_ids,
        });
    }
    Ok(legs)
}

fn current_interpreting_postings(
    conn: &Connection,
    observation_id: &str,
) -> Result<Vec<String>, Error> {
    let mut stmt = conn
        .prepare(
            "SELECT p.id FROM posting_observations po
             JOIN journal_postings p ON p.id = po.posting_id
             JOIN accounting_events e ON e.id = p.event_id
             WHERE po.observation_id = ?1
               AND e.superseded_by IS NULL
               AND e.reverses_id IS NULL
             ORDER BY p.id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([observation_id], |row| row.get(0))
        .map_err(read_err)?;
    let mut ids = Vec::new();
    for row in rows {
        ids.push(row.map_err(read_err)?);
    }
    Ok(ids)
}

/// Whether `observation_id` links any posting in `posting_ids`.
pub(crate) fn observation_links_any(
    conn: &Connection,
    observation_id: &str,
    posting_ids: &[String],
) -> Result<bool, Error> {
    for posting_id in posting_ids {
        let linked: i64 = conn
            .query_row(
                "SELECT count(*) FROM posting_observations
                 WHERE observation_id = ?1 AND posting_id = ?2",
                params![observation_id, posting_id],
                |row| row.get(0),
            )
            .map_err(read_err)?;
        if linked > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn subject_sql(table: &str) -> Option<&'static str> {
    Some(match table {
        "evidence_deletions" => "SELECT id FROM evidence_deletions WHERE rowid = ?1",
        "evidence_links" => "SELECT id FROM evidence_links WHERE rowid = ?1",
        "import_runs" => "SELECT id FROM import_runs WHERE rowid = ?1",
        "observations" => "SELECT id FROM observations WHERE rowid = ?1",
        "observation_revisions" => "SELECT id FROM observation_revisions WHERE rowid = ?1",
        "observation_voids" => "SELECT id FROM observation_voids WHERE rowid = ?1",
        "posting_observations" => "SELECT posting_id FROM posting_observations WHERE rowid = ?1",
        _ => return None,
    })
}

/// One hint-feed observation for the review gate. No description, amount or payload.
/// external_id is the feed's own row id (the Monarch Id), which the gate hashes
/// into a key row ref in memory and never prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateHintRow {
    pub id: String,
    pub external_id: String,
    pub occurred_date: String,
    pub voided: bool,
}

/// A settlement group's recipe and instance id, in any state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateGroupRow {
    pub group_id: String,
    pub recipe_id: String,
    pub recipe_instance_id: Option<String>,
}

/// One journal line of an event effective in the gated month, for the
/// append-only digest. It stays in memory; the gate prints counts only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateEventLine {
    pub event_id: String,
    pub effective_date: String,
    pub ledger_account_id: String,
    pub side: String,
    pub amount_minor: i64,
    pub currency: String,
}

/// Rows the review gate (slice 9) reads beside the worklist and the hint join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewGateFacts {
    pub hint_rows: Vec<GateHintRow>,
    pub groups: Vec<GateGroupRow>,
    /// Reversal events effective in the month.
    pub reversals: i64,
    /// Reversals in the month whose original is not marked superseded.
    pub reversals_not_superseded: i64,
    /// Events whose lines do not balance per currency (any month).
    pub unbalanced_events: i64,
    pub month_event_lines: Vec<GateEventLine>,
    /// (seq, commit id) in seq order.
    pub commits: Vec<(i64, String)>,
}

/// Load the review gate's rows for month (YYYY-MM). Hint feed ids that are not
/// ULIDs are ignored; with none, hint_rows is empty. This read writes nothing.
pub fn review_gate_facts(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    month: &str,
) -> Result<ReviewGateFacts, Error> {
    let ids: Vec<&str> = hint_feed_ids
        .iter()
        .map(String::as_str)
        .filter(|id| is_ulid(id))
        .collect();
    let conn = kernel.connection();
    let mut hint_rows = Vec::new();
    if !ids.is_empty() {
        let marks = vec!["?"; ids.len()].join(", ");
        let sql = format!(
            "SELECT o.id, c.external_id, c.occurred_date,
                    CASE WHEN EXISTS (
                        SELECT 1 FROM observation_voids v WHERE v.observation_id = o.id
                    ) THEN 1 ELSE 0 END
             FROM observations o
             JOIN observation_current c ON c.id = o.id
             WHERE o.feed_id IN ({marks}) AND o.corroborates_id IS NULL
             ORDER BY o.id"
        );
        let mut stmt = conn.prepare(&sql).map_err(read_err)?;
        let rows = stmt
            .query_map(params_from_iter(ids), |row| {
                let voided: i64 = row.get(3)?;
                Ok(GateHintRow {
                    id: row.get(0)?,
                    external_id: row.get(1)?,
                    occurred_date: row.get(2)?,
                    voided: voided != 0,
                })
            })
            .map_err(read_err)?;
        for row in rows {
            hint_rows.push(row.map_err(read_err)?);
        }
    }
    let mut groups = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, recipe_id, recipe_instance_id FROM settlement_groups ORDER BY id")
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(GateGroupRow {
                    group_id: row.get(0)?,
                    recipe_id: row.get(1)?,
                    recipe_instance_id: row.get(2)?,
                })
            })
            .map_err(read_err)?;
        for row in rows {
            groups.push(row.map_err(read_err)?);
        }
    }
    let pattern = format!("{month}-%");
    let (reversals, reversals_not_superseded) = conn
        .query_row(
            "SELECT count(*), coalesce(sum(o.superseded_by IS NULL), 0)
             FROM accounting_events r
             JOIN accounting_events o ON o.id = r.reverses_id
             WHERE r.effective_date LIKE ?1",
            [&pattern],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .map_err(read_err)?;
    let unbalanced_events = conn
        .query_row(
            "SELECT count(DISTINCT event_id) FROM doctor_unbalanced_events",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(read_err)?;
    let mut month_event_lines = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT e.id, e.effective_date, p.ledger_account_id, p.side, p.amount_minor,
                        p.currency
                 FROM accounting_events e
                 JOIN journal_postings p ON p.event_id = e.id
                 WHERE e.effective_date LIKE ?1
                 ORDER BY e.id, p.rowid",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([&pattern], |row| {
                Ok(GateEventLine {
                    event_id: row.get(0)?,
                    effective_date: row.get(1)?,
                    ledger_account_id: row.get(2)?,
                    side: row.get(3)?,
                    amount_minor: row.get(4)?,
                    currency: row.get(5)?,
                })
            })
            .map_err(read_err)?;
        for row in rows {
            month_event_lines.push(row.map_err(read_err)?);
        }
    }
    let mut commits = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT seq, id FROM commits ORDER BY seq")
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(read_err)?;
        for row in rows {
            commits.push(row.map_err(read_err)?);
        }
    }
    Ok(ReviewGateFacts {
        hint_rows,
        groups,
        reversals,
        reversals_not_superseded,
        unbalanced_events,
        month_event_lines,
        commits,
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use rusqlite::params;

    use crate::v2::error::Class;
    use crate::v2::types::{
        is_ulid, AccountType, FinancialKind, FixedClock, LedgerKind, PartyLabel, SequenceIds, Side,
        TrackingMode,
    };
    use crate::v2::{
        Code, Kernel, NewEntity, NewEvent, NewFinancialAccount, NewLedgerAccount, NewParty,
        NewPosting,
    };

    use super::*;

    const WHEN: &str = "2026-01-02T03:04:05Z";
    const MINOR: i64 = 1500;
    const POSTED: &str = "2026-01-02";

    struct Tmp {
        dir: PathBuf,
    }

    impl Tmp {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let dir =
                std::env::temp_dir().join(format!("ya-u22-{name}-{}-{nanos}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self { dir }
        }

        fn path(&self) -> &Path {
            &self.dir
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    struct Books {
        card_fin: String,
        card: String,
        groceries: String,
    }

    fn uid(suffix: &str) -> String {
        let id = format!("01ARZ3NDEKTSV4RRFFQ69G{suffix}");
        assert!(is_ulid(&id), "fixture suffix {suffix}");
        id
    }

    fn hash_of(byte: u8) -> String {
        format!("{byte:02x}").repeat(32)
    }

    fn open_import(dir: &Path) -> Kernel {
        let evidence = dir.join("evidence");
        std::fs::create_dir_all(&evidence).expect("evidence dir");
        let import = ObservationImport::new(&evidence);
        let mut kernel = Kernel::open_with(
            dir.join("entity.sqlite"),
            Box::new(FixedClock {
                timestamp: WHEN.to_string(),
            }),
            Box::new(SequenceIds::new()),
            "u22",
            vec![import.participant()],
        )
        .expect("open");
        import.register_doctor_checks(&mut kernel);
        kernel
    }

    fn chart(kernel: &mut Kernel) -> Books {
        let books = Books {
            card_fin: uid("CARD"),
            card: uid("CRD1"),
            groceries: uid("GRC1"),
        };
        let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
        tx.create_entity(NewEntity {
            id: Some(uid("ENT1")),
            party_id: Some(uid("EPT1")),
            name: "Household".to_string(),
        })
        .expect("entity");
        tx.create_party(NewParty {
            id: Some(uid("ACME")),
            name: "Acme Corp".to_string(),
            label: PartyLabel::Employer,
            parent_id: None,
        })
        .expect("employer");
        tx.create_financial_account(NewFinancialAccount {
            id: Some(books.card_fin.clone()),
            name: "Example Card".to_string(),
            kind: FinancialKind::CreditCard,
            currency: "USD".to_string(),
            tracking_mode: TrackingMode::Transparent,
            institution: None,
            last4: Some("4242".to_string()),
        })
        .expect("financial");
        tx.create_ledger_account(NewLedgerAccount {
            id: Some(books.card.clone()),
            financial_account_id: Some(books.card_fin.clone()),
            account_type: AccountType::Liability,
            kind: LedgerKind::Card,
            parent_id: None,
            name: "Example Card".to_string(),
        })
        .expect("card");
        let food = uid("FD01");
        tx.create_ledger_account(NewLedgerAccount {
            id: Some(food.clone()),
            financial_account_id: None,
            account_type: AccountType::Expense,
            kind: LedgerKind::Category,
            parent_id: None,
            name: "Food".to_string(),
        })
        .expect("food");
        tx.create_ledger_account(NewLedgerAccount {
            id: Some(books.groceries.clone()),
            financial_account_id: None,
            account_type: AccountType::Expense,
            kind: LedgerKind::Category,
            parent_id: Some(food),
            name: "Groceries".to_string(),
        })
        .expect("groceries");
        tx.register_recipe("u22_probe", "1").expect("recipe");
        let sealed = tx.commit().expect("commit");
        assert_eq!(sealed.seq, 1);
        books
    }

    fn row(
        books: &Books,
        external_id: &str,
        posted: Option<&str>,
        hash: &str,
        currency: &str,
    ) -> ObservationInput {
        ObservationInput {
            id: None,
            external_id: external_id.to_string(),
            financial_account_id: books.card_fin.clone(),
            occurred_date: POSTED.to_string(),
            posted_date: posted.map(str::to_string),
            direction: "outflow".to_string(),
            amount_minor: MINOR,
            currency: currency.to_string(),
            description: "Synthetic row".to_string(),
            row_hash: hash.to_string(),
            payload_json: r#"{"source":"synthetic"}"#.to_string(),
            corroborates_id: None,
            cross_check_account_id: None,
        }
    }

    fn batch(feed_id: &str, rows: Vec<ObservationInput>) -> ImportBatch {
        ImportBatch {
            feed_id: feed_id.to_string(),
            importer_id: "u22".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows,
        }
    }

    fn purchase(books: &Books, event: &str, debit: &str, credit: &str) -> NewEvent {
        NewEvent {
            id: Some(uid(event)),
            recipe_id: "u22_probe".to_string(),
            recipe_version: "1".to_string(),
            effective_date: POSTED.to_string(),
            description: String::new(),
            postings: vec![
                NewPosting {
                    id: Some(uid(debit)),
                    ledger_account_id: books.groceries.clone(),
                    currency: "USD".to_string(),
                    side: Side::Debit,
                    amount_minor: MINOR,
                    party_id: None,
                },
                NewPosting {
                    id: Some(uid(credit)),
                    ledger_account_id: books.card.clone(),
                    currency: "USD".to_string(),
                    side: Side::Credit,
                    amount_minor: MINOR,
                    party_id: None,
                },
            ],
            recipe_instance_id: None,
            counterpart_entity_id: None,
            expectations: Vec::new(),
        }
    }

    fn count(kernel: &Kernel, sql: &str) -> i64 {
        kernel
            .connection()
            .query_row(sql, [], |row| row.get(0))
            .expect("count")
    }

    fn review(kernel: &Kernel, id: &str) -> String {
        kernel
            .connection()
            .query_row(
                "SELECT review_state FROM observation_review_state WHERE observation_id = ?1",
                [id],
                |row| row.get(0),
            )
            .expect("review")
    }

    fn strings(kernel: &Kernel, sql: &str) -> Vec<String> {
        let conn = kernel.connection();
        let mut stmt = conn.prepare(sql).expect("prepare");
        let rows = stmt.query_map([], |row| row.get(0)).expect("query");
        rows.map(|row| row.expect("row")).collect()
    }

    fn kernel_rows(kernel: &Kernel) -> (Vec<String>, Vec<String>) {
        (
            strings(
                kernel,
                "SELECT id || '|' || ifnull(reverses_id,'') || '|' || ifnull(superseded_by,'')
                   || '|' || effective_date || '|' || recipe_id
                 FROM accounting_events ORDER BY id",
            ),
            strings(
                kernel,
                "SELECT id || '|' || event_id || '|' || ledger_account_id || '|' || side
                   || '|' || amount_minor
                 FROM journal_postings ORDER BY id",
            ),
        )
    }

    fn origin(kernel: &Kernel, posting: &str) -> String {
        kernel
            .connection()
            .query_row(
                "SELECT origin FROM posting_origin WHERE posting_id = ?1",
                [posting],
                |row| row.get(0),
            )
            .expect("origin")
    }

    fn import_one(kernel: &mut Kernel, books: &Books, rev: i64) -> (String, String) {
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        let feed = tx
            .ensure_feed(NewFeed {
                id: Some(uid("FE01")),
                kind: "monarch_csv".to_string(),
                name: "Synthetic Monarch".to_string(),
            })
            .expect("feed");
        let mut input = row(books, "monarch-1001", Some(POSTED), &hash_of(0x11), "USD");
        input.id = Some(uid("BS01"));
        let imported = tx
            .import_observations(batch(&feed, vec![input]))
            .expect("import");
        tx.commit().expect("commit");
        (feed, imported.observation_ids[0].clone())
    }

    #[test]
    fn reimport_adds_no_rows_and_a_changed_hash_conflicts() {
        let tmp = Tmp::new("reimport");
        let mut kernel = open_import(tmp.path());
        let books = chart(&mut kernel);
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let feed = tx
            .ensure_feed(NewFeed {
                id: Some(uid("FE01")),
                kind: "monarch_csv".to_string(),
                name: "Synthetic Monarch".to_string(),
            })
            .expect("feed");
        let imported = tx
            .import_observations(batch(
                &feed,
                vec![
                    row(&books, "row-posted", Some(POSTED), &hash_of(0x11), "USD"),
                    row(&books, "row-open", None, &hash_of(0x22), "USD"),
                ],
            ))
            .expect("import");
        let sealed = tx.commit().expect("commit");
        assert_eq!(imported.inserted, 2);
        assert!(imported.import_run_id.is_some());
        assert_eq!(sealed.seq, 2);
        assert_eq!(
            kernel
                .commit_at_seq(sealed.seq)
                .expect("row")
                .expect("info")
                .kind,
            "import"
        );
        let posted: Option<String> = kernel
            .connection()
            .query_row(
                "SELECT posted_date FROM observations WHERE external_id = 'row-posted'",
                [],
                |row| row.get(0),
            )
            .expect("posted");
        assert_eq!(posted.as_deref(), Some(POSTED));
        let open_date: Option<String> = kernel
            .connection()
            .query_row(
                "SELECT posted_date FROM observations WHERE external_id = 'row-open'",
                [],
                |row| row.get(0),
            )
            .expect("open");
        assert_eq!(open_date, None);

        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let again = tx
            .import_observations(batch(
                &feed,
                vec![
                    row(&books, "row-posted", Some(POSTED), &hash_of(0x11), "USD"),
                    row(&books, "row-open", None, &hash_of(0x22), "USD"),
                ],
            ))
            .expect("reimport");
        let noop = tx.commit().expect("noop");
        assert_eq!(again.inserted, 0);
        assert!(again.import_run_id.is_none());
        assert!(noop.noop);
        assert_eq!(noop.seq, 2);
        assert_eq!(noop.subjects.len(), 2);
        assert_eq!(count(&kernel, "SELECT count(*) FROM observations"), 2);
        assert_eq!(count(&kernel, "SELECT count(*) FROM import_runs"), 1);

        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let revised = tx
            .import_observations(batch(
                &feed,
                vec![row(
                    &books,
                    "row-posted",
                    Some(POSTED),
                    &hash_of(0x33),
                    "USD",
                )],
            ))
            .expect("revise");
        assert_eq!(revised.inserted, 0);
        assert_eq!(revised.revised, 1);
        let sealed = tx.commit().expect("revision commit");
        assert!(!sealed.noop);
        assert_eq!(sealed.seq, 3);
        assert_eq!(
            kernel.commit_at_seq(3).expect("row").expect("info").kind,
            "import"
        );
        assert_eq!(count(&kernel, "SELECT count(*) FROM observations"), 2);
        assert_eq!(
            count(&kernel, "SELECT count(*) FROM observation_revisions"),
            1
        );
        let base_hash: String = kernel
            .connection()
            .query_row(
                "SELECT row_hash FROM observations WHERE external_id = 'row-posted'",
                [],
                |row| row.get(0),
            )
            .expect("base");
        assert_eq!(base_hash, hash_of(0x11));
        let current_hash: String = kernel
            .connection()
            .query_row(
                "SELECT row_hash FROM observation_current WHERE external_id = 'row-posted'",
                [],
                |row| row.get(0),
            )
            .expect("current");
        assert_eq!(current_hash, hash_of(0x33));

        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        let err = tx
            .import_observations(batch(
                &feed,
                vec![row(&books, "row-eur", Some(POSTED), &hash_of(0x44), "EUR")],
            ))
            .expect_err("currency");
        assert_eq!(err.code, Code::CurrencyMismatch);
        assert_eq!(err.class, Class::User);
        drop(tx);
        let report = kernel.doctor(Some(3)).expect("doctor");
        assert_eq!(report.exit_status, 0);
        assert!(report.freeze.is_none());
    }

    #[test]
    fn void_of_the_only_observation_makes_the_line_expected() {
        let tmp = Tmp::new("void-sole");
        let mut kernel = open_import(tmp.path());
        let books = chart(&mut kernel);
        let (_feed, observation) = import_one(&mut kernel, &books, 1);
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        tx.append_event_with(
            purchase(&books, "EV01", "PS01", "PS02"),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: observation.clone(),
            }]),
        )
        .expect("link");
        tx.commit().expect("commit");
        assert_eq!(review(&kernel, &observation), "unreviewed");
        assert_eq!(origin(&kernel, &uid("PS02")), "observed");
        assert_eq!(origin(&kernel, &uid("PS01")), "expected");
        let before = kernel_rows(&kernel);

        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        tx.void_observation(&observation, "duplicate")
            .expect("void");
        let sealed = tx.commit().expect("commit");
        assert_eq!(
            kernel
                .commit_at_seq(sealed.seq)
                .expect("row")
                .expect("info")
                .kind,
            "import"
        );
        assert_eq!(origin(&kernel, &uid("PS02")), "expected");
        assert_eq!(kernel_rows(&kernel), before);
        assert_eq!(
            count(
                &kernel,
                "SELECT count(*) FROM accounting_events
                 WHERE reverses_id IS NOT NULL OR superseded_by IS NOT NULL"
            ),
            0
        );
        assert_eq!(
            count(&kernel, "SELECT count(*) FROM posting_observations"),
            1
        );
        let still_reviewed: Result<String, _> = kernel.connection().query_row(
            "SELECT review_state FROM observation_review_state WHERE observation_id = ?1",
            [&observation],
            |row| row.get(0),
        );
        assert!(still_reviewed.is_err());

        let mut tx = kernel.begin_transaction(Some(4)).expect("begin");
        let err = tx
            .void_observation(&observation, "other")
            .expect_err("already");
        assert_eq!(err.code, Code::ObservationAlreadyVoided);
        drop(tx);

        let mut tx = kernel.begin_transaction(Some(4)).expect("begin");
        let err = tx
            .append_event_with(
                purchase(&books, "EV02", "PS03", "PS04"),
                observation_links(vec![ObservationLink {
                    line_index: 1,
                    observation_id: observation,
                }]),
            )
            .expect_err("voided link");
        assert_eq!(err.code, Code::VoidedObservation);
        drop(tx);
        assert_eq!(count(&kernel, "SELECT count(*) FROM accounting_events"), 1);
        assert_eq!(kernel_rows(&kernel), before);
    }

    #[test]
    fn void_of_one_duplicate_leaves_the_line_observed() {
        let tmp = Tmp::new("void-dup");
        let mut kernel = open_import(tmp.path());
        let books = chart(&mut kernel);
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let feed = tx
            .ensure_feed(NewFeed {
                id: Some(uid("FE01")),
                kind: "monarch_csv".to_string(),
                name: "Synthetic Monarch".to_string(),
            })
            .expect("feed");
        let mut first = row(&books, "dup-a", Some(POSTED), &hash_of(0x11), "USD");
        first.id = Some(uid("BS01"));
        let mut second = row(&books, "dup-b", Some(POSTED), &hash_of(0x22), "USD");
        second.id = Some(uid("BS02"));
        let imported = tx
            .import_observations(batch(&feed, vec![first, second]))
            .expect("import");
        tx.commit().expect("commit");
        let left = imported.observation_ids[0].clone();
        let right = imported.observation_ids[1].clone();

        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        tx.append_event_with(
            purchase(&books, "EV01", "PS01", "PS02"),
            observation_links(vec![
                ObservationLink {
                    line_index: 1,
                    observation_id: left.clone(),
                },
                ObservationLink {
                    line_index: 1,
                    observation_id: right.clone(),
                },
            ]),
        )
        .expect("link");
        tx.commit().expect("commit");
        assert_eq!(origin(&kernel, &uid("PS02")), "observed");
        let before = kernel_rows(&kernel);

        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        tx.void_observation(&left, "duplicate").expect("void one");
        let sealed = tx.commit().expect("commit");
        assert_eq!(
            kernel
                .commit_at_seq(sealed.seq)
                .expect("row")
                .expect("info")
                .kind,
            "import"
        );
        assert_eq!(origin(&kernel, &uid("PS02")), "observed");
        assert_eq!(kernel_rows(&kernel), before);
        assert_eq!(
            count(
                &kernel,
                "SELECT count(*) FROM accounting_events
                 WHERE reverses_id IS NOT NULL OR superseded_by IS NOT NULL"
            ),
            0
        );

        let mut tx = kernel.begin_transaction(Some(4)).expect("begin");
        tx.void_observation(&right, "duplicate")
            .expect("void the other");
        tx.commit().expect("commit");
        assert_eq!(origin(&kernel, &uid("PS02")), "expected");
        assert_eq!(kernel_rows(&kernel), before);
        assert_eq!(count(&kernel, "SELECT count(*) FROM accounting_events"), 1);
        assert_eq!(count(&kernel, "SELECT count(*) FROM journal_postings"), 2);
    }

    #[test]
    fn link_mismatch_rolls_back() {
        let tmp = Tmp::new("rollback");
        let mut kernel = open_import(tmp.path());
        let books = chart(&mut kernel);
        let (_feed, observation) = import_one(&mut kernel, &books, 1);
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let err = tx
            .append_event_with(
                purchase(&books, "EV01", "PS01", "PS02"),
                observation_links(vec![ObservationLink {
                    line_index: 0,
                    observation_id: observation.clone(),
                }]),
            )
            .expect_err("mismatch");
        assert_eq!(err.code, Code::ObservationMismatch);
        assert!(err.refs.iter().any(|r| r == "INV-007"));
        assert!(err.refs.iter().any(|r| r == "ADR 0011"));
        drop(tx);
        assert_eq!(count(&kernel, "SELECT count(*) FROM accounting_events"), 0);
        assert_eq!(
            count(&kernel, "SELECT count(*) FROM posting_observations"),
            0
        );
    }

    #[test]
    fn second_link_is_rejected_and_planted_drift_freezes() {
        let tmp = Tmp::new("double");
        let mut kernel = open_import(tmp.path());
        let books = chart(&mut kernel);
        let (_feed, observation) = import_one(&mut kernel, &books, 1);
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        tx.append_event_with(
            purchase(&books, "EV01", "PS01", "PS02"),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: observation.clone(),
            }]),
        )
        .expect("first");
        tx.commit().expect("commit");

        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        tx.append_event_with(
            purchase(&books, "EV02", "PS03", "PS04"),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: observation.clone(),
            }]),
        )
        .expect("second stage");
        let err = tx.commit().expect_err("double");
        assert_eq!(err.code, Code::ObservationDoubleConsumed);
        assert!(err.refs.iter().any(|r| r == "INV-007"));
        assert_eq!(count(&kernel, "SELECT count(*) FROM accounting_events"), 1);

        // The open-commit trigger refuses a link after the posting's commit
        // exists, so the planted current interpretation has no commits row.
        kernel
            .connection()
            .execute_batch("PRAGMA foreign_keys = OFF")
            .expect("fk off");
        kernel
            .connection()
            .execute(
                "INSERT INTO accounting_events(
                    id, commit_id, recipe_id, recipe_version, effective_date, description, recorded_at
                 ) VALUES (?1, ?2, 'u22_probe', '1', '2026-01-02', '', ?3)",
                params![uid("EV03"), uid("MS01"), WHEN],
            )
            .expect("plant event");
        kernel
            .connection()
            .execute(
                "INSERT INTO journal_postings(
                    id, event_id, ledger_account_id, currency, side, amount_minor, memo
                 ) VALUES (?1, ?2, ?3, 'USD', 'credit', ?4, '')",
                params![uid("PS06"), uid("EV03"), books.card, MINOR],
            )
            .expect("plant posting");
        kernel
            .connection()
            .execute(
                "INSERT INTO posting_observations(posting_id, observation_id) VALUES (?1, ?2)",
                params![uid("PS06"), observation],
            )
            .expect("plant link");
        kernel
            .connection()
            .execute_batch("PRAGMA foreign_keys = ON")
            .expect("fk on");
        let rev = kernel.revision().expect("rev");
        let report = kernel.doctor(Some(rev)).expect("doctor");
        let finding = report
            .findings
            .iter()
            .find(|item| item.check_id == CHECK_DOUBLE_CONSUMED)
            .expect("double consumed");
        assert_eq!(finding.code, Code::DoctorDrift);
        assert_eq!(finding.refs, vec!["INV-007".to_string()]);
        assert!(finding.ids.contains(&observation));
        assert!(report.freeze.is_some());
    }

    #[test]
    fn correction_relinks_the_replacement_and_keeps_the_old_link() {
        let tmp = Tmp::new("relink");
        let mut kernel = open_import(tmp.path());
        let books = chart(&mut kernel);
        let (_feed, observation) = import_one(&mut kernel, &books, 1);
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        tx.append_event_with(
            purchase(&books, "EV01", "PS01", "PS02"),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: observation.clone(),
            }]),
        )
        .expect("link");
        tx.commit().expect("commit");

        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        let replacement = tx
            .correct_event_with(
                &uid("EV01"),
                Some(purchase(&books, "EV02", "PS03", "PS04")),
                observation_links(vec![ObservationLink {
                    line_index: 1,
                    observation_id: observation.clone(),
                }]),
            )
            .expect("correct");
        tx.commit().expect("commit");
        assert_eq!(replacement.as_deref(), Some(uid("EV02").as_str()));
        assert_eq!(
            count(&kernel, "SELECT count(*) FROM posting_observations"),
            2
        );
        let current: i64 = kernel
            .connection()
            .query_row(
                "SELECT count(*) FROM posting_observations po
                 JOIN journal_postings p ON p.id = po.posting_id
                 JOIN accounting_events e ON e.id = p.event_id
                 WHERE po.observation_id = ?1
                   AND e.superseded_by IS NULL AND e.reverses_id IS NULL",
                [&observation],
                |row| row.get(0),
            )
            .expect("current");
        assert_eq!(current, 1);
        let old_link: i64 = kernel
            .connection()
            .query_row(
                "SELECT count(*) FROM posting_observations WHERE posting_id = ?1",
                [uid("PS02")],
                |row| row.get(0),
            )
            .expect("old");
        assert_eq!(old_link, 1);
        let report = kernel.doctor(Some(4)).expect("doctor");
        assert!(report
            .findings
            .iter()
            .all(|item| item.check_id != CHECK_DOUBLE_CONSUMED));
        assert_eq!(report.exit_status, 0);
    }

    #[test]
    fn evidence_hash_mismatch_freezes_and_orphan_bytes_do_not() {
        let tmp = Tmp::new("evidence");
        let mut kernel = open_import(tmp.path());
        let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
        let record = tx
            .put_evidence(NewEvidence {
                bytes: b"synthetic-receipt".to_vec(),
                filename: Some("receipt.txt".to_string()),
                media_type: Some("text/plain".to_string()),
            })
            .expect("put");
        tx.commit().expect("commit");
        let clean = kernel.doctor(Some(1)).expect("doctor");
        assert_eq!(clean.exit_status, 0);

        std::fs::write(tmp.path().join("evidence").join(&record.hash), b"tampered")
            .expect("tamper");
        let report = kernel.doctor(Some(1)).expect("doctor");
        let finding = report
            .findings
            .iter()
            .find(|item| item.check_id == CHECK_EVIDENCE_HASH)
            .expect("hash");
        assert_eq!(finding.code, Code::EvidenceHashMismatch);
        assert!(finding.ids.contains(&record.document_id));
        assert!(report.freeze.is_some());

        let tmp = Tmp::new("orphan");
        let mut kernel = open_import(tmp.path());
        let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
        tx.put_evidence(NewEvidence {
            bytes: b"staged-only".to_vec(),
            filename: None,
            media_type: None,
        })
        .expect("stage");
        drop(tx);
        assert_eq!(count(&kernel, "SELECT count(*) FROM evidence_objects"), 0);
        let report = kernel.doctor(Some(0)).expect("doctor");
        let finding = report
            .findings
            .iter()
            .find(|item| item.check_id == CHECK_ORPHAN_EVIDENCE)
            .expect("orphan");
        assert_eq!(finding.code, Code::OrphanEvidence);
        assert_eq!(finding.severity, crate::v2::Severity::Import);
        assert_eq!(report.exit_status, 1);
        assert!(report.freeze.is_none());
    }

    #[test]
    fn import_unsealed_rows_are_not_on_the_kernel_list() {
        let tmp = Tmp::new("unsealed");
        let mut kernel = open_import(tmp.path());
        let books = chart(&mut kernel);
        let (feed, _observation) = import_one(&mut kernel, &books, 1);
        let planted = uid("BS02");
        let missing = uid("MS01");
        kernel
            .connection()
            .execute_batch("PRAGMA foreign_keys = OFF")
            .expect("fk off");
        kernel
            .connection()
            .execute(
                "INSERT INTO observations(
                    id, feed_id, external_id, financial_account_id, occurred_date, direction,
                    amount_minor, currency, description, row_hash, payload_json, commit_id, recorded_at
                 ) VALUES (?1, ?2, 'planted', ?3, '2026-01-02', 'outflow', 1, 'USD', '', ?4, '{}', ?5, ?6)",
                params![
                    planted,
                    feed,
                    books.card_fin,
                    hash_of(0x55),
                    missing,
                    WHEN
                ],
            )
            .expect("plant");
        kernel
            .connection()
            .execute_batch("PRAGMA foreign_keys = ON")
            .expect("fk on");
        let rev = kernel.revision().expect("rev");
        let report = kernel.doctor(Some(rev)).expect("doctor");
        let import_finding = report
            .findings
            .iter()
            .find(|item| item.check_id == CHECK_UNSEALED)
            .expect("import unsealed");
        assert_eq!(import_finding.code, Code::UnsealedRows);
        assert!(import_finding.ids.contains(&planted));
        assert!(report.findings.iter().all(|item| {
            item.check_id != crate::v2::CHECK_UNSEALED || !item.ids.contains(&planted)
        }));
    }

    #[test]
    fn hint_feed_rows_are_excluded_from_the_worklist_and_a_link_fails_doctor() {
        let tmp = Tmp::new("hint-feed");
        let mut kernel = open_import(tmp.path());
        let books = chart(&mut kernel);
        let (_statement_feed, statement) = import_one(&mut kernel, &books, 1);
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin hint");
        let hint = tx
            .ensure_feed(NewFeed {
                id: Some(uid("FE02")),
                kind: "monarch_csv".to_string(),
                name: "Monarch hints".to_string(),
            })
            .expect("hint feed");
        let imported = tx
            .import_observations(batch(
                &hint,
                vec![row(
                    &books,
                    "hint-1001",
                    Some(POSTED),
                    &hash_of(0x21),
                    "USD",
                )],
            ))
            .expect("hint row");
        tx.commit().expect("commit hint");
        let hint_observation = imported.observation_ids[0].clone();

        let excluded = worklist_counts(&kernel, std::slice::from_ref(&hint)).expect("worklist");
        assert_eq!(excluded.unreviewed, 1);
        assert_eq!(excluded.interpreted, 0);
        assert_eq!(excluded.reconciled, 0);
        assert_eq!(excluded.total(), 1);
        let all = worklist_counts(&kernel, &[]).expect("all");
        assert_eq!(all.unreviewed, 2);
        assert_eq!(review(&kernel, &statement), "unreviewed");

        register_hint_feed_check(&mut kernel, &[hint]);
        let mut tx = kernel.begin_transaction(Some(3)).expect("begin link");
        tx.append_event_with(
            purchase(&books, "EV02", "PS03", "PS04"),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: hint_observation.clone(),
            }]),
        )
        .expect("link hint");
        tx.commit().expect("commit link");
        let rev = kernel.revision().expect("rev");
        let report = kernel.doctor(Some(rev)).expect("doctor");
        assert_eq!(report.exit_status, 1);
        assert!(report.freeze.is_none());
        let finding = report
            .findings
            .iter()
            .find(|item| item.check_id == CHECK_HINT_FEED_POSTED)
            .expect("hint finding");
        assert_eq!(finding.severity, Severity::Import);
        assert_eq!(finding.code, Code::ObservationMismatch);
        assert_eq!(finding.refs, ["hint_feed"]);
        assert!(finding.ids.contains(&hint_observation));
    }

    fn kernel_with_chart(name: &str) -> (Tmp, Kernel, Books) {
        let tmp = Tmp::new(name);
        let mut kernel = open_import(tmp.path());
        let books = chart(&mut kernel);
        (tmp, kernel, books)
    }

    fn checking_account(kernel: &mut Kernel) -> String {
        let id = uid("CHK1");
        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        tx.create_financial_account(NewFinancialAccount {
            id: Some(id.clone()),
            name: "Pebble Checking".to_string(),
            kind: FinancialKind::Checking,
            currency: "USD".to_string(),
            tracking_mode: TrackingMode::Transparent,
            institution: None,
            last4: Some("2210".to_string()),
        })
        .expect("checking");
        tx.commit().expect("commit");
        id
    }

    fn ensure_two_feeds(tx: &mut crate::v2::Transaction<'_>) -> (String, String) {
        let hint = tx
            .ensure_feed(NewFeed {
                id: Some(uid("FEH1")),
                kind: "monarch_csv".to_string(),
                name: "Synthetic hints".to_string(),
            })
            .expect("hint feed");
        let statement = tx
            .ensure_feed(NewFeed {
                id: Some(uid("FES1")),
                kind: "bankstmt_json".to_string(),
                name: "Synthetic statements".to_string(),
            })
            .expect("statement feed");
        (hint, statement)
    }

    fn movement(
        account: &str,
        external_id: &str,
        occurred: &str,
        direction: &str,
        amount_minor: i64,
        hash_byte: u8,
    ) -> ObservationInput {
        ObservationInput {
            id: None,
            external_id: external_id.to_string(),
            financial_account_id: account.to_string(),
            occurred_date: occurred.to_string(),
            posted_date: None,
            direction: direction.to_string(),
            amount_minor,
            currency: "USD".to_string(),
            description: String::new(),
            row_hash: hash_of(hash_byte),
            payload_json: "{}".to_string(),
            corroborates_id: None,
            cross_check_account_id: None,
        }
    }

    fn with_id(mut row: ObservationInput, suffix: &str) -> ObservationInput {
        row.id = Some(uid(suffix));
        row
    }

    fn joined_pair(hint: &str, statement: &str, days: i64) -> JoinedHint {
        JoinedHint {
            hint_observation_id: uid(hint),
            statement_observation_id: uid(statement),
            day_difference: days,
        }
    }

    fn tie(hints: &[&str], statements: &[&str]) -> AmbiguousHintTie {
        AmbiguousHintTie {
            hint_observation_ids: hints.iter().map(|suffix| uid(suffix)).collect(),
            statement_observation_ids: statements.iter().map(|suffix| uid(suffix)).collect(),
        }
    }

    #[test]
    fn hint_join_reports_joined_unjoined_and_unhinted() {
        let (_tmp, mut kernel, books) = kernel_with_chart("join-counts");
        let checking = checking_account(&mut kernel);
        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        let (hint, statement) = ensure_two_feeds(&mut tx);
        let cross = tx.ensure_cross_check_account("payroll").expect("payroll");
        let mut payroll = with_id(
            movement("", "payroll", "2025-10-03", "outflow", 5100, 0x90),
            "HX01",
        );
        payroll.financial_account_id.clear();
        payroll.cross_check_account_id = Some(cross);
        let mut posted_hint = with_id(
            movement(&books.card_fin, "post", "2025-10-02", "outflow", 4800, 0x31),
            "HJ02",
        );
        posted_hint.posted_date = Some("2025-09-01".to_string());
        let mut posted_statement = with_id(
            movement(
                &books.card_fin,
                "post-stmt",
                "2025-10-02",
                "outflow",
                4800,
                0x32,
            ),
            "SJ02",
        );
        posted_statement.posted_date = Some("2025-11-01".to_string());
        tx.import_observations(batch(
            &hint,
            vec![
                with_id(
                    movement(&books.card_fin, "join", "2025-10-02", "outflow", 4200, 0x33),
                    "HJ01",
                ),
                posted_hint,
                with_id(
                    movement(&books.card_fin, "edge", "2025-10-01", "outflow", 4900, 0x34),
                    "HJ03",
                ),
                with_id(
                    movement(&books.card_fin, "far", "2025-10-02", "outflow", 4300, 0x35),
                    "HA01",
                ),
                with_id(
                    movement(&books.card_fin, "dir", "2025-10-02", "outflow", 4400, 0x36),
                    "HA02",
                ),
                with_id(
                    movement(&books.card_fin, "amt", "2025-10-02", "outflow", 4500, 0x37),
                    "HA03",
                ),
                with_id(
                    movement(&books.card_fin, "acct", "2025-10-02", "outflow", 4700, 0x38),
                    "HA04",
                ),
                payroll,
            ],
        ))
        .expect("hints");
        tx.import_observations(batch(
            &statement,
            vec![
                with_id(
                    movement(
                        &books.card_fin,
                        "join-stmt",
                        "2025-10-03",
                        "outflow",
                        4200,
                        0x41,
                    ),
                    "SJ01",
                ),
                posted_statement,
                with_id(
                    movement(
                        &books.card_fin,
                        "edge-stmt",
                        "2025-10-04",
                        "outflow",
                        4900,
                        0x42,
                    ),
                    "SJ03",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "far-stmt",
                        "2025-10-06",
                        "outflow",
                        4300,
                        0x43,
                    ),
                    "SA01",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "dir-stmt",
                        "2025-10-02",
                        "inflow",
                        4400,
                        0x44,
                    ),
                    "SA02",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "amt-stmt",
                        "2025-10-02",
                        "outflow",
                        4600,
                        0x45,
                    ),
                    "SA03",
                ),
                with_id(
                    movement(&checking, "acct-stmt", "2025-10-02", "outflow", 4700, 0x46),
                    "SA04",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "only-stmt",
                        "2025-10-08",
                        "inflow",
                        5200,
                        0x47,
                    ),
                    "SA05",
                ),
            ],
        ))
        .expect("statements");
        tx.commit().expect("commit");

        let rev = kernel.revision().expect("rev");
        let stored = count(&kernel, "SELECT count(*) FROM observations");
        let join =
            hint_join(&kernel, std::slice::from_ref(&hint), HINT_JOIN_WINDOW_DAYS).expect("join");
        assert_eq!(kernel.revision().expect("rev"), rev);
        assert_eq!(count(&kernel, "SELECT count(*) FROM observations"), stored);
        assert_eq!(
            join.joined,
            vec![
                joined_pair("HJ02", "SJ02", 0),
                joined_pair("HJ01", "SJ01", 1),
                joined_pair("HJ03", "SJ03", 3),
            ]
        );
        assert_eq!(
            join.unjoined_hint_ids,
            vec![
                uid("HA04"),
                uid("HA03"),
                uid("HA02"),
                uid("HA01"),
                uid("HX01")
            ]
        );
        assert_eq!(
            join.unhinted_statement_ids,
            vec![
                uid("SA01"),
                uid("SA02"),
                uid("SA03"),
                uid("SA04"),
                uid("SA05")
            ]
        );
        assert!(join.ambiguous.is_empty());
        assert_eq!(
            join.counts(),
            HintJoinCounts {
                joined: 3,
                unjoined: 5,
                unhinted: 5,
                ambiguous: 0,
                split: 0,
            }
        );
        let again =
            hint_join(&kernel, std::slice::from_ref(&hint), HINT_JOIN_WINDOW_DAYS).expect("again");
        assert_eq!(again, join);

        let unnamed = hint_join(&kernel, &[], HINT_JOIN_WINDOW_DAYS).expect("no hint feed");
        assert!(unnamed.joined.is_empty());
        assert!(unnamed.unjoined_hint_ids.is_empty());
        assert!(unnamed.ambiguous.is_empty());
        assert_eq!(unnamed.unhinted_statement_ids.len(), stored as usize - 1);
        let ignored = hint_join(&kernel, &["not-a-feed".to_string()], HINT_JOIN_WINDOW_DAYS)
            .expect("ignored");
        assert_eq!(ignored, unnamed);
    }

    #[test]
    fn hint_join_window_is_inclusive_and_reversible() {
        let (_tmp, mut kernel, books) = kernel_with_chart("join-window");
        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        let (hint, statement) = ensure_two_feeds(&mut tx);
        tx.import_observations(batch(
            &hint,
            vec![with_id(
                movement(&books.card_fin, "gap", "2025-10-02", "outflow", 2700, 0x51),
                "HW01",
            )],
        ))
        .expect("hint");
        tx.import_observations(batch(
            &statement,
            vec![with_id(
                movement(
                    &books.card_fin,
                    "gap-stmt",
                    "2025-10-04",
                    "outflow",
                    2700,
                    0x52,
                ),
                "SW01",
            )],
        ))
        .expect("statement");
        tx.commit().expect("commit");

        let wide =
            hint_join(&kernel, std::slice::from_ref(&hint), HINT_JOIN_WINDOW_DAYS).expect("wide");
        assert_eq!(wide.joined, vec![joined_pair("HW01", "SW01", 2)]);
        let edge = hint_join(&kernel, std::slice::from_ref(&hint), 2).expect("edge");
        assert_eq!(edge.joined, vec![joined_pair("HW01", "SW01", 2)]);
        let narrow = hint_join(&kernel, &[hint], 1).expect("narrow");
        assert!(narrow.joined.is_empty());
        assert_eq!(narrow.unjoined_hint_ids, vec![uid("HW01")]);
        assert_eq!(narrow.unhinted_statement_ids, vec![uid("SW01")]);
        assert!(narrow.ambiguous.is_empty());
    }

    #[test]
    fn hint_join_flags_ties_and_does_not_guess() {
        let (_tmp, mut kernel, books) = kernel_with_chart("join-ties");
        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        let (hint, statement) = ensure_two_feeds(&mut tx);
        tx.import_observations(batch(
            &hint,
            vec![
                with_id(
                    movement(&books.card_fin, "h-b", "2025-10-08", "outflow", 1800, 0x61),
                    "HN02",
                ),
                with_id(
                    movement(&books.card_fin, "h-a", "2025-10-08", "outflow", 1800, 0x62),
                    "HN01",
                ),
                with_id(
                    movement(&books.card_fin, "solo", "2025-10-09", "outflow", 1900, 0x63),
                    "HN11",
                ),
                with_id(
                    movement(&books.card_fin, "a-row", "2025-10-11", "inflow", 2100, 0x64),
                    "HN21",
                ),
                with_id(
                    movement(&books.card_fin, "b-row", "2025-10-11", "inflow", 2100, 0x65),
                    "HN22",
                ),
                with_id(
                    movement(&books.card_fin, "z-b", "2025-10-02", "outflow", 1700, 0x66),
                    "HN41",
                ),
                with_id(
                    movement(&books.card_fin, "z-a", "2025-10-02", "outflow", 1700, 0x67),
                    "HN42",
                ),
            ],
        ))
        .expect("hints");
        tx.import_observations(batch(
            &statement,
            vec![
                with_id(
                    movement(&books.card_fin, "s-b", "2025-10-08", "outflow", 1800, 0x71),
                    "ST02",
                ),
                with_id(
                    movement(&books.card_fin, "s-a", "2025-10-08", "outflow", 1800, 0x72),
                    "ST01",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "s-one",
                        "2025-10-09",
                        "outflow",
                        1900,
                        0x73,
                    ),
                    "ST11",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "s-two",
                        "2025-10-10",
                        "outflow",
                        1900,
                        0x74,
                    ),
                    "ST12",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "s-only",
                        "2025-10-11",
                        "inflow",
                        2100,
                        0x75,
                    ),
                    "ST21",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "s-near",
                        "2025-10-02",
                        "outflow",
                        1700,
                        0x76,
                    ),
                    "ST41",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "s-farther",
                        "2025-10-04",
                        "outflow",
                        1700,
                        0x77,
                    ),
                    "ST42",
                ),
            ],
        ))
        .expect("statements");
        tx.commit().expect("commit");

        let join = hint_join(&kernel, &[hint], HINT_JOIN_WINDOW_DAYS).expect("join");
        assert!(join.joined.is_empty());
        assert!(join.unjoined_hint_ids.is_empty());
        assert!(join.unhinted_statement_ids.is_empty());
        assert_eq!(
            join.ambiguous,
            vec![
                tie(&["HN21", "HN22"], &["ST21"]),
                tie(&["HN01", "HN02"], &["ST01", "ST02"]),
                tie(&["HN11"], &["ST11", "ST12"]),
                tie(&["HN42", "HN41"], &["ST41", "ST42"]),
            ]
        );
        assert_eq!(join.counts().ambiguous, 4);
    }

    #[test]
    fn hint_join_assigns_the_only_maximum_matching() {
        let (_tmp, mut kernel, books) = kernel_with_chart("join-forced");
        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        let (hint, statement) = ensure_two_feeds(&mut tx);
        // The closer pair is not the only way to match both hints. H1 is three
        // days from S1 and zero days from S2; H2 can reach only S2.
        tx.import_observations(batch(
            &hint,
            vec![
                with_id(
                    movement(
                        &books.card_fin,
                        "hint-close",
                        "2025-10-04",
                        "outflow",
                        2500,
                        0x81,
                    ),
                    "HN31",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "hint-late",
                        "2025-10-06",
                        "outflow",
                        2500,
                        0x82,
                    ),
                    "HN32",
                ),
            ],
        ))
        .expect("hints");
        tx.import_observations(batch(
            &statement,
            vec![
                with_id(
                    movement(
                        &books.card_fin,
                        "s-early",
                        "2025-10-01",
                        "outflow",
                        2500,
                        0x83,
                    ),
                    "ST31",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "s-mid",
                        "2025-10-04",
                        "outflow",
                        2500,
                        0x84,
                    ),
                    "ST32",
                ),
            ],
        ))
        .expect("statements");
        tx.commit().expect("commit");

        let join = hint_join(&kernel, &[hint], HINT_JOIN_WINDOW_DAYS).expect("join");
        assert_eq!(
            join.joined,
            vec![
                joined_pair("HN32", "ST32", 2),
                joined_pair("HN31", "ST31", 3),
            ]
        );
        assert!(join.unjoined_hint_ids.is_empty());
        assert!(join.unhinted_statement_ids.is_empty());
        assert!(join.ambiguous.is_empty());
    }

    #[test]
    fn hint_join_keeps_pairs_outside_the_window_separate() {
        let (_tmp, mut kernel, books) = kernel_with_chart("join-apart");
        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        let (hint, statement) = ensure_two_feeds(&mut tx);
        tx.import_observations(batch(
            &hint,
            vec![
                with_id(
                    movement(&books.card_fin, "late", "2025-10-21", "outflow", 3300, 0x91),
                    "HD02",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "early",
                        "2025-10-01",
                        "outflow",
                        3300,
                        0x92,
                    ),
                    "HD01",
                ),
            ],
        ))
        .expect("hints");
        tx.import_observations(batch(
            &statement,
            vec![
                with_id(
                    movement(
                        &books.card_fin,
                        "late-stmt",
                        "2025-10-21",
                        "outflow",
                        3300,
                        0x93,
                    ),
                    "SD02",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "early-stmt",
                        "2025-10-01",
                        "outflow",
                        3300,
                        0x94,
                    ),
                    "SD01",
                ),
            ],
        ))
        .expect("statements");
        tx.commit().expect("commit");

        let join = hint_join(&kernel, &[hint], HINT_JOIN_WINDOW_DAYS).expect("join");
        assert_eq!(
            join.joined,
            vec![
                joined_pair("HD01", "SD01", 0),
                joined_pair("HD02", "SD02", 0),
            ]
        );
        assert!(join.ambiguous.is_empty());
        assert_eq!(join.counts().joined, 2);
    }

    #[test]
    fn hint_join_orders_pairs_by_day_difference_then_external_id() {
        let (_tmp, mut kernel, books) = kernel_with_chart("join-order");
        let checking = checking_account(&mut kernel);
        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        let (hint, statement) = ensure_two_feeds(&mut tx);
        tx.import_observations(batch(
            &hint,
            vec![
                with_id(
                    movement(&books.card_fin, "m-2", "2025-10-02", "outflow", 6100, 0xA1),
                    "HP02",
                ),
                with_id(
                    movement(&books.card_fin, "m-1", "2025-10-02", "outflow", 6200, 0xA2),
                    "HP01",
                ),
                with_id(
                    movement(&books.card_fin, "m-3", "2025-10-02", "outflow", 6300, 0xA3),
                    "HP03",
                ),
                with_id(
                    movement(&checking, "same", "2025-10-02", "inflow", 6400, 0xA4),
                    "HN02",
                ),
                with_id(
                    movement(&books.card_fin, "same", "2025-10-02", "inflow", 6400, 0xA5),
                    "HN01",
                ),
            ],
        ))
        .expect("hints");
        tx.import_observations(batch(
            &statement,
            vec![
                with_id(
                    movement(
                        &books.card_fin,
                        "m-2-stmt",
                        "2025-10-02",
                        "outflow",
                        6100,
                        0xB1,
                    ),
                    "SP12",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "m-1-stmt",
                        "2025-10-04",
                        "outflow",
                        6200,
                        0xB2,
                    ),
                    "SP11",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "m-3-stmt",
                        "2025-10-04",
                        "outflow",
                        6300,
                        0xB3,
                    ),
                    "SP13",
                ),
                with_id(
                    movement(&checking, "same-a", "2025-10-02", "inflow", 6400, 0xB4),
                    "ST01",
                ),
                with_id(
                    movement(
                        &books.card_fin,
                        "same-b",
                        "2025-10-02",
                        "inflow",
                        6400,
                        0xB5,
                    ),
                    "ST02",
                ),
            ],
        ))
        .expect("statements");
        tx.commit().expect("commit");

        let join = hint_join(&kernel, &[hint], HINT_JOIN_WINDOW_DAYS).expect("join");
        assert_eq!(
            join.joined,
            vec![
                joined_pair("HP02", "SP12", 0),
                joined_pair("HN02", "ST01", 0),
                joined_pair("HN01", "ST02", 0),
                joined_pair("HP01", "SP11", 2),
                joined_pair("HP03", "SP13", 2),
            ]
        );
    }

    #[test]
    fn hint_join_uses_the_current_revision_and_skips_voids_and_corroboration() {
        let (_tmp, mut kernel, books) = kernel_with_chart("join-live");
        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        let (hint, statement) = ensure_two_feeds(&mut tx);
        tx.import_observations(batch(
            &hint,
            vec![with_id(
                movement(
                    &books.card_fin,
                    "live-hint",
                    "2025-10-10",
                    "outflow",
                    4200,
                    0xC1,
                ),
                "HV01",
            )],
        ))
        .expect("hint");
        tx.import_observations(batch(
            &statement,
            vec![with_id(
                movement(
                    &books.card_fin,
                    "live-stmt",
                    "2025-10-01",
                    "outflow",
                    4200,
                    0xC2,
                ),
                "SV01",
            )],
        ))
        .expect("statement");
        tx.commit().expect("commit");

        let apart =
            hint_join(&kernel, std::slice::from_ref(&hint), HINT_JOIN_WINDOW_DAYS).expect("apart");
        assert!(apart.joined.is_empty());
        assert_eq!(apart.unjoined_hint_ids, vec![uid("HV01")]);
        assert_eq!(apart.unhinted_statement_ids, vec![uid("SV01")]);

        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("revise");
        tx.import_observations(batch(
            &statement,
            vec![with_id(
                movement(
                    &books.card_fin,
                    "live-stmt",
                    "2025-10-12",
                    "outflow",
                    4200,
                    0xC3,
                ),
                "SV99",
            )],
        ))
        .expect("revision");
        tx.commit().expect("commit revision");

        let rev = kernel.revision().expect("rev");
        let stored = count(&kernel, "SELECT count(*) FROM observations");
        let joined =
            hint_join(&kernel, std::slice::from_ref(&hint), HINT_JOIN_WINDOW_DAYS).expect("joined");
        assert_eq!(kernel.revision().expect("rev"), rev);
        assert_eq!(count(&kernel, "SELECT count(*) FROM observations"), stored);
        assert_eq!(joined.joined, vec![joined_pair("HV01", "SV01", 2)]);

        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("corroborate");
        let mut extra = with_id(
            movement(
                &books.card_fin,
                "live-extra",
                "2025-10-12",
                "outflow",
                4200,
                0xC4,
            ),
            "SV02",
        );
        extra.corroborates_id = Some(uid("SV01"));
        tx.import_observations(batch(&statement, vec![extra]))
            .expect("corroboration");
        tx.commit().expect("commit corroboration");
        let still =
            hint_join(&kernel, std::slice::from_ref(&hint), HINT_JOIN_WINDOW_DAYS).expect("still");
        assert_eq!(still.joined, vec![joined_pair("HV01", "SV01", 2)]);
        assert!(still.ambiguous.is_empty());

        let rev = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(rev)).expect("void");
        tx.void_observation(&uid("SV01"), "duplicate")
            .expect("void");
        tx.commit().expect("commit void");
        let voided = hint_join(&kernel, &[hint], HINT_JOIN_WINDOW_DAYS).expect("voided");
        assert!(voided.joined.is_empty());
        assert!(voided.ambiguous.is_empty());
        assert_eq!(voided.unjoined_hint_ids, vec![uid("HV01")]);
        assert!(voided.unhinted_statement_ids.is_empty());
        assert!(!voided.unjoined_hint_ids.contains(&uid("SV01")));
    }

    fn split_hint(id: &str, day: i64, amount_minor: i64, payee: &str) -> SplitHintRow {
        SplitHintRow {
            id: id.to_string(),
            external_id: format!("x-{id}"),
            account_id: "card".to_string(),
            day,
            direction: "outflow".to_string(),
            amount_minor,
            payee: normalize_payee(payee),
        }
    }

    fn split_statement(id: &str, day: i64, amount_minor: i64) -> SplitStatementRow {
        SplitStatementRow {
            id: id.to_string(),
            account_id: "card".to_string(),
            day,
            direction: "outflow".to_string(),
            amount_minor,
        }
    }

    #[test]
    fn match_splits_joins_rows_that_sum_exactly_to_one_line() {
        let hints = vec![
            split_hint("h2", 10, 2_500, "Tansy  Outfitters"),
            split_hint("h1", 10, 5_000, "tansy outfitters"),
            split_hint("h3", 10, 1_500, "TANSY OUTFITTERS"),
        ];
        let statements = vec![
            split_statement("s1", 11, 9_000),
            split_statement("s2", 11, 8_000),
        ];
        let outcome = match_splits(&hints, &statements, HINT_JOIN_WINDOW_DAYS);
        assert!(outcome.ties.is_empty());
        assert_eq!(
            outcome.matched,
            vec![SplitHintMatch {
                hint_observation_ids: vec!["h1".into(), "h2".into(), "h3".into()],
                statement_observation_id: "s1".into(),
                day_difference: 1,
            }]
        );
    }

    #[test]
    fn match_splits_never_matches_a_partial_sum() {
        let hints = vec![
            split_hint("h1", 10, 5_000, "Tansy"),
            split_hint("h2", 10, 2_500, "Tansy"),
            split_hint("h3", 10, 1_500, "Tansy"),
        ];
        // 7_500 is h1 + h2 only; the whole group sums to 9_000.
        let statements = vec![split_statement("s1", 10, 7_500)];
        assert_eq!(
            match_splits(&hints, &statements, 3),
            SplitOutcome::default()
        );
    }

    #[test]
    fn match_splits_needs_same_payee_day_account_direction_and_window() {
        let mut other_account = split_hint("h4", 10, 1_000, "Tansy");
        other_account.account_id = "checking".into();
        let mut inflow = split_hint("h5", 10, 1_000, "Tansy");
        inflow.direction = "inflow".into();
        let hints = vec![
            split_hint("h1", 10, 1_000, "Tansy"),
            split_hint("h2", 10, 1_000, "Thistle"),
            split_hint("h3", 11, 1_000, "Tansy"),
            other_account,
            inflow,
        ];
        let statements = vec![split_statement("s1", 10, 2_000)];
        assert_eq!(
            match_splits(&hints, &statements, 3),
            SplitOutcome::default()
        );
        // Same payee and day, but the statement line is out of the window.
        let hints = vec![
            split_hint("h1", 10, 1_000, "Tansy"),
            split_hint("h2", 10, 1_000, "Tansy"),
        ];
        let far = vec![split_statement("s1", 14, 2_000)];
        assert_eq!(match_splits(&hints, &far, 3), SplitOutcome::default());
        // An empty payee never forms a split.
        let blank = vec![
            split_hint("h1", 10, 1_000, " "),
            split_hint("h2", 10, 1_000, ""),
        ];
        let line = vec![split_statement("s1", 10, 2_000)];
        assert_eq!(match_splits(&blank, &line, 3), SplitOutcome::default());
    }

    #[test]
    fn match_splits_reports_a_tie_and_guesses_nothing() {
        let hints = vec![
            split_hint("h1", 10, 1_000, "Tansy"),
            split_hint("h2", 10, 1_000, "Tansy"),
        ];
        let statements = vec![
            split_statement("s2", 11, 2_000),
            split_statement("s1", 9, 2_000),
        ];
        let outcome = match_splits(&hints, &statements, 3);
        assert!(outcome.matched.is_empty());
        assert_eq!(
            outcome.ties,
            vec![AmbiguousHintTie {
                hint_observation_ids: vec!["h1".into(), "h2".into()],
                statement_observation_ids: vec!["s1".into(), "s2".into()],
            }]
        );
    }

    #[test]
    fn match_splits_is_deterministic_under_input_order() {
        let hints = vec![
            split_hint("a1", 10, 700, "Tansy"),
            split_hint("a2", 10, 300, "Tansy"),
            split_hint("b1", 12, 400, "Wren Cafe"),
            split_hint("b2", 12, 400, "Wren Cafe"),
        ];
        let statements = vec![
            split_statement("s1", 10, 1_000),
            split_statement("s2", 13, 800),
        ];
        let first = match_splits(&hints, &statements, 3);
        let mut reversed_hints = hints.clone();
        reversed_hints.reverse();
        let mut reversed_statements = statements.clone();
        reversed_statements.reverse();
        assert_eq!(
            match_splits(&reversed_hints, &reversed_statements, 3),
            first
        );
        assert_eq!(first.matched.len(), 2);
        assert_eq!(first.matched[0].statement_observation_id, "s1");
        assert_eq!(
            first.matched[1].hint_observation_ids,
            vec!["b1".to_string(), "b2".to_string()]
        );
    }

    #[test]
    fn normalize_payee_collapses_case_and_space() {
        assert_eq!(
            normalize_payee("  Tansy\tOutfitters  CO "),
            "tansy outfitters co"
        );
        assert_eq!(normalize_payee("   "), "");
    }

    #[test]
    fn evidence_documents_list_by_media_type_with_links_and_bytes() {
        let tmp = Tmp::new("evidence-read");
        let mut kernel = open_import(tmp.path());
        let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
        let wanted = tx
            .put_evidence(NewEvidence {
                bytes: b"synthetic-statement".to_vec(),
                filename: None,
                media_type: Some("application/x-synthetic".to_string()),
            })
            .expect("put");
        tx.put_evidence(NewEvidence {
            bytes: b"other".to_vec(),
            filename: None,
            media_type: Some("text/plain".to_string()),
        })
        .expect("put other");
        tx.commit().expect("commit");
        let docs = evidence_documents(&kernel, "application/x-synthetic").expect("docs");
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].id, wanted.document_id);
        assert!(docs[0].observation_ids.is_empty());
        assert_eq!(
            evidence_bytes(&kernel, &wanted.document_id).expect("bytes"),
            Some(b"synthetic-statement".to_vec())
        );
        assert_eq!(
            evidence_bytes(&kernel, "01ARZ3NDEKTSV4RRFFQ69G5FAV").expect("unknown"),
            None
        );
        std::fs::write(tmp.path().join("evidence").join(&wanted.hash), b"tampered")
            .expect("tamper");
        assert_eq!(
            evidence_bytes(&kernel, &wanted.document_id)
                .unwrap_err()
                .code,
            Code::EvidenceHashMismatch
        );
    }
}
