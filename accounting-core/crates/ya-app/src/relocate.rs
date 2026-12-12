//! Move one financial account, with everything imported for it, from one
//! entity database to another (the owner created an account under the wrong
//! entity). This is an operator repair, not a kernel write: the kernel's
//! tables are append-only (ADR 0002), so the source side drops and restores
//! the `BEFORE DELETE` guards of the moved tables inside one transaction.
//!
//! What moves is the closure of the account over the schema's foreign keys:
//! its ledger account(s), statements, balance checks, import runs,
//! observations and their revisions or voids, any events and postings, and
//! the display-name history. Rows keep their ids. Shared reference rows
//! (`feeds`, `recipes`) are copied to the target when missing and stay in
//! the source. The commits that sealed the moved rows are re-sealed in the
//! target at its next revisions (same ids, kind, actor and time); the source
//! keeps those commit rows, now empty, so its revision never goes back.
//!
//! The move is refused, with every reason listed, when the closure reaches
//! anything that is not this account's: another financial account, a ledger
//! account of another account or a category (journal entries), a party, a
//! tag, evidence, a cross-entity recipe half, or a commit that also sealed
//! other rows. It is also refused when the target already has an account
//! with the same identity or a mapping row would collide there.
//!
//! Order: plan and check everything (nothing written); write the target in
//! one transaction and verify counts and foreign keys; delete from the
//! source in one transaction and verify; if the source step fails, the
//! target rows are removed again. `accounts.toml` is rewritten last (its new
//! text is built and checked before any database write). Messages carry
//! counts, names and last-4 only.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection, OptionalExtension, TransactionBehavior};
use statement_adapter::{load_config, new_id, repoint_config_text, write_config_text};

use crate::error::AppError;
use crate::registry::{valid_slug, Registry};

/// Reference rows other accounts share: copied when missing, never deleted.
const SHARED: &[&str] = &["commits", "feeds", "recipes"];

/// Tables whose rows a move never carries.
const NEVER_MOVED: &[(&str, &str)] = &[
    ("entity", "the entity row"),
    ("parties", "parties"),
    ("party_aliases", "party aliases"),
    ("user_grants", "access grants"),
    ("kernel_state", "write-freeze state"),
    ("cross_check_accounts", "cross-check accounts"),
    ("schema_migrations", "schema history"),
    ("tags", "tags"),
    ("evidence_objects", "stored evidence"),
    ("evidence_documents", "evidence documents"),
    ("evidence_deletions", "evidence deletions"),
];

/// Moved rows per table, user-facing (singular, plural).
const LABELS: &[(&str, &str, &str)] = &[
    ("statements", "statement", "statements"),
    (
        "observations",
        "imported transaction",
        "imported transactions",
    ),
    ("import_runs", "import run", "import runs"),
    ("balance_assertions", "balance check", "balance checks"),
    (
        "observation_revisions",
        "transaction revision",
        "transaction revisions",
    ),
    (
        "observation_voids",
        "voided transaction",
        "voided transactions",
    ),
    ("accounting_events", "journal event", "journal events"),
    ("journal_postings", "posting", "postings"),
];

fn counted(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveOutcome {
    pub account_name: String,
    pub target: String,
    /// Rows moved per table (only tables with rows).
    pub moved: BTreeMap<String, usize>,
    /// Commits re-sealed in the target.
    pub commits: usize,
    /// `accounts.toml` `[[account]]` and `[[hint_account]]` rows repointed to the target.
    pub mappings: usize,
}

impl MoveOutcome {
    /// "2 statements, 14 imported transactions, …" for the notice.
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = LABELS
            .iter()
            .filter_map(|(table, singular, plural)| {
                self.moved
                    .get(*table)
                    .filter(|count| **count > 0)
                    .map(|count| counted(*count, singular, plural))
            })
            .collect();
        parts.push(counted(
            self.mappings,
            "statement mapping",
            "statement mappings",
        ));
        parts.join(", ")
    }
}

fn storage() -> AppError {
    AppError::new(
        "storage",
        "the entity database could not be read or written",
    )
}

