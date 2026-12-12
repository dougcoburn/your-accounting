//! Commit validator (U19). Runs inside `commit`, after staging and before
//! participant `validate` and the `commits` row (kernel spec §3.11).
//!
//! Every condition `commits_seal` raises is rejected here first, as the
//! user-correctable code. A later seal raise of one of those conditions is
//! `ValidatorMissed`. Group, claim, and assertion-currency rules live in the
//! settlement module. The closed-month rule is this module's seam: U32
//! defines "closed".

use rusqlite::{params, Connection};

use crate::v2::error::{Code, Error};
use crate::v2::settlement::enforce_staged;
use crate::v2::sqlmap::{map_sql, SqlSite};

/// Whether a commit's earliest effective date falls in a closed month.
///
/// `financial_account_ids` are the accounts the commit posts to, sorted.
/// U32 will recompute balance assertions on or after `earliest_effective_date`
/// for those accounts (kernel spec §3.4, §8.8). Until that definition exists,
/// [`MonthsOpen`] reports nothing closed, and tests install their own seam.
pub trait ClosedMonthCheck: Send {
    fn is_violated(&self, earliest_effective_date: &str, financial_account_ids: &[String]) -> bool;
}

/// The month-1 seam: no month is closed, so the check never rejects a commit.
pub struct MonthsOpen;

impl ClosedMonthCheck for MonthsOpen {
    fn is_violated(
        &self,
        _earliest_effective_date: &str,
        _financial_account_ids: &[String],
    ) -> bool {
        false
    }
}

pub(crate) fn validate(
    conn: &Connection,
    commit_id: &str,
    expected_revision: i64,
    recorded_at: &str,
    closed: &dyn ClosedMonthCheck,
) -> Result<(), Error> {
    let current = one_i64(conn, "SELECT coalesce(max(seq), 0) FROM commits", [])?;
    if current != expected_revision {
        return Err(Error::new(Code::StaleRevision, &["AT-032"], vec![]));
    }
    if let Some(event_id) = one_string(
        conn,
        "SELECT id FROM accounting_events WHERE commit_id = ?1 AND recorded_at IS NOT ?2 LIMIT 1",
        params![commit_id, recorded_at],
    )? {
        return Err(Error::new(
            Code::RecordedAtMismatch,
            &["ADR 0002"],
            vec![event_id],
        ));
    }
    if let Some(event_id) = one_string(
        conn,
        "SELECT e.id FROM accounting_events e
         WHERE e.commit_id = ?1 AND e.recipe_instance_id IS NOT NULL
           AND NOT EXISTS (
             SELECT 1 FROM event_counterpart_expectations x WHERE x.event_id = e.id
           )
         LIMIT 1",
        [commit_id],
    )? {
        return Err(
            Error::new(Code::InvalidShape, &["ADR 0004"], vec![event_id])
                .with_token("counterpart_expectations"),
        );
    }
    if let Some(event_id) = one_string(
        conn,
        "SELECT e.id FROM accounting_events e
         WHERE e.commit_id = ?1
           AND (SELECT count(*) FROM journal_postings p WHERE p.event_id = e.id) < 2
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::InsufficientPostings,
            &["INV-002"],
            vec![event_id],
        ));
    }
    if let Some(event_id) = one_string(
        conn,
        "SELECT p.event_id FROM journal_postings p
         JOIN accounting_events e ON e.id = p.event_id
         WHERE e.commit_id = ?1
         GROUP BY p.event_id, p.currency
         HAVING sum(CASE p.side WHEN 'debit' THEN p.amount_minor ELSE -p.amount_minor END) <> 0
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(Code::Unbalanced, &["INV-001"], vec![event_id]));
    }
    if let Some(event_id) = one_string(
        conn,
        "SELECT r.id FROM accounting_events r
         JOIN journal_postings p ON p.event_id IN (r.id, r.reverses_id)
         WHERE r.commit_id = ?1 AND r.reverses_id IS NOT NULL
         GROUP BY r.id, p.ledger_account_id, p.currency
         HAVING sum(CASE p.side WHEN 'debit' THEN p.amount_minor ELSE -p.amount_minor END) <> 0
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::ReversalDoesNotCancel,
            &["ADR 0002"],
            vec![event_id],
        ));
    }
    if let Some(event_id) = one_string(
        conn,
        "SELECT r.id FROM accounting_events r
         JOIN accounting_events o ON o.id = r.reverses_id
         WHERE r.commit_id = ?1 AND (o.superseded_by IS NOT r.id)
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::SupersedeMissing,
            &["ADR 0002"],
            vec![event_id],
        ));
    }
    enforce_staged(conn, commit_id)?;
    closed_month(conn, commit_id, closed)
}

fn closed_month(
    conn: &Connection,
    commit_id: &str,
    closed: &dyn ClosedMonthCheck,
) -> Result<(), Error> {
    let Some(earliest) = one_string(
        conn,
        "SELECT min(effective_date) FROM accounting_events WHERE commit_id = ?1",
        [commit_id],
    )?
    else {
        return Ok(());
    };
    let accounts = string_list(
        conn,
        "SELECT DISTINCT a.financial_account_id
         FROM journal_postings p
         JOIN accounting_events e ON e.id = p.event_id
         JOIN ledger_accounts a ON a.id = p.ledger_account_id
         WHERE e.commit_id = ?1 AND a.financial_account_id IS NOT NULL
         ORDER BY a.financial_account_id",
        commit_id,
    )?;
    if !closed.is_violated(&earliest, &accounts) {
        return Ok(());
    }
    let events = string_list(
        conn,
        "SELECT id FROM accounting_events WHERE commit_id = ?1 ORDER BY id",
        commit_id,
    )?;
    Err(Error::new(
        Code::ClosedMonthViolation,
        &["ADR 0002"],
        events,
    ))
}

fn read_err(err: rusqlite::Error) -> Error {
    map_sql(err, SqlSite::Read)
}

fn one_string(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Option<String>, Error> {
    match conn.query_row(sql, params, |row| row.get::<_, Option<String>>(0)) {
        Ok(value) => Ok(value),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(err) => Err(read_err(err)),
    }
}

fn one_i64(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<i64, Error> {
    conn.query_row(sql, params, |row| row.get(0))
        .map_err(read_err)
}

fn string_list(conn: &Connection, sql: &str, param: &str) -> Result<Vec<String>, Error> {
    let mut stmt = conn.prepare(sql).map_err(read_err)?;
    let rows = stmt
        .query_map([param], |row| row.get(0))
        .map_err(read_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(read_err)?);
    }
    Ok(out)
}
