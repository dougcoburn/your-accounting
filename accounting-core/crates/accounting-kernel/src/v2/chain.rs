//! Statement chain review (ADR 0014).
//!
//! Openings are derived, never stored. A statement's opening is its current
//! closing (`balance_assertions`) minus the net movement its file showed
//! (`statement_movements`, a cache rewritten on re-import), or, for a
//! statement without a cached movement (imported before migration 3), minus
//! the net of the stored statement transactions dated inside its period. The account's opening
//! balance is the derived opening of its earliest statement, so it moves back
//! by itself when an older statement is imported.
//!
//! A statement's previous statement is the latest stored statement of the
//! same account whose period ends before it starts. A pair is adjacent when
//! the later period starts at most [`ADJACENT_DAYS`] days after the earlier
//! one ends. Only an adjacent pair is validated: a derived opening that is
//! not the earlier closing is a `balance_mismatch` account issue the owner
//! resolves. A pair further apart is a [`CoverageGap`]: information (the
//! uncovered dates and the net movement still to account for), computed on
//! the fly, never stored, gone once statements fill it. Coverage gaps are found
//! from the union of
//! all statement periods (overlapping, touching and adjacent periods merge),
//! separately from the balance comparisons, so an overlapping statement that
//! covers the days between two others leaves no gap.
//!
//! `sync_account_issues` recomputes every pair of one account, so a statement
//! imported out of order rechecks its neighbours on both sides: a pair that
//! ties again (or is no longer adjacent) is `cleared`, a new mismatch is
//! `open`. The owner `resolve`s a mismatch with a note; a resolved pair with
//! the same balances is not reopened. Issues are never deleted. These writes
//! are not commits: they change no revision and no journal row.

use std::collections::HashMap;

use rusqlite::{params, OptionalExtension};

use crate::v2::error::{Code, Error};
use crate::v2::sqlmap::{map_sql, SqlSite};
use crate::v2::store::Kernel;

/// The most days a later statement may start after the earlier one ends and
/// still be checked against it (a balance mismatch). Further apart is a
/// coverage gap.
pub const ADJACENT_DAYS: i64 = 7;

/// The net movement one imported statement file showed: closing minus
/// opening, in the closing's stored sign (deposit: held; card and loan: owed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementMovement {
    pub financial_account_id: String,
    pub period_start: String,
    pub period_end: String,
    pub movement_minor: i64,
    /// The file printed no opening; it was computed from the closing and the
    /// transactions.
    pub opening_computed: bool,
}

/// One stored statement with its current closing and derived opening.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainStatement {
    pub id: String,
    pub period_start: String,
    pub period_end: String,
    pub closing_minor: i64,
    pub opening_minor: i64,
    /// `printed` or `computed` (from the statement file), or `derived` (from
    /// the stored transactions dated in its period; no cached movement).
    pub opening_source: String,
    pub currency: String,
}

/// Days between two adjacent-enough statements the chain does not cover, and
/// the net movement still to account for there. Information, not an issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageGap {
    pub financial_account_id: String,
    pub prior_statement_id: String,
    pub statement_id: String,
    pub prior_period_end: String,
    pub prior_closing_minor: i64,
    pub period_start: String,
    pub opening_minor: i64,
    pub opening_source: String,
    /// Uncovered days, inclusive.
    pub gap_start: String,
    pub gap_end: String,
    /// Days from the earlier period end to the later period start (more than
    /// [`ADJACENT_DAYS`]).
    pub days_apart: i64,
    /// Later opening minus earlier closing, in the stored sign.
    pub movement_minor: i64,
    pub currency: String,
}

/// The account's opening balance: the derived opening of its earliest statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedOpening {
    pub statement_id: String,
    pub period_start: String,
    pub opening_minor: i64,
    pub opening_source: String,
    pub currency: String,
}

/// An account's stored statements in chain order, with what is derived from them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountChain {
    pub statements: Vec<ChainStatement>,
    pub opening: Option<DerivedOpening>,
    /// Oldest first.
    pub gaps: Vec<CoverageGap>,
}