fn refused(reasons: &[String]) -> AppError {
    AppError::new(
        "move",
        format!("Move refused, nothing was changed: {}.", reasons.join("; ")),
    )
}

fn ident(name: &str) -> Result<String, AppError> {
    if !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        Ok(format!("\"{name}\""))
    } else {
        Err(storage())
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 26
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b.is_ascii_uppercase() && !b"ILOU".contains(&b)))
}

#[derive(Debug, Clone)]
struct Fk {
    child: String,
    parent: String,
    child_cols: Vec<String>,
    parent_cols: Vec<String>,
}

struct Schema {
    tables: Vec<String>,
    fks: Vec<Fk>,
}

impl Schema {
    fn read(conn: &Connection) -> Result<Self, AppError> {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .map_err(|_| storage())?;
        let tables: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .map_err(|_| storage())?
            .collect::<Result<_, _>>()
            .map_err(|_| storage())?;
        let mut fks = Vec::new();
        for table in &tables {
            ident(table)?;
            let mut stmt = conn
                .prepare(&format!("PRAGMA foreign_key_list({})", ident(table)?))
                .map_err(|_| storage())?;
            let rows: Vec<(i64, String, String, Option<String>)> = stmt
                .query_map([], |row| {
                    Ok((row.get(0)?, row.get(2)?, row.get(3)?, row.get(4)?))
                })
                .map_err(|_| storage())?
                .collect::<Result<_, _>>()
                .map_err(|_| storage())?;
            let mut grouped: BTreeMap<i64, Fk> = BTreeMap::new();
            for (id, parent, from, to) in rows {
                let entry = grouped.entry(id).or_insert_with(|| Fk {
                    child: table.clone(),
                    parent: parent.clone(),
                    child_cols: Vec::new(),
                    parent_cols: Vec::new(),
                });
                entry.child_cols.push(from);
                entry.parent_cols.push(to.unwrap_or_default());
            }
            for mut fk in grouped.into_values() {
                if fk.parent_cols.iter().any(String::is_empty) {
                    fk.parent_cols = primary_key(conn, &fk.parent)?;
                }
                for col in fk.child_cols.iter().chain(&fk.parent_cols) {
                    ident(col)?;
                }
                fks.push(fk);
            }
        }
        Ok(Self { tables, fks })
    }

    fn commit_column(&self, table: &str) -> Option<&str> {
        self.fks
            .iter()
            .find(|fk| fk.child == table && fk.parent == "commits" && fk.child_cols.len() == 1)
            .map(|fk| fk.child_cols[0].as_str())
    }
}

fn primary_key(conn: &Connection, table: &str) -> Result<Vec<String>, AppError> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({})", ident(table)?))
        .map_err(|_| storage())?;
    let mut cols: Vec<(i64, String)> = stmt
        .query_map([], |row| {
            Ok((row.get::<_, i64>(5)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| storage())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| storage())?
        .into_iter()
        .filter(|(pk, _)| *pk > 0)
        .collect();
    cols.sort();
    Ok(cols.into_iter().map(|(_, name)| name).collect())
}

fn columns(conn: &Connection, table: &str) -> Result<Vec<String>, AppError> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({})", ident(table)?))
        .map_err(|_| storage())?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get(1))
        .map_err(|_| storage())?
        .collect::<Result<_, _>>()
        .map_err(|_| storage())?;
    for col in &cols {
        ident(col)?;
    }
    Ok(cols)
}

