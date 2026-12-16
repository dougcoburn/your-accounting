//! Claims (ADR 0001, ADR 0013 section 4): the obligation a cross-entity recipe
//! half opens in a receivable or payable ledger account, and the settlement
//! rows that pay or forgive it. The tables are kernel-owned (ADR 0011).
//!
//! An obligation is derived from one staged posting: its party, ledger
//! account, currency and amount. A settlement names an obligation and an
//! event staged in the same commit whose posting reduces that claim. The
//! schema triggers cap settlements at the open amount.

use std::collections::BTreeMap;

use rusqlite::{params, OptionalExtension};

use crate::v2::error::{Code, Error};
use crate::v2::sqlmap::{map_sql, SqlSite};
use crate::v2::store::{Kernel, Transaction};
use crate::v2::types::require_ulid;

/// Open a claim on one staged receivable or payable posting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewObligation {
    pub id: Option<String>,
    pub posting_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimSettlementKind {
    Payment,
    Forgiveness,
}

impl ClaimSettlementKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Payment => "payment",
            Self::Forgiveness => "forgiveness",
        }
    }
}

/// Pay or forgive part of an open claim with a posting of a staged event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewClaimSettlement {
    pub id: Option<String>,
    pub obligation_id: String,
    pub posting_id: String,
    pub kind: ClaimSettlementKind,
    pub amount_minor: i64,
}

struct StagedPosting {
    event_id: String,
    ledger_account_id: String,
    currency: String,
    side: String,
    amount_minor: i64,
    party_id: Option<String>,
    kind: String,
    event_commit: String,
}

fn claim_error(token: &'static str, ids: Vec<String>) -> Error {
    Error::new(Code::InvalidShape, &["INV-021"], ids).with_token(token)
}

impl Transaction<'_> {
    fn staged_posting(&mut self, posting_id: &str) -> Result<StagedPosting, Error> {
        require_ulid(posting_id).map_err(|e| self.fail(e))?;
        let row = self
            .db()
            .query_row(
                "SELECT p.event_id, p.ledger_account_id, p.currency, p.side, p.amount_minor,
                        p.party_id, a.kind, e.commit_id
                 FROM journal_postings p
                 JOIN ledger_accounts a ON a.id = p.ledger_account_id
                 JOIN accounting_events e ON e.id = p.event_id
                 WHERE p.id = ?1",
                [posting_id],
                |row| {
                    Ok(StagedPosting {
                        event_id: row.get(0)?,
                        ledger_account_id: row.get(1)?,
                        currency: row.get(2)?,
                        side: row.get(3)?,
                        amount_minor: row.get(4)?,
                        party_id: row.get(5)?,
                        kind: row.get(6)?,
                        event_commit: row.get(7)?,
                    })
                },
            )
            .optional();
        let row = match row {
            Ok(row) => row,
            Err(err) => return Err(self.fail(map_sql(err, SqlSite::Read))),
        };
        let Some(row) = row else {
            return Err(self.fail(Error::new(
                Code::UnknownTarget,
                &[],
                vec![posting_id.to_string()],
            )));
        };
        if row.event_commit != self.open_commit_id() {
            return Err(self.fail(claim_error(
                "claim_not_staged",
                vec![posting_id.to_string()],
            )));
        }
        Ok(row)
    }

    /// Open a claim on a receivable posting on the debit side or a payable
    /// posting on the credit side. The posting needs a party. Returns the id.
    pub fn open_obligation(&mut self, new: NewObligation) -> Result<String, Error> {
        self.ensure_open()?;
        let posting = self.staged_posting(&new.posting_id)?;
        let opens = matches!(
            (posting.kind.as_str(), posting.side.as_str()),
            ("receivable", "debit") | ("payable", "credit")
        );
        let Some(party_id) = posting.party_id.clone().filter(|_| opens) else {
            return Err(self.fail(claim_error("claim_posting", vec![new.posting_id])));
        };
        let linked: i64 = match self.db().query_row(
            "SELECT count(*) FROM obligation_postings WHERE posting_id = ?1",
            [&new.posting_id],
            |row| row.get(0),
        ) {
            Ok(n) => n,
            Err(err) => return Err(self.fail(map_sql(err, SqlSite::Read))),
        };
        if linked > 0 {
            return Err(self.fail(Error::new(
                Code::DuplicateId,
                &["INV-021"],
                vec![new.posting_id],
            )));
        }
        let id = self.allocate(new.id)?;
        let commit_id = self.open_commit_id().to_string();
        let recorded_at = self.open_recorded_at().to_string();
        self.insert_staged(
            "INSERT INTO obligations(
                id, party_id, direction, ledger_account_id, currency, original_minor,
                opened_event_id, commit_id, recorded_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                party_id,
                posting.kind,
                posting.ledger_account_id,
                posting.currency,
                posting.amount_minor,
                posting.event_id,
                commit_id,
                recorded_at
            ],
        )?;
        self.insert_staged(
            "INSERT INTO obligation_postings(obligation_id, posting_id) VALUES (?1, ?2)",
            params![id, new.posting_id],
        )?;
        Ok(id)
    }

    /// Pay or forgive part of an open claim. The posting is a staged posting
    /// on the claim's ledger account, with the claim's party and currency, on
    /// the side that reduces it. The amount is at most the open amount.
    pub fn settle_obligation(&mut self, new: NewClaimSettlement) -> Result<String, Error> {
        self.ensure_open()?;
        require_ulid(&new.obligation_id).map_err(|e| self.fail(e))?;
        if new.amount_minor <= 0 {
            return Err(self.fail(claim_error("claim_amount", vec![])));
        }
        let posting = self.staged_posting(&new.posting_id)?;
        let claim = self.db().query_row(
            "SELECT o.party_id, o.direction, o.ledger_account_id, o.currency, b.remaining_minor
             FROM obligations o JOIN obligation_balances b ON b.obligation_id = o.id
             WHERE o.id = ?1",
            [&new.obligation_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        );
        let claim = match claim.optional() {
            Ok(Some(claim)) => claim,
            Ok(None) => {
                return Err(self.fail(Error::new(
                    Code::UnknownTarget,
                    &[],
                    vec![new.obligation_id],
                )))
            }
            Err(err) => return Err(self.fail(map_sql(err, SqlSite::Read))),
        };
        let (party_id, direction, ledger, currency, remaining) = claim;
        let reducing = if direction == "receivable" {
            "credit"
        } else {
            "debit"
        };
        if posting.ledger_account_id != ledger
            || posting.party_id.as_deref() != Some(party_id.as_str())
            || posting.currency != currency
            || posting.side != reducing
            || new.amount_minor > posting.amount_minor
        {
            return Err(self.fail(claim_error("claim_posting", vec![new.posting_id])));
        }
        if new.amount_minor > remaining {
            return Err(self.fail(
                Error::new(Code::InvalidShape, &["ADR 0001"], vec![new.obligation_id])
                    .with_token("claim_exceeded"),
            ));
        }
        let id = self.allocate(new.id)?;
        let commit_id = self.open_commit_id().to_string();
        let recorded_at = self.open_recorded_at().to_string();
        self.insert_staged(
            "INSERT INTO obligation_settlements(
                id, obligation_id, event_id, kind, amount_minor, commit_id, recorded_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                new.obligation_id,
                posting.event_id,
                new.kind.as_str(),
                new.amount_minor,
                commit_id,
                recorded_at
            ],
        )?;
        Ok(id)
    }
}