/// One balance mismatch between two adjacent statements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountIssue {
    pub id: String,
    pub financial_account_id: String,
    /// `balance_mismatch`.
    pub kind: String,
    pub prior_statement_id: String,
    pub statement_id: String,
    pub prior_period_end: String,
    pub period_start: String,
    pub prior_closing_minor: i64,
    pub opening_minor: i64,
    /// `printed`, `computed` or `derived` (see [`ChainStatement`]).
    pub opening_source: String,
    pub currency: String,
    /// `open`, `cleared` or `resolved`.
    pub status: String,
    pub detected_at: String,
    pub closed_at: Option<String>,
    pub resolution_note: Option<String>,
}

/// What one `sync_account_issues` changed, and what is open afterwards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueSync {
    pub opened: Vec<AccountIssue>,
    pub cleared: Vec<AccountIssue>,
    pub open: Vec<AccountIssue>,
    /// Coverage gaps now (information, oldest first).
    pub gaps: Vec<CoverageGap>,
    /// Gaps that existed before the import and are gone now (filled, or
    /// narrowed into the ones in `gaps`). Set by the caller that knows the
    /// gaps before; empty otherwise.
    pub gaps_filled: Vec<CoverageGap>,
    /// The account's derived opening balance now.
    pub opening: Option<DerivedOpening>,
}

/// The statement after a period, for a preview's next-side check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStatement {
    pub period_start: String,
    pub period_end: String,
    pub opening_minor: i64,
    pub opening_source: String,
}

/// Days since 1970-01-01 (proleptic Gregorian), or `None` if not a date.
fn day_number(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn from_day_number(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The days strictly between `prior_end` and `start`, as inclusive bounds.
pub fn date_gap(prior_end: &str, start: &str) -> Option<(String, String)> {
    let first = day_number(prior_end)? + 1;
    let last = day_number(start)? - 1;
    (first <= last).then(|| (from_day_number(first), from_day_number(last)))
}

/// Days from `prior_end` to `start` (1 for back-to-back periods).
pub fn days_apart(prior_end: &str, start: &str) -> Option<i64> {
    Some(day_number(start)? - day_number(prior_end)?)
}

/// The later statement starts within [`ADJACENT_DAYS`] of the earlier end,
/// so its opening is checked against the earlier closing. Dates that do not
/// parse count as adjacent (checked, never silently skipped).
pub fn is_adjacent(prior_end: &str, start: &str) -> bool {
    days_apart(prior_end, start).is_none_or(|days| days <= ADJACENT_DAYS)
}

/// Credit card, loan and other liability accounts store the amount owed.
fn owed_kind(kind: &str) -> bool {
    matches!(kind, "credit_card" | "loan" | "other_liability")
}

/// A pair of a chain: indexes of the earlier and the later statement.
fn pairs(rows: &[ChainStatement]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        // Rows are ordered by period end: the prior is the last row that
        // ends before this one starts.
        let prior = rows
            .iter()
            .enumerate()
            .filter(|(_, other)| other.period_end < row.period_start)
            .map(|(position, _)| position)
            .next_back();
        if let Some(prior) = prior {
            out.push((prior, index));
        }
    }
    out
}

/// The covered stretches of an account: statement periods merged when they
/// overlap, touch (the next starts the day after the earlier ends) or are
/// [`is_adjacent`] (at most [`ADJACENT_DAYS`] days after). Each stretch is
/// `(first, last)`: `first` starts it, `last` is the statement whose period
/// end reaches furthest (ties: the later period start, then id).
fn covered_stretches(rows: &[ChainStatement]) -> Vec<(usize, usize)> {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (&rows[a], &rows[b]);
        (
            a.period_start.as_str(),
            a.period_end.as_str(),
            a.id.as_str(),
        )
            .cmp(&(
                b.period_start.as_str(),
                b.period_end.as_str(),
                b.id.as_str(),
            ))
    });
    let mut out: Vec<(usize, usize)> = Vec::new();
    for index in order {
        let row = &rows[index];
        if let Some(stretch) = out.last_mut() {
            let reach = &rows[stretch.1];
            let joins = row.period_start.as_str() <= reach.period_end.as_str()
                || is_adjacent(&reach.period_end, &row.period_start);
            if joins {
                let further = (
                    row.period_end.as_str(),
                    row.period_start.as_str(),
                    row.id.as_str(),
                ) > (
                    reach.period_end.as_str(),
                    reach.period_start.as_str(),
                    reach.id.as_str(),
                );
                if further {
                    stretch.1 = index;
                }
                continue;
            }
        }
        out.push((index, index));
    }
    out
}