fn cols_sql(alias: &str, cols: &[String]) -> String {
    cols.iter()
        .map(|col| format!("{alias}.\"{col}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

fn count(conn: &Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<i64, AppError> {
    conn.query_row(sql, params, |row| row.get(0))
        .map_err(|_| storage())
}

fn table_count(conn: &Connection, table: &str) -> Result<i64, AppError> {
    count(
        conn,
        &format!("SELECT count(*) FROM {}", ident(table)?),
        &[],
    )
}

fn open_raw(path: &Path) -> Result<Connection, AppError> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| storage())?;
    conn.busy_timeout(Duration::from_secs(2))
        .map_err(|_| storage())?;
    conn.execute_batch("PRAGMA foreign_keys = ON")
        .map_err(|_| storage())?;
    Ok(conn)
}

fn fk_violations(conn: &Connection) -> Result<usize, AppError> {
    let mut stmt = conn
        .prepare("PRAGMA foreign_key_check")
        .map_err(|_| storage())?;
    let rows = stmt
        .query_map([], |_| Ok(()))
        .map_err(|_| storage())?
        .count();
    Ok(rows)
}

/// The rows a move would carry: table -> source rowids, ascending.
type RowSet = BTreeMap<String, Vec<i64>>;

/// Follow foreign keys out from the account until nothing new joins.
fn closure(conn: &Connection, schema: &Schema, account_id: &str) -> Result<RowSet, AppError> {
    conn.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS ya_move (tbl TEXT NOT NULL, rid INTEGER NOT NULL, PRIMARY KEY (tbl, rid));
         DELETE FROM temp.ya_move;",
    )
    .map_err(|_| storage())?;
    conn.execute(
        "INSERT INTO temp.ya_move SELECT 'financial_accounts', rowid FROM financial_accounts WHERE id = ?1",
        [account_id],
    )
    .map_err(|_| storage())?;
    let total = |conn: &Connection| count(conn, "SELECT count(*) FROM temp.ya_move", &[]);
    let mut before = -1;
    let mut now = total(conn)?;
    while now != before {
        before = now;
        for fk in &schema.fks {
            if SHARED.contains(&fk.parent.as_str()) || SHARED.contains(&fk.child.as_str()) {
                continue;
            }
            let (child, parent) = (ident(&fk.child)?, ident(&fk.parent)?);
            let (c, p) = (
                cols_sql("c", &fk.child_cols),
                cols_sql("p", &fk.parent_cols),
            );
            // Rows that point at moved rows move too.
            conn.execute(
                &format!(
                    "INSERT OR IGNORE INTO temp.ya_move SELECT ?1, c.rowid FROM {child} c
                     WHERE ({c}) IN (SELECT {p} FROM {parent} p
                                     WHERE p.rowid IN (SELECT rid FROM temp.ya_move WHERE tbl = ?2))"
                ),
                [&fk.child, &fk.parent],
            )
            .map_err(|_| storage())?;
            // Rows that moved rows point at move too (or block the move).
            conn.execute(
                &format!(
                    "INSERT OR IGNORE INTO temp.ya_move SELECT ?1, p.rowid FROM {parent} p
                     WHERE ({p}) IN (SELECT {c} FROM {child} c
                                     WHERE c.rowid IN (SELECT rid FROM temp.ya_move WHERE tbl = ?2))"
                ),
                [&fk.parent, &fk.child],
            )
            .map_err(|_| storage())?;
        }
        now = total(conn)?;
    }
    // Display-name history has no foreign key (target_kind, target_id).
    conn.execute(
        "INSERT OR IGNORE INTO temp.ya_move SELECT 'reference_renames', r.rowid FROM reference_renames r
         WHERE (r.target_kind = 'financial_account' AND r.target_id IN
                 (SELECT id FROM financial_accounts WHERE rowid IN (SELECT rid FROM temp.ya_move WHERE tbl = 'financial_accounts')))
            OR (r.target_kind = 'ledger_account' AND r.target_id IN
                 (SELECT id FROM ledger_accounts WHERE rowid IN (SELECT rid FROM temp.ya_move WHERE tbl = 'ledger_accounts')))",
        [],
    )
    .map_err(|_| storage())?;
    let mut stmt = conn
        .prepare("SELECT tbl, rid FROM temp.ya_move ORDER BY tbl, rid")
        .map_err(|_| storage())?;
    let mut set = RowSet::new();
    for row in stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|_| storage())?
    {
        let (table, rid) = row.map_err(|_| storage())?;
        set.entry(table).or_default().push(rid);
    }
    Ok(set)
}