// ---------------------------------------------------------------- reads

/// One posting of a current recipe half. No memo or description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfLine {
    pub posting_id: String,
    pub ledger_account_id: String,
    /// The ledger kind: receivable, payable, category, ...
    pub kind: String,
    pub side: String,
    pub amount_minor: i64,
    pub currency: String,
    pub party_id: Option<String>,
}

/// One current (not superseded, not a reversal) cross-entity recipe half.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfFact {
    pub event_id: String,
    pub recipe_id: String,
    pub effective_date: String,
    pub recipe_instance_id: String,
    pub counterpart_entity_id: String,
    /// (currency, expected amount), sorted.
    pub expectations: Vec<(String, i64)>,
    pub lines: Vec<HalfLine>,
}

/// One claim whose opening event is current, with its open amount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimRow {
    pub obligation_id: String,
    pub party_id: String,
    pub direction: String,
    pub ledger_account_id: String,
    pub currency: String,
    pub original_minor: i64,
    pub remaining_minor: i64,
    pub opened_event_id: String,
    pub opened_date: String,
    /// The opening event's recipe instance: the claim instance.
    pub recipe_instance_id: Option<String>,
    pub posting_ids: Vec<String>,
}

/// One settlement row whose event is current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimSettlementRow {
    pub id: String,
    pub obligation_id: String,
    pub event_id: String,
    pub kind: String,
    pub amount_minor: i64,
}

/// What the cross-entity screens and the review gate read. No text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaimFacts {
    pub halves: Vec<HalfFact>,
    pub claims: Vec<ClaimRow>,
    pub settlements: Vec<ClaimSettlementRow>,
}

fn read_err(err: rusqlite::Error) -> Error {
    map_sql(err, SqlSite::Read)
}