const ISSUE_COLUMNS: &str = "id, financial_account_id, kind, prior_statement_id, statement_id,
    prior_period_end, period_start, prior_closing_minor, opening_minor,
    opening_source, currency, status, detected_at, closed_at, resolution_note";

fn issue_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountIssue> {
    Ok(AccountIssue {
        id: row.get(0)?,
        financial_account_id: row.get(1)?,
        kind: row.get(2)?,
        prior_statement_id: row.get(3)?,
        statement_id: row.get(4)?,
        prior_period_end: row.get(5)?,
        period_start: row.get(6)?,
        prior_closing_minor: row.get(7)?,
        opening_minor: row.get(8)?,
        opening_source: row.get(9)?,
        currency: row.get(10)?,
        status: row.get(11)?,
        detected_at: row.get(12)?,
        closed_at: row.get(13)?,
        resolution_note: row.get(14)?,
    })
}

fn read_err(err: rusqlite::Error) -> Error {
    map_sql(err, SqlSite::Read)
}

fn write_err(err: rusqlite::Error) -> Error {
    map_sql(err, SqlSite::Staging)
}

impl Kernel {
    /// Record (or rewrite) the net movement a stored statement's file showed.
    /// Returns false, and writes nothing, when no statement for that account
    /// and period exists.
    pub fn record_statement_movement(
        &mut self,
        movement: &StatementMovement,
    ) -> Result<bool, Error> {
        self.begin_side_write()?;
        let result = (|| {
            let statement_id: Option<String> = self
                .conn
                .query_row(
                    "SELECT id FROM statements
                     WHERE financial_account_id = ?1 AND period_start = ?2 AND period_end = ?3
                     LIMIT 1",
                    params![
                        movement.financial_account_id,
                        movement.period_start,
                        movement.period_end
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(read_err)?;
            let Some(statement_id) = statement_id else {
                return Ok(false);
            };
            let now = self.clock.now_utc();
            let source = if movement.opening_computed {
                "computed"
            } else {
                "printed"
            };
            self.conn
                .execute(
                    "INSERT INTO statement_movements(statement_id, movement_minor, opening_source, recorded_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(statement_id) DO UPDATE SET
                        movement_minor = excluded.movement_minor,
                        opening_source = excluded.opening_source,
                        recorded_at = excluded.recorded_at
                     WHERE movement_minor IS NOT excluded.movement_minor
                        OR opening_source IS NOT excluded.opening_source",
                    params![statement_id, movement.movement_minor, source, now],
                )
                .map_err(write_err)?;
            Ok(true)
        })();
        self.end_side_write(result)
    }

    /// Net movement of the stored statement transactions dated inside each
    /// statement's period (posted date, else occurred date; statement feeds
    /// only, current amounts, voided rows excluded), in the account's stored
    /// sign. For statements with no cached movement.
    fn recorded_movements(&self, account_id: &str) -> Result<HashMap<String, i64>, Error> {
        let kind: Option<String> = self
            .conn
            .query_row(
                "SELECT kind FROM financial_accounts WHERE id = ?1",
                [account_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(read_err)?;
        let owed = kind.as_deref().is_some_and(owed_kind);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT s.id,
                        coalesce(sum(CASE c.direction WHEN 'inflow' THEN c.amount_minor
                                                      ELSE -c.amount_minor END), 0)
                 FROM statements s
                 JOIN observation_current c
                   ON c.financial_account_id = s.financial_account_id
                  AND coalesce(c.posted_date, c.occurred_date) BETWEEN s.period_start AND s.period_end
                 JOIN feeds f ON f.id = c.feed_id AND f.kind = 'bankstmt_json'
                 WHERE s.financial_account_id = ?1
                   AND NOT EXISTS (SELECT 1 FROM statement_movements m WHERE m.statement_id = s.id)
                   AND NOT EXISTS (SELECT 1 FROM observation_voids v WHERE v.observation_id = c.id)
                 GROUP BY s.id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([account_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(read_err)?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, inflow_net) = row.map_err(read_err)?;
            out.insert(id, if owed { -inflow_net } else { inflow_net });
        }
        Ok(out)
    }

    /// The account's stored statements (ordered by period end) with derived
    /// openings, its derived opening balance and its coverage gaps.
    pub fn account_chain(&self, account_id: &str) -> Result<AccountChain, Error> {
        let recorded = self.recorded_movements(account_id)?;
        let mut stmt = self
            .conn
            .prepare(
                "SELECT s.id, s.period_start, s.period_end, b.balance_minor, b.currency,
                        m.movement_minor, m.opening_source
                 FROM statements s
                 JOIN balance_assertions b ON b.statement_id = s.id AND b.cutoff = s.period_end
                 LEFT JOIN statement_movements m ON m.statement_id = s.id
                 WHERE s.financial_account_id = ?1
                   AND NOT EXISTS (SELECT 1 FROM balance_assertions n WHERE n.supersedes_id = b.id)
                 ORDER BY s.period_end, s.period_start, s.id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([account_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            })
            .map_err(read_err)?;
        let mut statements = Vec::new();
        for row in rows {
            let (id, period_start, period_end, closing, currency, movement, source) =
                row.map_err(read_err)?;
            let (movement, source) = match (movement, source) {
                (Some(movement), Some(source)) => (movement, source),
                _ => (
                    recorded.get(&id).copied().unwrap_or(0),
                    "derived".to_string(),
                ),
            };
            statements.push(ChainStatement {
                id,
                period_start,
                period_end,
                closing_minor: closing,
                opening_minor: closing - movement,
                opening_source: source,
                currency,
            });
        }
        let opening = statements
            .iter()
            .min_by(|a, b| {
                (a.period_start.as_str(), a.period_end.as_str())
                    .cmp(&(b.period_start.as_str(), b.period_end.as_str()))
            })
            .map(|first| DerivedOpening {
                statement_id: first.id.clone(),
                period_start: first.period_start.clone(),
                opening_minor: first.opening_minor,
                opening_source: first.opening_source.clone(),
                currency: first.currency.clone(),
            });
        // Coverage gaps come from the union of the statement periods, not
        // from the predecessor pairs used for balance checks: an overlapping
        // statement can cover days that the pair before the next one leaves
        // out.
        let gaps = coverage_gaps_of(account_id, &statements);
        Ok(AccountChain {
            statements,
            opening,
            gaps,
        })
    }
}

/// Coverage gaps of one account from its statements, oldest first: the
/// uncovered runs between the covered stretches (union of the periods).
fn coverage_gaps_of(account_id: &str, statements: &[ChainStatement]) -> Vec<CoverageGap> {
    let mut gaps = Vec::new();
    let stretches = covered_stretches(statements);
    for stretch in stretches.windows(2) {
        let (earlier, later) = (&statements[stretch[0].1], &statements[stretch[1].0]);
        let Some((gap_start, gap_end)) = date_gap(&earlier.period_end, &later.period_start) else {
            continue;
        };
        gaps.push(CoverageGap {
            financial_account_id: account_id.to_string(),
            prior_statement_id: earlier.id.clone(),
            statement_id: later.id.clone(),
            prior_period_end: earlier.period_end.clone(),
            prior_closing_minor: earlier.closing_minor,
            period_start: later.period_start.clone(),
            opening_minor: later.opening_minor,
            opening_source: later.opening_source.clone(),
            gap_start,
            gap_end,
            days_apart: days_apart(&earlier.period_end, &later.period_start).unwrap_or(0),
            movement_minor: later.opening_minor - earlier.closing_minor,
            currency: later.currency.clone(),
        });
    }
    gaps.sort_by(|a, b| a.gap_start.cmp(&b.gap_start));
    gaps
}

impl Kernel {
    /// Coverage gaps of one account, oldest first (computed on the fly).
    pub fn coverage_gaps(&self, account_id: &str) -> Result<Vec<CoverageGap>, Error> {
        Ok(self.account_chain(account_id)?.gaps)
    }

    /// Account issues, newest first: one account or all, open only or all.
    pub fn account_issues(
        &self,
        account_id: Option<&str>,
        open_only: bool,
    ) -> Result<Vec<AccountIssue>, Error> {
        let sql = format!(
            "SELECT {ISSUE_COLUMNS} FROM account_issues
             WHERE (?1 IS NULL OR financial_account_id = ?1) AND (?2 = 0 OR status = 'open')
             ORDER BY period_start DESC, detected_at DESC, id"
        );
        let mut stmt = self.conn.prepare(&sql).map_err(read_err)?;
        let rows = stmt
            .query_map(params![account_id, i64::from(open_only)], issue_row)
            .map_err(read_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(read_err)
    }

    /// One issue by id.
    pub fn account_issue(&self, issue_id: &str) -> Result<Option<AccountIssue>, Error> {
        self.conn
            .query_row(
                &format!("SELECT {ISSUE_COLUMNS} FROM account_issues WHERE id = ?1"),
                [issue_id],
                issue_row,
            )
            .optional()
            .map_err(read_err)
    }

    /// The earliest stored statement of the account that starts after
    /// `after_end`, with its derived opening.
    pub fn next_statement(
        &self,
        account_id: &str,
        after_end: &str,
    ) -> Result<Option<NextStatement>, Error> {
        let chain = self.account_chain(account_id)?;
        Ok(chain
            .statements
            .into_iter()
            .filter(|row| row.period_start.as_str() > after_end)
            .min_by(|a, b| {
                (
                    a.period_start.as_str(),
                    a.period_end.as_str(),
                    a.id.as_str(),
                )
                    .cmp(&(
                        b.period_start.as_str(),
                        b.period_end.as_str(),
                        b.id.as_str(),
                    ))
            })
            .map(|row| NextStatement {
                period_start: row.period_start,
                period_end: row.period_end,
                opening_minor: row.opening_minor,
                opening_source: row.opening_source,
            }))
    }

    /// Recompute every pair of the account's statements: open new balance
    /// mismatches between adjacent statements, update open ones whose
    /// balances changed, clear the ones that tie again or are no longer an
    /// adjacent pair. Also returns the coverage gaps and derived opening now.
    pub fn sync_account_issues(&mut self, account_id: &str) -> Result<IssueSync, Error> {
        self.begin_side_write()?;
        let result = self.sync_inner(account_id);
        self.end_side_write(result)
    }

    fn sync_inner(&mut self, account_id: &str) -> Result<IssueSync, Error> {
        let chain = self.account_chain(account_id)?;
        let rows = &chain.statements;
        let candidates: Vec<(usize, usize)> = pairs(rows)
            .into_iter()
            .filter(|(prior, index)| {
                let (earlier, later) = (&rows[*prior], &rows[*index]);
                is_adjacent(&earlier.period_end, &later.period_start)
                    && earlier.closing_minor != later.opening_minor
            })
            .collect();
        let existing = self.account_issues(Some(account_id), false)?;
        let mut open: HashMap<(String, String), AccountIssue> = HashMap::new();
        let mut resolved: Vec<AccountIssue> = Vec::new();
        for issue in existing {
            match issue.status.as_str() {
                "open" => {
                    open.insert(
                        (issue.prior_statement_id.clone(), issue.statement_id.clone()),
                        issue,
                    );
                }
                "resolved" => resolved.push(issue),
                _ => {}
            }
        }
        let now = self.clock.now_utc();
        let mut sync = IssueSync::default();
        for (prior_index, index) in &candidates {
            let prior = &rows[*prior_index];
            let row = &rows[*index];
            let key = (prior.id.clone(), row.id.clone());
            if let Some(current) = open.remove(&key) {
                let same = current.prior_closing_minor == prior.closing_minor
                    && current.opening_minor == row.opening_minor
                    && current.opening_source == row.opening_source;
                if !same {
                    self.conn
                        .execute(
                            "UPDATE account_issues SET prior_period_end = ?2, period_start = ?3,
                                prior_closing_minor = ?4, opening_minor = ?5, opening_source = ?6
                             WHERE id = ?1",
                            params![
                                current.id,
                                prior.period_end,
                                row.period_start,
                                prior.closing_minor,
                                row.opening_minor,
                                row.opening_source
                            ],
                        )
                        .map_err(write_err)?;
                }
                continue;
            }
            let accepted = resolved.iter().any(|issue| {
                issue.prior_statement_id == prior.id
                    && issue.statement_id == row.id
                    && issue.prior_closing_minor == prior.closing_minor
                    && issue.opening_minor == row.opening_minor
            });
            if accepted {
                continue;
            }
            let id = self.ids.next_id();
            self.conn
                .execute(
                    "INSERT INTO account_issues(
                        id, financial_account_id, kind, prior_statement_id, statement_id,
                        prior_period_end, period_start, prior_closing_minor, opening_minor,
                        opening_source, currency, status, detected_at
                     ) VALUES (?1, ?2, 'balance_mismatch', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'open', ?11)",
                    params![
                        id,
                        account_id,
                        prior.id,
                        row.id,
                        prior.period_end,
                        row.period_start,
                        prior.closing_minor,
                        row.opening_minor,
                        row.opening_source,
                        row.currency,
                        now
                    ],
                )
                .map_err(write_err)?;
            if let Some(issue) = self.account_issue(&id)? {
                sync.opened.push(issue);
            }
        }
        for (_, issue) in open {
            self.conn
                .execute(
                    "UPDATE account_issues SET status = 'cleared', closed_at = ?2 WHERE id = ?1",
                    params![issue.id, now],
                )
                .map_err(write_err)?;
            if let Some(issue) = self.account_issue(&issue.id)? {
                sync.cleared.push(issue);
            }
        }
        sync.cleared
            .sort_by(|a, b| a.period_start.cmp(&b.period_start));
        sync.open = self.account_issues(Some(account_id), true)?;
        sync.gaps = chain.gaps;
        sync.opening = chain.opening;
        Ok(sync)
    }

    /// The owner accepts an open issue (for example the bank issued no
    /// statement that month, or the difference is understood). `note` is
    /// required (1 to 500 characters). A resolved pair with the same balances
    /// is not reopened by later syncs.
    pub fn resolve_account_issue(
        &mut self,
        issue_id: &str,
        note: &str,
    ) -> Result<AccountIssue, Error> {
        let note = note.trim();
        if note.is_empty() || note.chars().count() > 500 {
            return Err(Error::new(Code::InvalidShape, &["ADR 0014"], vec![]).with_token("note"));
        }
        self.begin_side_write()?;
        let result = (|| {
            let Some(issue) = self.account_issue(issue_id)? else {
                return Err(Error::new(Code::UnknownTarget, &["ADR 0014"], vec![]));
            };
            if issue.status != "open" {
                return Err(
                    Error::new(Code::InvalidShape, &["ADR 0014"], vec![]).with_token("not_open")
                );
            }
            let now = self.clock.now_utc();
            self.conn
                .execute(
                    "UPDATE account_issues SET status = 'resolved', closed_at = ?2,
                        resolution_note = ?3
                     WHERE id = ?1",
                    params![issue_id, now, note],
                )
                .map_err(write_err)?;
            self.account_issue(issue_id)?
                .ok_or_else(|| Error::new(Code::UnknownTarget, &["ADR 0014"], vec![]))
        })();
        self.end_side_write(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps() {
        assert_eq!(date_gap("2026-09-30", "2026-10-01"), None);
        assert_eq!(
            date_gap("2026-08-31", "2026-10-01"),
            Some(("2026-09-01".to_string(), "2026-09-30".to_string()))
        );
        assert_eq!(
            date_gap("2024-02-27", "2024-03-02"),
            Some(("2024-02-28".to_string(), "2024-03-01".to_string()))
        );
        assert_eq!(date_gap("x", "2026-01-01"), None);
        for date in ["1970-01-01", "2000-03-01", "2026-12-31"] {
            assert_eq!(from_day_number(day_number(date).unwrap()), date);
        }
    }

    #[test]
    fn adjacency_boundary_is_seven_days() {
        assert_eq!(days_apart("2026-09-30", "2026-10-01"), Some(1));
        assert!(is_adjacent("2026-09-30", "2026-10-01"));
        // Exactly 7 days: adjacent, checked for a mismatch.
        assert_eq!(days_apart("2026-09-30", "2026-10-07"), Some(7));
        assert!(is_adjacent("2026-09-30", "2026-10-07"));
        // 8 days: a coverage gap.
        assert_eq!(days_apart("2026-09-30", "2026-10-08"), Some(8));
        assert!(!is_adjacent("2026-09-30", "2026-10-08"));
        assert!(!is_adjacent("2026-12-28", "2027-01-05"));
        assert!(is_adjacent("bad", "2026-10-08"));
    }
    fn statement(id: &str, start: &str, end: &str) -> ChainStatement {
        ChainStatement {
            id: id.to_string(),
            period_start: start.to_string(),
            period_end: end.to_string(),
            closing_minor: 0,
            opening_minor: 0,
            opening_source: "printed".to_string(),
            currency: "USD".to_string(),
        }
    }

    /// Gap bounds (`gap_start`, `gap_end`) and the bounding statement ids.
    fn union_gaps(rows: &[ChainStatement]) -> Vec<(String, String, String, String)> {
        coverage_gaps_of("acct", rows)
            .into_iter()
            .map(|gap| {
                (
                    gap.gap_start,
                    gap.gap_end,
                    gap.prior_statement_id,
                    gap.statement_id,
                )
            })
            .collect()
    }

    fn gap(start: &str, end: &str, prior: &str, next: &str) -> (String, String, String, String) {
        (
            start.to_string(),
            end.to_string(),
            prior.to_string(),
            next.to_string(),
        )
    }

    #[test]
    fn overlapping_statements_leave_no_coverage_gap() {
        // Jan 1-31, Jan 20-Feb 20, Feb 15-Mar 15: continuous coverage, even
        // though Jan 1-31 ends more than 7 days before Feb 15.
        let rows = [
            statement("jan", "2026-01-01", "2026-01-31"),
            statement("mid", "2026-01-20", "2026-02-20"),
            statement("feb", "2026-02-15", "2026-03-15"),
        ];
        assert!(union_gaps(&rows).is_empty());
        // Import order does not matter.
        let reversed = [rows[2].clone(), rows[0].clone(), rows[1].clone()];
        assert!(union_gaps(&reversed).is_empty());
        // The old predecessor pair (jan, feb) is still what balance checks use.
        assert_eq!(pairs(&rows), vec![(0, 2)]);
    }

    #[test]
    fn overlapping_statements_followed_by_a_real_gap_report_it() {
        let rows = [
            statement("jan", "2026-01-01", "2026-01-31"),
            statement("mid", "2026-01-20", "2026-02-20"),
            statement("apr", "2026-04-01", "2026-04-30"),
        ];
        assert_eq!(
            union_gaps(&rows),
            vec![gap("2026-02-21", "2026-03-31", "mid", "apr")]
        );
    }

    #[test]
    fn real_gaps_are_still_reported_between_covered_stretches() {
        // Two disjoint gaps; the middle stretch is itself two overlapping
        // statements, so the second gap starts after the furthest end.
        let rows = [
            statement("jun", "2026-06-10", "2026-07-10"),
            statement("jan", "2026-01-01", "2026-01-31"),
            statement("may", "2026-05-20", "2026-06-15"),
            statement("sep", "2026-09-01", "2026-09-30"),
        ];
        assert_eq!(
            union_gaps(&rows),
            vec![
                gap("2026-02-01", "2026-05-19", "jan", "may"),
                gap("2026-07-11", "2026-08-31", "jun", "sep"),
            ]
        );
    }

    #[test]
    fn contained_adjacent_and_short_chains_have_no_false_gaps() {
        // A nested period inside a longer one.
        let nested = [
            statement("q1", "2026-01-01", "2026-03-31"),
            statement("feb", "2026-02-01", "2026-02-28"),
            statement("apr", "2026-04-01", "2026-04-30"),
        ];
        assert!(union_gaps(&nested).is_empty());
        // Back to back across a month boundary, and a contained statement.
        let adjacent = [
            statement("jan", "2026-01-01", "2026-01-31"),
            statement("feb", "2026-02-01", "2026-02-28"),
            statement("part", "2026-01-10", "2026-01-20"),
        ];
        assert!(union_gaps(&adjacent).is_empty());
        // Within 7 days is adjacent, not a gap; 8 days is.
        let seven = [
            statement("a", "2026-01-01", "2026-01-31"),
            statement("b", "2026-02-07", "2026-03-06"),
        ];
        assert!(union_gaps(&seven).is_empty());
        let eight = [
            statement("a", "2026-01-01", "2026-01-31"),
            statement("b", "2026-02-08", "2026-03-07"),
        ];
        assert_eq!(
            union_gaps(&eight),
            vec![gap("2026-02-01", "2026-02-07", "a", "b")]
        );
        assert!(union_gaps(&[]).is_empty());
        assert!(union_gaps(&[statement("only", "2026-01-01", "2026-01-31")]).is_empty());
    }
}
