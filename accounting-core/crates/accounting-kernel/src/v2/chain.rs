//! Statement chain review (ADR 0014): each statement's opening balance and
//! the account issues between consecutive statements, in two mutable side
//! tables (`statement_openings`, `account_issues`, migration 3).
//!
//! A statement's previous statement is the latest stored statement of the
//! same account whose period ends before it starts (the import chain rule).
//! When the previous closing is not this opening, the pair has an issue:
//! `missing_statement` when days between the two are uncovered, otherwise
//! `balance_mismatch`. `sync_account_issues` recomputes every pair of one
//! account, so a statement imported out of order rechecks its neighbours on
//! both sides: a pair that ties again is `cleared`, a new break is `open`.
//! The owner `resolve`s a break with a note; a resolved pair with the same
//! balances is not reopened. Issues are never deleted. These writes are not
//! commits: they change no revision and no journal row.

use std::collections::HashMap;

use rusqlite::{params, OptionalExtension};

use crate::v2::error::{Code, Error};
use crate::v2::sqlmap::{map_sql, SqlSite};
use crate::v2::store::Kernel;

/// The opening balance one imported statement printed or implied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementOpening {
    pub financial_account_id: String,
    pub period_start: String,
    pub period_end: String,
    pub opening_minor: i64,
    /// Computed from the closing and the transactions (none printed).
    pub opening_computed: bool,
}

/// One break in an account's statement chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountIssue {
    pub id: String,
    pub financial_account_id: String,
    /// `missing_statement` or `balance_mismatch`.
    pub kind: String,
    pub prior_statement_id: String,
    pub statement_id: String,
    pub prior_period_end: String,
    pub period_start: String,
    /// Uncovered days `(first, last)`, for `missing_statement`.
    pub gap: Option<(String, String)>,
    pub prior_closing_minor: i64,
    pub opening_minor: i64,
    pub opening_computed: bool,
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
}

/// The statement after a period, for a preview's next-side check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStatement {
    pub period_start: String,
    pub period_end: String,
    /// `None` when its opening was never recorded (imported before migration 3).
    pub opening_minor: Option<i64>,
    pub opening_computed: bool,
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

/// A stored statement with its current closing and recorded opening.
struct ChainRow {
    id: String,
    period_start: String,
    period_end: String,
    closing_minor: i64,
    currency: String,
    opening: Option<(i64, bool)>,
}

/// A break the statements show now.
struct Candidate {
    kind: &'static str,
    prior: usize,
    statement: usize,
    gap: Option<(String, String)>,
}

const ISSUE_COLUMNS: &str = "id, financial_account_id, kind, prior_statement_id, statement_id,
    prior_period_end, period_start, gap_start, gap_end, prior_closing_minor, opening_minor,
    opening_source, currency, status, detected_at, closed_at, resolution_note";

fn issue_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountIssue> {
    let gap_start: Option<String> = row.get(7)?;
    let gap_end: Option<String> = row.get(8)?;
    let source: String = row.get(11)?;
    Ok(AccountIssue {
        id: row.get(0)?,
        financial_account_id: row.get(1)?,
        kind: row.get(2)?,
        prior_statement_id: row.get(3)?,
        statement_id: row.get(4)?,
        prior_period_end: row.get(5)?,
        period_start: row.get(6)?,
        gap: gap_start.zip(gap_end),
        prior_closing_minor: row.get(9)?,
        opening_minor: row.get(10)?,
        opening_computed: source == "computed",
        currency: row.get(12)?,
        status: row.get(13)?,
        detected_at: row.get(14)?,
        closed_at: row.get(15)?,
        resolution_note: row.get(16)?,
    })
}

fn read_err(err: rusqlite::Error) -> Error {
    map_sql(err, SqlSite::Read)
}

fn write_err(err: rusqlite::Error) -> Error {
    map_sql(err, SqlSite::Staging)
}

fn source(computed: bool) -> &'static str {
    if computed {
        "computed"
    } else {
        "printed"
    }
}

impl Kernel {
    /// Record (or rewrite) a stored statement's opening. Returns false, and
    /// writes nothing, when no statement for that account and period exists.
    pub fn record_statement_opening(&mut self, opening: &StatementOpening) -> Result<bool, Error> {
        self.begin_side_write()?;
        let result = (|| {
            let statement_id: Option<String> = self
                .conn
                .query_row(
                    "SELECT id FROM statements
                     WHERE financial_account_id = ?1 AND period_start = ?2 AND period_end = ?3
                     LIMIT 1",
                    params![
                        opening.financial_account_id,
                        opening.period_start,
                        opening.period_end
                    ],
                    |row| row.get(0),
                )
                .optional()
                .map_err(read_err)?;
            let Some(statement_id) = statement_id else {
                return Ok(false);
            };
            let now = self.clock.now_utc();
            self.conn
                .execute(
                    "INSERT INTO statement_openings(statement_id, opening_minor, opening_source, recorded_at)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(statement_id) DO UPDATE SET
                        opening_minor = excluded.opening_minor,
                        opening_source = excluded.opening_source,
                        recorded_at = excluded.recorded_at
                     WHERE opening_minor IS NOT excluded.opening_minor
                        OR opening_source IS NOT excluded.opening_source",
                    params![
                        statement_id,
                        opening.opening_minor,
                        source(opening.opening_computed),
                        now
                    ],
                )
                .map_err(write_err)?;
            Ok(true)
        })();
        self.end_side_write(result)
    }