/// Current recipe halves, claims and settlements, in id order. Read-only.
pub fn claim_facts(kernel: &Kernel) -> Result<ClaimFacts, Error> {
    let conn = kernel.connection();
    let mut halves: BTreeMap<String, HalfFact> = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT id, recipe_id, effective_date, recipe_instance_id, counterpart_entity_id
                 FROM accounting_events
                 WHERE recipe_instance_id IS NOT NULL AND superseded_by IS NULL
                   AND reverses_id IS NULL
                 ORDER BY id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(HalfFact {
                    event_id: row.get(0)?,
                    recipe_id: row.get(1)?,
                    effective_date: row.get(2)?,
                    recipe_instance_id: row.get(3)?,
                    counterpart_entity_id: row.get(4)?,
                    expectations: Vec::new(),
                    lines: Vec::new(),
                })
            })
            .map_err(read_err)?;
        for row in rows {
            let row = row.map_err(read_err)?;
            halves.insert(row.event_id.clone(), row);
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT x.event_id, x.currency, x.expected_amount_minor
                 FROM event_counterpart_expectations x
                 ORDER BY x.event_id, x.currency",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(read_err)?;
        for row in rows {
            let (event, currency, amount) = row.map_err(read_err)?;
            if let Some(half) = halves.get_mut(&event) {
                half.expectations.push((currency, amount));
            }
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT p.event_id, p.id, p.ledger_account_id, a.kind, p.side, p.amount_minor,
                        p.currency, p.party_id
                 FROM journal_postings p
                 JOIN ledger_accounts a ON a.id = p.ledger_account_id
                 JOIN accounting_events e ON e.id = p.event_id
                 WHERE e.recipe_instance_id IS NOT NULL AND e.superseded_by IS NULL
                 ORDER BY p.event_id, p.rowid",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    HalfLine {
                        posting_id: row.get(1)?,
                        ledger_account_id: row.get(2)?,
                        kind: row.get(3)?,
                        side: row.get(4)?,
                        amount_minor: row.get(5)?,
                        currency: row.get(6)?,
                        party_id: row.get(7)?,
                    },
                ))
            })
            .map_err(read_err)?;
        for row in rows {
            let (event, line) = row.map_err(read_err)?;
            if let Some(half) = halves.get_mut(&event) {
                half.lines.push(line);
            }
        }
    }
    let mut claims: BTreeMap<String, ClaimRow> = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT o.id, o.party_id, o.direction, o.ledger_account_id, o.currency,
                        o.original_minor, b.remaining_minor, o.opened_event_id,
                        e.effective_date, e.recipe_instance_id
                 FROM obligations o
                 JOIN obligation_balances b ON b.obligation_id = o.id
                 JOIN accounting_events e ON e.id = o.opened_event_id
                 WHERE e.superseded_by IS NULL
                 ORDER BY o.id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ClaimRow {
                    obligation_id: row.get(0)?,
                    party_id: row.get(1)?,
                    direction: row.get(2)?,
                    ledger_account_id: row.get(3)?,
                    currency: row.get(4)?,
                    original_minor: row.get(5)?,
                    remaining_minor: row.get(6)?,
                    opened_event_id: row.get(7)?,
                    opened_date: row.get(8)?,
                    recipe_instance_id: row.get(9)?,
                    posting_ids: Vec::new(),
                })
            })
            .map_err(read_err)?;
        for row in rows {
            let row = row.map_err(read_err)?;
            claims.insert(row.obligation_id.clone(), row);
        }
    }
    {
        let mut stmt = conn
            .prepare(
                "SELECT obligation_id, posting_id FROM obligation_postings
                 ORDER BY obligation_id, posting_id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(read_err)?;
        for row in rows {
            let (obligation, posting) = row.map_err(read_err)?;
            if let Some(claim) = claims.get_mut(&obligation) {
                claim.posting_ids.push(posting);
            }
        }
    }
    let mut settlements = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT s.id, s.obligation_id, s.event_id, s.kind, s.amount_minor
                 FROM obligation_settlements s
                 JOIN accounting_events e ON e.id = s.event_id
                 WHERE e.superseded_by IS NULL
                 ORDER BY s.id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ClaimSettlementRow {
                    id: row.get(0)?,
                    obligation_id: row.get(1)?,
                    event_id: row.get(2)?,
                    kind: row.get(3)?,
                    amount_minor: row.get(4)?,
                })
            })
            .map_err(read_err)?;
        for row in rows {
            settlements.push(row.map_err(read_err)?);
        }
    }
    Ok(ClaimFacts {
        halves: halves.into_values().collect(),
        claims: claims.into_values().collect(),
        settlements,
    })
}