fn in_set(set: &RowSet, table: &str) -> String {
    let ids = set
        .get(table)
        .map(|ids| ids.iter().map(i64::to_string).collect::<Vec<_>>().join(","))
        .unwrap_or_default();
    format!("rowid IN ({ids})")
}

fn last4_suffix(last4: Option<String>) -> String {
    last4
        .map(|last4| format!(" (…{last4})"))
        .unwrap_or_default()
}

/// Every reason the closure is not this account's alone.
fn blockers(
    conn: &Connection,
    schema: &Schema,
    set: &RowSet,
    account_id: &str,
) -> Result<(Vec<String>, BTreeSet<String>), AppError> {
    let mut reasons = Vec::new();
    let mut stmt = conn
        .prepare(&format!(
            "SELECT name, last4 FROM financial_accounts WHERE {} AND id <> ?1 ORDER BY name",
            in_set(set, "financial_accounts")
        ))
        .map_err(|_| storage())?;
    for row in stmt
        .query_map([account_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(|_| storage())?
    {
        let (name, last4) = row.map_err(|_| storage())?;
        reasons.push(format!(
            "its imported data is linked to another account, “{name}”{}",
            last4_suffix(last4)
        ));
    }
    let mut stmt = conn
        .prepare(&format!(
            "SELECT name, account_type, kind FROM ledger_accounts WHERE {} AND financial_account_id IS NOT ?1 ORDER BY name",
            in_set(set, "ledger_accounts")
        ))
        .map_err(|_| storage())?;
    for row in stmt
        .query_map([account_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|_| storage())?
    {
        let (name, account_type, kind) = row.map_err(|_| storage())?;
        reasons.push(format!(
            "journal entries reach ledger account “{name}” ({account_type}/{kind})"
        ));
    }
    for (table, label) in NEVER_MOVED {
        if let Some(rows) = set.get(*table) {
            reasons.push(format!(
                "it is linked to {} of the entity's {label}",
                rows.len()
            ));
        }
    }
    if set.contains_key("accounting_events") {
        let halves = count(
            conn,
            &format!(
                "SELECT count(*) FROM accounting_events WHERE {} AND recipe_instance_id IS NOT NULL",
                in_set(set, "accounting_events")
            ),
            &[],
        )?;
        if halves > 0 {
            reasons.push(format!(
                "{halves} journal event(s) are halves of a cross-entity recipe"
            ));
        }
    }
    // The commits that sealed moved rows must hold nothing else.
    let mut commits = BTreeSet::new();
    for table in set.keys() {
        if let Some(col) = schema.commit_column(table) {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT DISTINCT \"{col}\" FROM {} WHERE {}",
                    ident(table)?,
                    in_set(set, table)
                ))
                .map_err(|_| storage())?;
            for id in stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|_| storage())?
            {
                commits.insert(id.map_err(|_| storage())?);
            }
        }
    }
    if !commits.is_empty() {
        let list = commits
            .iter()
            .map(|id| format!("'{}'", id.replace('\'', "")))
            .collect::<Vec<_>>()
            .join(",");
        let mut shared: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
        for table in &schema.tables {
            let Some(col) = schema.commit_column(table) else {
                continue;
            };
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT DISTINCT c.seq FROM {} t JOIN commits c ON c.id = t.\"{col}\"
                     WHERE t.\"{col}\" IN ({list}) AND NOT t.{}",
                    ident(table)?,
                    in_set(set, table)
                ))
                .map_err(|_| storage())?;
            for seq in stmt
                .query_map([], |row| row.get::<_, i64>(0))
                .map_err(|_| storage())?
            {
                shared
                    .entry(seq.map_err(|_| storage())?)
                    .or_default()
                    .insert(table.clone());
            }
        }
        for (seq, tables) in shared {
            reasons.push(format!(
                "commit #{seq} also recorded other data ({})",
                tables.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    Ok((reasons, commits))
}

/// Tables of the set, parents before children (self references ignored).
fn insert_order(schema: &Schema, set: &RowSet) -> Vec<String> {
    let mut left: BTreeSet<String> = set.keys().cloned().collect();
    let mut order = Vec::new();
    while !left.is_empty() {
        let ready: Vec<String> = left
            .iter()
            .filter(|table| {
                !schema.fks.iter().any(|fk| {
                    &fk.child == *table && fk.parent != fk.child && left.contains(&fk.parent)
                })
            })
            .cloned()
            .collect();
        // A cycle (not in this schema) falls back to name order; deferred
        // foreign keys still check it at commit.
        let ready = if ready.is_empty() {
            vec![left.iter().next().cloned().unwrap_or_default()]
        } else {
            ready
        };
        for table in ready {
            left.remove(&table);
            order.push(table);
        }
    }
    order
}

struct Row {
    commit: Option<String>,
    values: Vec<Value>,
}

struct TableRows {
    columns: Vec<String>,
    commit_index: Option<usize>,
    rows: Vec<Row>,
}

fn read_rows(
    conn: &Connection,
    schema: &Schema,
    set: &RowSet,
) -> Result<BTreeMap<String, TableRows>, AppError> {
    let mut out = BTreeMap::new();
    for table in set.keys() {
        let cols = columns(conn, table)?;
        let commit_index = schema
            .commit_column(table)
            .and_then(|col| cols.iter().position(|name| name == col));
        let mut stmt = conn
            .prepare(&format!(
                "SELECT rowid, {} FROM {} t WHERE {} ORDER BY rowid",
                cols_sql("t", &cols),
                ident(table)?,
                in_set(set, table)
            ))
            .map_err(|_| storage())?;
        let width = cols.len();
        let rows = stmt
            .query_map([], |row| {
                let mut values = Vec::with_capacity(width);
                for index in 0..width {
                    values.push(row.get::<_, Value>(index + 1)?);
                }
                Ok(Row {
                    commit: commit_index.and_then(|index| match &values[index] {
                        Value::Text(id) => Some(id.clone()),
                        _ => None,
                    }),
                    values,
                })
            })
            .map_err(|_| storage())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| storage())?;
        out.insert(
            table.clone(),
            TableRows {
                columns: cols,
                commit_index,
                rows,
            },
        );
    }
    Ok(out)
}

/// One shared row: table, column names, values.
type SharedRow = (String, Vec<String>, Vec<Value>);

/// Shared rows (feeds, recipes) the moved rows point at.
fn shared_rows(
    conn: &Connection,
    schema: &Schema,
    set: &RowSet,
) -> Result<Vec<SharedRow>, AppError> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for fk in &schema.fks {
        if !set.contains_key(&fk.child)
            || fk.parent == "commits"
            || !SHARED.contains(&fk.parent.as_str())
        {
            continue;
        }
        let cols = columns(conn, &fk.parent)?;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {} FROM {} p WHERE ({}) IN (SELECT {} FROM {} c WHERE c.{})",
                cols_sql("p", &cols),
                ident(&fk.parent)?,
                cols_sql("p", &fk.parent_cols),
                cols_sql("c", &fk.child_cols),
                ident(&fk.child)?,
                in_set(set, &fk.child)
            ))
            .map_err(|_| storage())?;
        let width = cols.len();
        let rows = stmt
            .query_map([], |row| {
                (0..width)
                    .map(|index| row.get::<_, Value>(index))
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|_| storage())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| storage())?;
        for values in rows {
            let key = format!("{}:{:?}", fk.parent, values);
            if seen.insert(key) {
                out.push((fk.parent.clone(), cols.clone(), values));
            }
        }
    }
    Ok(out)
}

