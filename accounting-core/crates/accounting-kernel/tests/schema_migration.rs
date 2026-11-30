//! Schema migrations 2 and 3 (docs/schema-v2-migration-2.sql,
//! docs/schema-v2-migration-3.sql) against the migration-1 and migration-2
//! schemas kept as prior-version fixtures. Synthetic values only.

use std::path::{Path, PathBuf};

use accounting_kernel::v2::{
    AccountType, Code, FinancialKind, FixedClock, Kernel, LedgerKind, NewEntity,
    NewFinancialAccount, NewLedgerAccount, SequenceIds, TrackingMode, SCHEMA_VERSION,
};
use rusqlite::Connection;

const MIGRATION_1: &str = include_str!("fixtures/schema-v2-at-migration-1.sql");
const MIGRATION_2: &str = include_str!("fixtures/schema-v2-at-migration-2.sql");
/// The pre-release migration 3 (stored openings, missing_statement issues),
/// which a branch build may have applied before the owner's corrections.
const PRERELEASE_3: &str = include_str!("fixtures/schema-v2-migration-3-prerelease.sql");
const T: &str = "2026-01-02T03:04:05Z";
const P: &str = "01J0000000000000000000";

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "ya-migrate-{name}-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ))
}

fn open(path: &Path) -> Result<Kernel, accounting_kernel::v2::Error> {
    Kernel::open(
        path,
        Box::new(FixedClock {
            timestamp: "2026-11-29T10:00:00Z".to_string(),
        }),
        Box::new(SequenceIds::new()),
        "test",
    )
}

/// A migration-1 database with rows the old rules allowed and the new ones
/// do not: an other_asset account backed by a fixed_asset ledger account, a
/// gift_card account backed by a cash ledger account, and a black-box brokerage
/// account.
fn migration_1_db(name: &str) -> PathBuf {
    let path = temp(name);
    let conn = Connection::open(&path).expect("open");
    conn.execute_batch(MIGRATION_1).expect("schema m1");
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = ON;
         BEGIN;
         INSERT INTO entity(id,party_id,name,created_at) VALUES('{P}ENT1','{P}PTY1','Example Household','{T}');
         INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('{P}FAX1','Example Other','other_asset','USD','transparent','{T}');
         INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('{P}GAX1','{P}FAX1','asset','fixed_asset','Example Other','{T}');
         INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('{P}FGC1','Example Gift Card','gift_card','USD','transparent','{T}');
         INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at) VALUES('{P}GGC1','{P}FGC1','asset','cash','Example Gift Card','{T}');
         INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('{P}FBR1','Example Brokerage','brokerage','USD','black_box','{T}');
         INSERT INTO ledger_accounts(id,account_type,kind,name,created_at) VALUES('{P}GCA1','expense','category','Example Category','{T}');
         INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('{P}C001',0,1,'setup','test','{T}');
         COMMIT;"
    ))
    .expect("rows m1");
    assert_eq!(user_version(&conn), 1);
    path
}

fn user_version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version")
}

/// sqlite_master, with the one textual difference a rebuilt table leaves
/// (SQLite quotes the name it renamed to).
fn schema_text(path: &Path) -> Vec<(String, String, String, Option<String>)> {
    let conn = Connection::open(path).expect("open");
    let mut stmt = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
        .expect("prepare");
    stmt.query_map([], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get::<_, Option<String>>(3)?.map(|sql| {
                sql.replace(
                    "CREATE TABLE \"ledger_accounts\"",
                    "CREATE TABLE ledger_accounts",
                )
            }),
        ))
    })
    .expect("query")
    .collect::<Result<_, _>>()
    .expect("rows")
}