    fn chain_rows(&self, account_id: &str) -> Result<Vec<ChainRow>, Error> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT s.id, s.period_start, s.period_end, b.balance_minor, b.currency,
                        o.opening_minor, o.opening_source
                 FROM statements s
                 JOIN balance_assertions b ON b.statement_id = s.id AND b.cutoff = s.period_end
                 LEFT JOIN statement_openings o ON o.statement_id = s.id
                 WHERE s.financial_account_id = ?1
                   AND NOT EXISTS (SELECT 1 FROM balance_assertions n WHERE n.supersedes_id = b.id)
                 ORDER BY s.period_end, s.period_start, s.id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([account_id], |row| {
                let opening: Option<i64> = row.get(5)?;
                let source: Option<String> = row.get(6)?;
                Ok(ChainRow {
                    id: row.get(0)?,
                    period_start: row.get(1)?,
                    period_end: row.get(2)?,
                    closing_minor: row.get(3)?,
                    currency: row.get(4)?,
                    opening: opening.map(|value| (value, source.as_deref() == Some("computed"))),
                })
            })
            .map_err(read_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(read_err)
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

    /// The earliest stored statement of the account that starts after `after_end`.
    pub fn next_statement(
        &self,
        account_id: &str,
        after_end: &str,
    ) -> Result<Option<NextStatement>, Error> {
        self.conn
            .query_row(
                "SELECT s.period_start, s.period_end, o.opening_minor, o.opening_source
                 FROM statements s
                 LEFT JOIN statement_openings o ON o.statement_id = s.id
                 WHERE s.financial_account_id = ?1 AND s.period_start > ?2
                 ORDER BY s.period_start, s.period_end, s.id
                 LIMIT 1",
                params![account_id, after_end],
                |row| {
                    let source: Option<String> = row.get(3)?;
                    Ok(NextStatement {
                        period_start: row.get(0)?,
                        period_end: row.get(1)?,
                        opening_minor: row.get(2)?,
                        opening_computed: source.as_deref() == Some("computed"),
                    })
                },
            )
            .optional()
            .map_err(read_err)
    }

    /// Recompute every consecutive pair of the account's statements: open new
    /// breaks, update open ones whose balances changed, clear the ones that
    /// tie again (or are no longer consecutive). A statement whose opening
    /// was never recorded is not checked against its previous one.
    pub fn sync_account_issues(&mut self, account_id: &str) -> Result<IssueSync, Error> {
        self.begin_side_write()?;
        let result = self.sync_inner(account_id);
        self.end_side_write(result)
    }

    fn sync_inner(&mut self, account_id: &str) -> Result<IssueSync, Error> {
        let rows = self.chain_rows(account_id)?;
        let mut candidates = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let Some((opening, _)) = row.opening else {
                continue;
            };
            // Rows are ordered by period end: the prior is the last row
            // that ends before this one starts.
            let prior = rows
                .iter()
                .enumerate()
                .filter(|(_, other)| other.period_end < row.period_start)
                .map(|(position, _)| position)
                .next_back();
            let Some(prior) = prior else {
                continue;
            };
            if rows[prior].closing_minor == opening {
                continue;
            }
            let gap = date_gap(&rows[prior].period_end, &row.period_start);
            candidates.push(Candidate {
                kind: if gap.is_some() {
                    "missing_statement"
                } else {
                    "balance_mismatch"
                },
                prior,
                statement: index,
                gap,
            });
        }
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
        for candidate in &candidates {
            let prior = &rows[candidate.prior];
            let row = &rows[candidate.statement];
            let (opening, computed) = row.opening.unwrap_or((0, false));
            let key = (prior.id.clone(), row.id.clone());
            let (gap_start, gap_end) = match &candidate.gap {
                Some((first, last)) => (Some(first.clone()), Some(last.clone())),
                None => (None, None),
            };
            if let Some(current) = open.remove(&key) {
                let same = current.kind == candidate.kind
                    && current.gap == candidate.gap
                    && current.prior_closing_minor == prior.closing_minor
                    && current.opening_minor == opening
                    && current.opening_computed == computed;
                if !same {
                    self.conn
                        .execute(
                            "UPDATE account_issues SET kind = ?2, prior_period_end = ?3,
                                period_start = ?4, gap_start = ?5, gap_end = ?6,
                                prior_closing_minor = ?7, opening_minor = ?8, opening_source = ?9
                             WHERE id = ?1",
                            params![
                                current.id,
                                candidate.kind,
                                prior.period_end,
                                row.period_start,
                                gap_start,
                                gap_end,
                                prior.closing_minor,
                                opening,
                                source(computed)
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
                    && issue.opening_minor == opening
            });
            if accepted {
                continue;
            }
            let id = self.ids.next_id();
            self.conn
                .execute(
                    "INSERT INTO account_issues(
                        id, financial_account_id, kind, prior_statement_id, statement_id,
                        prior_period_end, period_start, gap_start, gap_end,
                        prior_closing_minor, opening_minor, opening_source, currency,
                        status, detected_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'open', ?14)",
                    params![
                        id,
                        account_id,
                        candidate.kind,
                        prior.id,
                        row.id,
                        prior.period_end,
                        row.period_start,
                        gap_start,
                        gap_end,
                        prior.closing_minor,
                        opening,
                        source(computed),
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
}