fn insert(
    conn: &Connection,
    table: &str,
    cols: &[String],
    values: &[Value],
) -> Result<i64, AppError> {
    let names = cols
        .iter()
        .map(|col| format!("\"{col}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let marks = vec!["?"; cols.len()].join(", ");
    conn.execute(
        &format!("INSERT INTO {} ({names}) VALUES ({marks})", ident(table)?),
        params_from_iter(values.iter()),
    )
    .map_err(|_| {
        AppError::new(
            "move",
            format!("the target entity refused a {table} row; nothing was moved"),
        )
    })?;
    Ok(conn.last_insert_rowid())
}

/// Delete rows by rowid with the append-only delete guards of those tables
/// lifted for this transaction only, then restored byte for byte.
fn delete_rows(conn: &mut Connection, rows: &RowSet) -> Result<(), AppError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| storage())?;
    tx.execute_batch("PRAGMA defer_foreign_keys = ON")
        .map_err(|_| storage())?;
    let before: BTreeMap<String, i64> = rows
        .keys()
        .map(|table| Ok((table.clone(), table_count(&tx, table)?)))
        .collect::<Result<_, AppError>>()?;
    let mut guards: Vec<(String, String)> = Vec::new();
    for table in rows.keys() {
        let mut stmt = tx
            .prepare(
                "SELECT name, sql FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?1
                 AND upper(sql) LIKE '%BEFORE DELETE ON%' ORDER BY name",
            )
            .map_err(|_| storage())?;
        for row in stmt
            .query_map([table], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| storage())?
        {
            guards.push(row.map_err(|_| storage())?);
        }
    }
    for (name, _) in &guards {
        ident(name)?;
        tx.execute_batch(&format!("DROP TRIGGER {}", ident(name)?))
            .map_err(|_| storage())?;
    }
    for table in rows.keys() {
        tx.execute(
            &format!(
                "DELETE FROM {} WHERE {}",
                ident(table)?,
                in_set(rows, table)
            ),
            [],
        )
        .map_err(|_| storage())?;
    }
    for (_, sql) in &guards {
        tx.execute_batch(sql).map_err(|_| storage())?;
    }
    for (table, count) in &before {
        let expected = count - rows.get(table).map_or(0, |ids| ids.len() as i64);
        if table_count(&tx, table)? != expected {
            return Err(AppError::new(
                "move",
                "a row count did not match after the delete",
            ));
        }
    }
    if fk_violations(&tx)? > 0 {
        return Err(AppError::new(
            "move",
            "other rows still point at the moved rows",
        ));
    }
    tx.commit().map_err(|_| storage())
}