#[test]
fn migration_2_matches_the_fresh_schema() {
    let fresh = temp("fresh");
    drop(open(&fresh).expect("fresh"));
    let upgraded = migration_1_db("upgrade");
    drop(open(&upgraded).expect("migrate"));
    assert_eq!(schema_text(&upgraded), schema_text(&fresh));
    for path in [&fresh, &upgraded] {
        let conn = Connection::open(path).expect("open");
        assert_eq!(user_version(&conn), SCHEMA_VERSION);
        let check: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .expect("integrity");
        assert_eq!(check, "ok");
    }
    let conn = Connection::open(&upgraded).expect("open");
    let applied: Vec<(i64, String)> = conn
        .prepare("SELECT version, applied_at FROM schema_migrations")
        .expect("prepare")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(
        applied,
        vec![
            (2, "2026-11-29T10:00:00Z".to_string()),
            (3, "2026-11-29T10:00:00Z".to_string())
        ]
    );
    // A second open is a no-op.
    drop(open(&upgraded).expect("reopen"));
    let conn = Connection::open(&upgraded).expect("open");
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .expect("count");
    assert_eq!(rows, 2);
    for path in [fresh, upgraded] {
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn migration_2_keeps_existing_rows_and_applies_the_new_rules() {
    let path = migration_1_db("rules");
    let mut kernel = open(&path).expect("migrate");
    // Old rows stay readable, unchanged.
    let accounts = kernel.list_financial_accounts().expect("list");
    let brokerage = accounts
        .iter()
        .find(|row| row.kind == "brokerage")
        .expect("brokerage");
    assert_eq!(brokerage.tracking_mode, "black_box");
    let other = kernel
        .ledger_accounts_for_financial_account(&format!("{P}FAX1"))
        .expect("ledger");
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].kind, "fixed_asset");
    let gift = kernel
        .ledger_accounts_for_financial_account(&format!("{P}FGC1"))
        .expect("ledger");
    assert_eq!(gift.len(), 1);
    assert_eq!(gift[0].kind, "cash");
    assert_eq!(kernel.doctor(None).expect("doctor").exit_status, 0);

    let new_account = |kind, mode| NewFinancialAccount {
        id: None,
        name: "Example New".to_string(),
        kind,
        currency: "USD".to_string(),
        tracking_mode: mode,
        institution: None,
        last4: None,
    };
    // other_asset gets its own ledger kind, and only that one.
    let revision = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(revision)).expect("tx");
    let fa = tx
        .create_financial_account(new_account(
            FinancialKind::OtherAsset,
            TrackingMode::Transparent,
        ))
        .expect("other asset");
    tx.create_ledger_account(NewLedgerAccount {
        id: None,
        financial_account_id: Some(fa.clone()),
        account_type: AccountType::Asset,
        kind: LedgerKind::OtherAsset,
        parent_id: None,
        name: "Example New".to_string(),
    })
    .expect("other_asset ledger");
    // A new gift card gets an other_asset ledger account too.
    let gift_card = tx
        .create_financial_account(new_account(
            FinancialKind::GiftCard,
            TrackingMode::Transparent,
        ))
        .expect("gift card");
    tx.create_ledger_account(NewLedgerAccount {
        id: None,
        financial_account_id: Some(gift_card.clone()),
        account_type: AccountType::Asset,
        kind: LedgerKind::OtherAsset,
        parent_id: None,
        name: "Example New Gift Card".to_string(),
    })
    .expect("gift card other_asset ledger");
    tx.create_financial_account(new_account(FinancialKind::Cash, TrackingMode::BlackBox))
        .expect("black-box cash");
    tx.commit().expect("commit");
    for (fa, kind) in [
        (&fa, LedgerKind::FixedAsset),
        (&fa, LedgerKind::Cash),
        (&gift_card, LedgerKind::Cash),
    ] {
        let revision = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(revision)).expect("tx");
        let err = tx
            .create_ledger_account(NewLedgerAccount {
                id: None,
                financial_account_id: Some(fa.clone()),
                account_type: AccountType::Asset,
                kind,
                parent_id: None,
                name: "Example Wrong".to_string(),
            })
            .expect_err("mismatch");
        assert_eq!(err.code, Code::LedgerKindMismatch, "{kind:?}");
    }
    // Black box is for cash only: the kernel refuses before SQLite does.
    for kind in [
        FinancialKind::Brokerage,
        FinancialKind::Hsa,
        FinancialKind::Checking,
    ] {
        let revision = kernel.revision().expect("rev");
        let mut tx = kernel.begin_transaction(Some(revision)).expect("tx");
        let err = tx
            .create_financial_account(new_account(kind, TrackingMode::BlackBox))
            .expect_err("black box");
        assert_eq!(err.code, Code::InvalidShape);
        assert_eq!(err.token, Some("tracking_mode"));
    }
    drop(kernel);
    // And the storage backstop refuses a direct insert.
    let conn = Connection::open(&path).expect("open");
    let err = conn
        .execute(
            &format!(
                "INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('{P}FBR2','Example Brokerage 2','brokerage','USD','black_box','{T}')"
            ),
            [],
        )
        .expect_err("trigger");
    assert!(err
        .to_string()
        .contains("black box is for cash accounts only"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_newer_schema_is_never_opened_for_writing() {
    let path = temp("newer");
    drop(open(&path).expect("fresh"));
    Connection::open(&path)
        .expect("open")
        .execute_batch("PRAGMA user_version = 4")
        .expect("bump");
    let err = open(&path).map(|_| ()).expect_err("refused");
    assert_eq!(err.code, Code::StorageFault);
    let _ = std::fs::remove_file(path);
}

#[test]
fn fresh_entity_setup_still_works() {
    let path = temp("setup");
    let mut kernel = open(&path).expect("fresh");
    let mut tx = kernel.begin_transaction(Some(0)).expect("tx");
    tx.create_entity(NewEntity {
        id: None,
        party_id: None,
        name: "Example Household".to_string(),
    })
    .expect("entity");
    tx.commit().expect("commit");
    drop(kernel);
    let _ = std::fs::remove_file(path);
}

#[test]
fn migration_3_matches_the_fresh_schema_and_keeps_rows() {
    let fresh = temp("fresh3");
    drop(open(&fresh).expect("fresh"));
    let path = temp("upgrade3");
    {
        let conn = Connection::open(&path).expect("open");
        conn.execute_batch(MIGRATION_2).expect("schema m2");
        conn.execute_batch(&format!(
            "PRAGMA foreign_keys = ON;
             BEGIN;
             INSERT INTO entity(id,party_id,name,created_at) VALUES('{P}ENT1','{P}PTY1','Example Household','{T}');
             INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('{P}FCK1','Example Checking','checking','USD','transparent','{T}');
             INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('{P}C001',0,1,'setup','test','{T}');
             COMMIT;"
        ))
        .expect("rows");
        assert_eq!(user_version(&conn), 2);
    }
    drop(open(&path).expect("migrate"));
    assert_eq!(schema_text(&path), schema_text(&fresh));
    let conn = Connection::open(&path).expect("open");
    assert_eq!(user_version(&conn), SCHEMA_VERSION);
    let applied: Vec<i64> = conn
        .prepare("SELECT version FROM schema_migrations ORDER BY version")
        .expect("prepare")
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(applied, vec![3]);
    let name: String = conn
        .query_row("SELECT name FROM financial_accounts", [], |row| row.get(0))
        .expect("kept");
    assert_eq!(name, "Example Checking");
    let issues: i64 = conn
        .query_row("SELECT count(*) FROM account_issues", [], |row| row.get(0))
        .expect("table");
    assert_eq!(issues, 0);
    for path in [fresh, path] {
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn a_prerelease_migration_3_database_is_repaired_on_open() {
    let fresh = temp("fresh3r");
    drop(open(&fresh).expect("fresh"));
    let path = temp("prerelease3");
    {
        let conn = Connection::open(&path).expect("open");
        conn.execute_batch(MIGRATION_2).expect("schema m2");
        conn.execute_batch(PRERELEASE_3).expect("pre-release m3");
        conn.execute_batch(&format!(
            "PRAGMA foreign_keys = ON;
             BEGIN;
             INSERT INTO schema_migrations(version, applied_at) VALUES (3, '{T}');
             INSERT INTO entity(id,party_id,name,created_at) VALUES('{P}ENT1','{P}PTY1','Example Household','{T}');
             INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at) VALUES('{P}FCK1','Example Checking','checking','USD','transparent','{T}');
             INSERT INTO statements(id,financial_account_id,period_start,period_end,commit_id,recorded_at) VALUES('{P}S001','{P}FCK1','2026-09-01','2026-09-30','{P}C001','{T}');
             INSERT INTO commits(id,expected_revision,seq,kind,actor,recorded_at) VALUES('{P}C001',0,1,'setup','test','{T}');
             INSERT INTO statement_openings(statement_id,opening_minor,opening_source,recorded_at) VALUES('{P}S001',100,'printed','{T}');
             COMMIT;"
        ))
        .expect("rows");
        assert_eq!(user_version(&conn), 3);
    }
    drop(open(&path).expect("repair"));
    assert_eq!(schema_text(&path), schema_text(&fresh));
    let conn = Connection::open(&path).expect("open");
    assert_eq!(user_version(&conn), SCHEMA_VERSION);
    let statements: i64 = conn
        .query_row("SELECT count(*) FROM statements", [], |row| row.get(0))
        .expect("kept");
    assert_eq!(statements, 1, "event-log rows are kept");
    let cached: i64 = conn
        .query_row("SELECT count(*) FROM statement_movements", [], |row| {
            row.get(0)
        })
        .expect("table");
    assert_eq!(cached, 0);
    // Opening again is a no-op.
    drop(conn);
    drop(open(&path).expect("reopen"));
    assert_eq!(schema_text(&path), schema_text(&fresh));
    for path in [fresh, path] {
        let _ = std::fs::remove_file(path);
    }
}