/// Move `account_id` from entity `source` to entity `target`.
pub fn move_account(
    data_dir: &Path,
    source: &str,
    target: &str,
    account_id: &str,
) -> Result<MoveOutcome, AppError> {
    if !valid_slug(source) || !valid_slug(target) || !valid_id(account_id) {
        return Err(AppError::new("move", "pick an account and a target entity"));
    }
    if source == target {
        return Err(AppError::new(
            "move",
            "the account is already in that entity",
        ));
    }
    let registry = Registry::open(data_dir)?;
    let (source_entity, source_kernel) = registry.open_checked(source)?;
    let (target_entity, target_kernel) = registry.open_checked(target)?;
    let account = source_kernel
        .financial_account(account_id)?
        .ok_or_else(|| AppError::new("move", "that account is not in this entity"))?;
    let name = source_kernel
        .list_financial_accounts()?
        .into_iter()
        .find(|row| row.id == account_id)
        .map(|row| row.name)
        .unwrap_or_else(|| account.name.clone());
    let mut reasons = Vec::new();
    for other in target_kernel.list_financial_accounts()? {
        let same_last4 =
            account.last4.is_some() && other.last4 == account.last4 && other.kind == account.kind;
        let same_name =
            other.kind == account.kind && other.name.trim().eq_ignore_ascii_case(name.trim());
        if other.id == account.id || same_last4 || same_name {
            reasons.push(format!(
                "{} already has a {} account “{}”{}",
                target_entity.name,
                other.kind,
                other.name,
                last4_suffix(other.last4.clone())
            ));
        }
    }
    let ledger = source_kernel.ledger_accounts_for_financial_account(account_id)?;
    if let Some(note) = crate::accounts::legacy_note(&account, &ledger) {
        reasons.push(format!(
            "it was created under an earlier rule ({note}), and a new copy in another entity must follow the current one"
        ));
    }
    drop(source_kernel);
    drop(target_kernel);

    // accounts.toml: build and check the new text before any write.
    let config_path = data_dir.join("accounts.toml");
    let new_config = if config_path.is_file() {
        let config = load_config(&config_path)?;
        let mine: Vec<_> = config
            .account
            .iter()
            .filter(|row| row.financial_account_id == account_id)
            .collect();
        for row in &mine {
            let clash = config.account.iter().any(|other| {
                other.financial_account_id != account_id
                    && other.bank == row.bank
                    && other.kind == row.kind
                    && other.key == row.key
                    && other
                        .entity
                        .as_deref()
                        .is_none_or(|entity| entity == target)
            });
            if clash {
                reasons.push(format!(
                    "{} already maps statement account {} · {} · {}",
                    target_entity.name,
                    row.bank,
                    row.kind,
                    crate::accounts::display_key(&row.key)
                ));
            }
        }
        let text = fs::read_to_string(&config_path)
            .map_err(|_| AppError::new("config", "local-data/accounts.toml could not be read"))?;
        Some(repoint_config_text(&text, account_id, target)?)
    } else {
        None
    };

    let source_path = data_dir.join("db").join(&source_entity.db_file);
    let target_path = data_dir.join("db").join(&target_entity.db_file);
    let mut source_db = open_raw(&source_path)?;
    let mut target_db = open_raw(&target_path)?;
    let schema = Schema::read(&source_db)?;
    let set = closure(&source_db, &schema, account_id)?;
    let (mut more, commits) = blockers(&source_db, &schema, &set, account_id)?;
    reasons.append(&mut more);
    if !reasons.is_empty() {
        return Err(refused(&reasons));
    }
    let rows = read_rows(&source_db, &schema, &set)?;
    let shared = shared_rows(&source_db, &schema, &set)?;
    let order = insert_order(&schema, &set);
    let mut commit_rows: Vec<(i64, Vec<Value>)> = Vec::new();
    {
        let mut stmt = source_db
            .prepare("SELECT seq, id, kind, actor, reason, recorded_at FROM commits WHERE id = ?1")
            .map_err(|_| storage())?;
        for id in &commits {
            let row = stmt
                .query_row([id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        vec![
                            row.get::<_, Value>(1)?,
                            row.get::<_, Value>(2)?,
                            row.get::<_, Value>(3)?,
                            row.get::<_, Value>(4)?,
                            row.get::<_, Value>(5)?,
                        ],
                    ))
                })
                .optional()
                .map_err(|_| storage())?
                .ok_or_else(storage)?;
            commit_rows.push(row);
        }
    }
    commit_rows.sort_by_key(|(seq, _)| *seq);

    // 1. Target: one transaction, verified before it commits.
    let mut inserted = RowSet::new();
    {
        let tx = target_db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| storage())?;
        tx.execute_batch("PRAGMA defer_foreign_keys = ON")
            .map_err(|_| storage())?;
        let watched: BTreeSet<String> =
            set.keys().cloned().chain(["commits".to_string()]).collect();
        let before: BTreeMap<String, i64> = watched
            .iter()
            .map(|table| Ok((table.clone(), table_count(&tx, table)?)))
            .collect::<Result<_, AppError>>()?;
        for (table, cols, values) in &shared {
            let pk = primary_key(&tx, table)?;
            let key_values: Vec<Value> = pk
                .iter()
                .map(|col| {
                    cols.iter()
                        .position(|name| name == col)
                        .map(|index| values[index].clone())
                        .ok_or_else(storage)
                })
                .collect::<Result<_, _>>()?;
            let filter = pk
                .iter()
                .map(|col| format!("\"{col}\" = ?"))
                .collect::<Vec<_>>()
                .join(" AND ");
            let existing: Option<Vec<Value>> = tx
                .query_row(
                    &format!(
                        "SELECT {} FROM {} p WHERE {filter}",
                        cols_sql("p", cols),
                        ident(table)?
                    ),
                    params_from_iter(key_values.iter()),
                    |row| {
                        (0..cols.len())
                            .map(|index| row.get::<_, Value>(index))
                            .collect()
                    },
                )
                .optional()
                .map_err(|_| storage())?;
            match existing {
                Some(found) if &found == values => {}
                Some(_) => {
                    return Err(refused(&[format!(
                        "{} has a different {table} row with the same id",
                        target_entity.name
                    )]))
                }
                None => {
                    insert(&tx, table, cols, values)?;
                }
            }
        }
        let mut record = |table: &str, rowid: i64| {
            inserted.entry(table.to_string()).or_default().push(rowid);
        };
        // Rows outside any commit (accounts, ledger accounts, renames) first.
        for table in &order {
            let data = &rows[table];
            for row in data.rows.iter().filter(|row| row.commit.is_none()) {
                let rowid = insert(&tx, table, &data.columns, &row.values)?;
                record(table, rowid);
            }
        }
        // Then each commit's rows, sealed by its commit row at the next revision.
        for (_, commit) in &commit_rows {
            let Value::Text(commit_id) = &commit[0] else {
                return Err(storage());
            };
            // A fresh commit id: the source keeps its (now empty) commit row.
            let new_commit = new_id();
            for table in &order {
                let data = &rows[table];
                for row in data
                    .rows
                    .iter()
                    .filter(|row| row.commit.as_deref() == Some(commit_id.as_str()))
                {
                    let mut values = row.values.clone();
                    if let Some(index) = data.commit_index {
                        values[index] = Value::Text(new_commit.clone());
                    }
                    let rowid = insert(&tx, table, &data.columns, &values)?;
                    record(table, rowid);
                }
            }
            let revision = count(&tx, "SELECT coalesce(max(seq), 0) FROM commits", &[])?;
            let values = vec![
                Value::Text(new_commit),
                Value::Integer(revision),
                Value::Integer(revision + 1),
                commit[1].clone(),
                commit[2].clone(),
                commit[3].clone(),
                commit[4].clone(),
            ];
            let cols: Vec<String> = [
                "id",
                "expected_revision",
                "seq",
                "kind",
                "actor",
                "reason",
                "recorded_at",
            ]
            .iter()
            .map(|col| col.to_string())
            .collect();
            let rowid = insert(&tx, "commits", &cols, &values)?;
            record("commits", rowid);
        }
        for (table, count) in &before {
            let added = if table == "commits" {
                commit_rows.len()
            } else {
                set.get(table).map_or(0, Vec::len)
            };
            if table_count(&tx, table)? != count + added as i64 {
                return Err(AppError::new(
                    "move",
                    format!("the {table} count in the target did not match; nothing was moved"),
                ));
            }
        }
        if fk_violations(&tx)? > 0 {
            return Err(AppError::new(
                "move",
                "the copied rows are incomplete in the target; nothing was moved",
            ));
        }
        tx.commit().map_err(|_| {
            AppError::new(
                "move",
                "the target entity refused the copy; nothing was moved",
            )
        })?;
    }

    // 2. Source: remove the moved rows (the empty commits stay).
    if let Err(err) = delete_rows(&mut source_db, &set) {
        return match delete_rows(&mut target_db, &inserted) {
            Ok(()) => Err(AppError::new(
                "move",
                format!(
                    "{}; the copy in the target was removed, nothing was moved",
                    err.message
                ),
            )),
            Err(_) => Err(AppError::new(
                "move",
                format!(
                    "{}; the account is now in both entities. Do not import until this is fixed",
                    err.message
                ),
            )),
        };
    }

    // 3. accounts.toml last.
    let mappings = match new_config {
        Some((text, changed)) if changed > 0 => {
            write_config_text(&config_path, &text).map_err(|_| {
                AppError::new(
                    "config",
                    format!(
                        "the account moved, but local-data/accounts.toml could not be rewritten; set entity = \"{target}\" on its rows"
                    ),
                )
            })?;
            changed
        }
        _ => 0,
    };
    Ok(MoveOutcome {
        account_name: name,
        target: target_entity.name,
        moved: set
            .iter()
            .map(|(table, ids)| (table.clone(), ids.len()))
            .collect(),
        commits: commit_rows.len(),
        mappings,
    })
}
