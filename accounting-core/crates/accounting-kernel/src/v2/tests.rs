//! Synthetic U17 and U18 fixtures. Amounts and names are examples, not records.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};

use super::error::persists_freeze;
use super::sqlmap::{map_message, map_sql, SqlSite};
use super::types::is_ulid;
use super::*;

const WHEN: &str = "2026-01-02T03:04:05Z";
const MINOR: i64 = 1500;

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
            std::env::temp_dir().join(format!("ya-u17-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self { dir }
    }

    fn db(&self) -> PathBuf {
        self.dir.join("entity.sqlite")
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct TickClock {
    n: Rc<Cell<u32>>,
}

impl Clock for TickClock {
    fn now_utc(&mut self) -> String {
        let n = self.n.get() + 1;
        self.n.set(n);
        format!("2026-01-02T03:04:{n:02}Z")
    }
}

struct FixedIds;

impl IdSource for FixedIds {
    fn next_id(&mut self) -> String {
        "not-a-ulid".to_string()
    }
}

struct Books {
    entity: String,
    employer: String,
    card_fin: String,
    card: String,
    food: String,
    groceries: String,
}

fn uid(suffix: &str) -> String {
    let id = format!("01ARZ3NDEKTSV4RRFFQ69G{suffix}");
    assert!(is_ulid(&id), "fixture suffix {suffix}");
    id
}

fn clock() -> Box<dyn Clock> {
    Box::new(FixedClock {
        timestamp: WHEN.to_string(),
    })
}

fn open_at(path: &Path) -> Kernel {
    Kernel::open(path, clock(), Box::new(SequenceIds::new()), "u17").expect("open")
}

fn code_of(err: Error, code: Code) -> Error {
    assert_eq!(err.code, code, "{err}");
    assert_eq!(err.class, code.class(), "{err}");
    err
}

fn party(id: &str, name: &str, label: PartyLabel) -> NewParty {
    NewParty {
        id: Some(id.to_string()),
        name: name.to_string(),
        label,
        parent_id: None,
    }
}

fn financial(
    id: &str,
    name: &str,
    kind: FinancialKind,
    currency: &str,
    last4: Option<&str>,
) -> NewFinancialAccount {
    NewFinancialAccount {
        id: Some(id.to_string()),
        name: name.to_string(),
        kind,
        currency: currency.to_string(),
        tracking_mode: TrackingMode::Transparent,
        institution: None,
        last4: last4.map(str::to_string),
    }
}

fn ledger(
    id: &str,
    financial_id: Option<&str>,
    account_type: AccountType,
    kind: LedgerKind,
    parent: Option<&str>,
    name: &str,
) -> NewLedgerAccount {
    NewLedgerAccount {
        id: Some(id.to_string()),
        financial_account_id: financial_id.map(str::to_string),
        account_type,
        kind,
        parent_id: parent.map(str::to_string),
        name: name.to_string(),
    }
}

fn posting(id: &str, account: &str, side: Side, amount: i64, currency: &str) -> NewPosting {
    NewPosting {
        id: Some(uid(id)),
        ledger_account_id: account.to_string(),
        currency: currency.to_string(),
        side,
        amount_minor: amount,
        party_id: None,
    }
}

fn event(id: &str, postings: Vec<NewPosting>) -> NewEvent {
    NewEvent {
        id: Some(uid(id)),
        recipe_id: "u17_probe".to_string(),
        recipe_version: "1".to_string(),
        effective_date: "2026-01-02".to_string(),
        description: String::new(),
        postings,
        recipe_instance_id: None,
        counterpart_entity_id: None,
        expectations: Vec::new(),
    }
}

fn recipe_half(
    books: &Books,
    event_id: &str,
    debit: &str,
    credit: &str,
    amount: i64,
    expected: i64,
) -> NewEvent {
    let mut new = event(
        event_id,
        vec![
            posting(debit, &books.groceries, Side::Debit, amount, "USD"),
            posting(credit, &books.card, Side::Credit, amount, "USD"),
        ],
    );
    new.recipe_instance_id = Some(uid("RR01"));
    new.counterpart_entity_id = Some(uid("XENT"));
    new.expectations = vec![CounterpartExpectation {
        currency: "USD".to_string(),
        expected_amount_minor: expected,
    }];
    new
}

fn purchase(
    books: &Books,
    debit_id: &str,
    credit_id: &str,
    debit_acct: &str,
    amount: i64,
    currency: &str,
) -> NewEvent {
    event(
        "EV01",
        vec![
            posting(debit_id, debit_acct, Side::Debit, amount, currency),
            posting(credit_id, &books.card, Side::Credit, amount, currency),
        ],
    )
}

fn chart(kernel: &mut Kernel) -> Books {
    let books = Books {
        entity: uid("ENT1"),
        employer: uid("ACME"),
        card_fin: uid("CARD"),
        card: uid("CRD1"),
        food: uid("FD01"),
        groceries: uid("GRC1"),
    };
    let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
    tx.create_entity(NewEntity {
        id: Some(books.entity.clone()),
        party_id: Some(uid("EPT1")),
        name: "Household".to_string(),
    })
    .expect("entity");
    tx.create_party(party(&books.employer, "Acme Corp", PartyLabel::Employer))
        .expect("party");
    tx.add_party_alias(&books.employer, "Example Grocer")
        .expect("alias");
    tx.rename(ReferenceKind::Party, &books.employer, "Acme Corp Payroll")
        .expect("rename");
    tx.create_financial_account(financial(
        &books.card_fin,
        "Example Card",
        FinancialKind::CreditCard,
        "USD",
        Some("4242"),
    ))
    .expect("financial");
    tx.create_ledger_account(ledger(
        &books.card,
        Some(&books.card_fin),
        AccountType::Liability,
        LedgerKind::Card,
        None,
        "Example Card",
    ))
    .expect("card");
    tx.create_ledger_account(ledger(
        &books.food,
        None,
        AccountType::Expense,
        LedgerKind::Category,
        None,
        "Food",
    ))
    .expect("food");
    tx.create_ledger_account(ledger(
        &books.groceries,
        None,
        AccountType::Expense,
        LedgerKind::Category,
        Some(&books.food),
        "Groceries",
    ))
    .expect("groceries");
    tx.register_recipe("u17_probe", "1").expect("recipe");
    let sealed = tx.commit().expect("commit");
    assert!(!sealed.noop);
    assert_eq!(sealed.seq, 1);
    books
}

fn column_names(kernel: &Kernel, table: &str) -> Vec<String> {
    let mut stmt = kernel
        .connection()
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("pragma");
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .expect("rows");
    rows.map(|row| row.expect("column")).collect()
}

fn expectation_rows(kernel: &Kernel, event_id: &str) -> Vec<(String, i64)> {
    let mut stmt = kernel
        .connection()
        .prepare(
            "SELECT currency, expected_amount_minor
             FROM event_counterpart_expectations WHERE event_id = ?1 ORDER BY currency",
        )
        .expect("expectations");
    let rows = stmt
        .query_map([event_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("rows");
    rows.map(|row| row.expect("expectation")).collect()
}

fn event_field(kernel: &Kernel, column: &str, id: &str) -> Option<String> {
    let sql = format!("SELECT {column} FROM accounting_events WHERE id = ?1");
    kernel
        .connection()
        .query_row(&sql, [id], |row| row.get(0))
        .expect("event")
}

fn current_halves(kernel: &Kernel, instance: &str) -> i64 {
    kernel
        .connection()
        .query_row(
            "SELECT count(*) FROM accounting_events
             WHERE recipe_instance_id = ?1 AND superseded_by IS NULL",
            [instance],
            |row| row.get(0),
        )
        .expect("count")
}

#[test]
fn happy_path_typed_accounts_parties_and_one_clock_read() {
    let tmp = Tmp::new("happy");
    let ticks = Rc::new(Cell::new(0));
    let mut kernel = Kernel::open(
        tmp.db(),
        Box::new(TickClock { n: ticks.clone() }),
        Box::new(SequenceIds::new()),
        "u17",
    )
    .expect("open");
    assert!(kernel.is_writable());
    let flag: i64 = kernel
        .connection()
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .expect("pragma");
    assert_eq!(flag, 1);

    let books = chart(&mut kernel);
    assert_eq!(ticks.get(), 1);
    assert_eq!(kernel.revision().expect("rev"), 1);

    let entity = kernel.entity().expect("read").expect("entity");
    assert_eq!(entity.id, books.entity);
    assert!(entity.name == "Household", "entity name was not stored");
    assert_eq!(entity.created_at, "2026-01-02T03:04:01Z");

    let stored = kernel.party(&books.employer).expect("read").expect("party");
    assert_eq!(stored.id, books.employer);
    assert_eq!(stored.label, "employer");
    assert!(stored.name == "Acme Corp", "party row was renamed in place");
    let current = kernel
        .current_name(ReferenceKind::Party, &books.employer)
        .expect("name")
        .expect("current");
    assert!(
        current == "Acme Corp Payroll",
        "current name did not follow the rename"
    );

    let card = kernel
        .financial_account(&books.card_fin)
        .expect("read")
        .expect("card");
    assert_eq!(card.kind, "credit_card");
    assert_eq!(card.currency, "USD");
    assert_eq!(card.last4.as_deref(), Some("4242"));
    let ledger = kernel
        .ledger_account(&books.card)
        .expect("read")
        .expect("ledger");
    assert_eq!(ledger.account_type, "liability");
    assert_eq!(ledger.kind, "card");
    assert_eq!(
        ledger.financial_account_id.as_deref(),
        Some(books.card_fin.as_str())
    );
    let leaf = kernel
        .ledger_account(&books.groceries)
        .expect("read")
        .expect("leaf");
    assert_eq!(leaf.parent_id.as_deref(), Some(books.food.as_str()));
    assert_eq!(leaf.kind, "category");

    let info = kernel.commit_at_seq(1).expect("read").expect("commit");
    assert_eq!(info.expected_revision, 0);
    assert_eq!(info.seq, 1);
    assert_eq!(info.kind, "setup");
    assert_eq!(info.recorded_at, entity.created_at);
    assert_eq!(info.id, "01ARZ3NDEKTSV4RRFFQ69G0001");
    assert_ne!(info.id, books.employer);

    let aliases: i64 = kernel
        .connection()
        .query_row(
            "SELECT count(*) FROM party_aliases WHERE party_id = ?1 AND alias = ?2",
            params![books.employer, "Example Grocer"],
            |row| row.get(0),
        )
        .expect("alias");
    assert_eq!(aliases, 1);

    let entity_cols = column_names(&kernel, "entity");
    assert!(entity_cols.iter().all(|name| name != "visibility"));
    let party_cols = column_names(&kernel, "parties");
    assert!(party_cols.iter().all(|name| name != "opaque_entity_id"));
    let ledger_cols = column_names(&kernel, "ledger_accounts");
    assert!(ledger_cols.iter().any(|name| name == "account_type"));
    assert!(ledger_cols.iter().any(|name| name == "kind"));
    assert!(ledger_cols.iter().any(|name| name == "parent_id"));
    assert!(ledger_cols
        .iter()
        .all(|name| { name != "visibility" && name != "contra" && name != "entity_id" }));
    let posting_cols = column_names(&kernel, "journal_postings");
    assert!(posting_cols.iter().all(|name| name != "entity_id"));
    assert!(party_cols.iter().all(|name| name != "entity_id"));
}

#[test]
fn caller_omitted_id_comes_from_the_injected_source() {
    let tmp = Tmp::new("ids");
    let mut kernel = open_at(&tmp.db());
    let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
    let id = tx
        .create_party(NewParty {
            id: None,
            name: "Example Grocer".to_string(),
            label: PartyLabel::Vendor,
            parent_id: None,
        })
        .expect("party");
    let sealed = tx.commit().expect("commit");
    assert_eq!(
        sealed.commit_id.as_deref(),
        Some("01ARZ3NDEKTSV4RRFFQ69G0001")
    );
    assert_eq!(id, "01ARZ3NDEKTSV4RRFFQ69G0002");
    assert!(is_ulid(&id));
}

#[test]
fn drop_without_commit_rolls_back() {
    let tmp = Tmp::new("drop");
    let mut kernel = open_at(&tmp.db());
    let id = uid("VND1");
    {
        let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
        tx.create_party(party(&id, "Example Grocer", PartyLabel::Vendor))
            .expect("party");
    }
    assert!(kernel.party(&id).expect("read").is_none());
    assert_eq!(kernel.revision().expect("rev"), 0);
    assert_eq!(kernel.commit_count().expect("count"), 0);
}

#[test]
fn revision_protocol_uses_the_caller_integer() {
    let tmp = Tmp::new("rev");
    let mut kernel = open_at(&tmp.db());

    let missing = code_of(
        kernel.begin_transaction(None).expect_err("missing"),
        Code::MissingExpectedRevision,
    );
    assert!(missing.refs.is_empty());
    let stale = code_of(
        kernel.begin_transaction(Some(-1)).expect_err("negative"),
        Code::StaleRevision,
    );
    assert_eq!(stale.refs, vec!["AT-032".to_string()]);
    let tx = kernel.begin_transaction(Some(0)).expect("lock released");
    let bare = tx.commit().expect("noop");
    assert!(bare.noop);
    assert!(bare.commit_id.is_none());
    assert!(bare.subjects.is_empty());
    assert_eq!(bare.seq, 0);
    assert_eq!(kernel.revision().expect("rev"), 0);

    let _books = chart(&mut kernel);
    for (rev, suffix) in [(1, "P001"), (2, "P002"), (3, "P003")] {
        let sealed = {
            let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
            tx.create_party(party(&uid(suffix), "Example Person", PartyLabel::Person))
                .expect("party");
            tx.commit().expect("commit")
        };
        assert_eq!(sealed.seq, rev + 1);
        let info = kernel
            .commit_at_seq(sealed.seq)
            .expect("read")
            .expect("row");
        assert_eq!(info.expected_revision, rev);
        assert_eq!(info.seq, rev + 1);
    }
    assert_eq!(kernel.revision().expect("rev"), 4);
    assert_eq!(kernel.commit_count().expect("count"), 4);
    let rejected = code_of(
        kernel.begin_transaction(Some(3)).expect_err("stale"),
        Code::StaleRevision,
    );
    assert_eq!(rejected.refs, vec!["AT-032".to_string()]);
    assert_eq!(kernel.commit_count().expect("count"), 4);
    assert!(kernel.party(&uid("P004")).expect("read").is_none());

    let mut tx = kernel.begin_transaction(Some(4)).expect("current");
    tx.create_party(party(&uid("P004"), "Example Person", PartyLabel::Person))
        .expect("party");
    let sealed = tx.commit().expect("commit");
    assert_eq!(sealed.seq, 5);
    let info = kernel.commit_at_seq(5).expect("read").expect("row");
    assert_eq!(info.expected_revision, 4);
    assert_eq!(info.seq, 5);
    assert_eq!(info.kind, "setup");
}

#[test]
fn foreign_keys_off_refuses_writes_and_reads_still_work() {
    let tmp = Tmp::new("fk");
    let mut kernel = Kernel::open_observing_disabled_foreign_keys(
        tmp.db(),
        clock(),
        Box::new(SequenceIds::new()),
        "u17",
    )
    .expect("open");
    assert!(!kernel.is_writable());
    let flag: i64 = kernel
        .connection()
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .expect("pragma");
    assert_eq!(flag, 0);
    assert_eq!(kernel.revision().expect("read"), 0);
    let begin = code_of(
        kernel.begin_transaction(Some(0)).expect_err("begin"),
        Code::ForeignKeysDisabled,
    );
    assert_eq!(begin.class, Class::Bugcheck);
    assert_eq!(begin.refs, vec!["PR-19".to_string()]);
    let freeze = code_of(
        kernel
            .record_write_freeze(Some(0), "UnsealedRows")
            .expect_err("freeze"),
        Code::ForeignKeysDisabled,
    );
    assert_eq!(freeze.class, Class::Bugcheck);
    assert_eq!(kernel.kernel_state_count().expect("count"), 0);
    assert_eq!(kernel.commit_count().expect("count"), 0);
    assert!(kernel.entity().expect("read").is_none());
}

#[test]
fn open_failures_do_not_echo_paths_or_bad_ids() {
    let tmp = Tmp::new("open");
    std::fs::create_dir(tmp.db()).expect("dir");
    let err = code_of(
        Kernel::open(tmp.db(), clock(), Box::new(SequenceIds::new()), "u17").expect_err("dir"),
        Code::StorageFault,
    );
    assert_eq!(err.class, Class::Bugcheck);
    assert!(
        !err.to_string().contains("ya-u17"),
        "storage fault leaked a path"
    );

    let shape = code_of(
        Kernel::open(
            tmp.dir.join("missing.sqlite"),
            clock(),
            Box::new(SequenceIds::new()),
            "",
        )
        .expect_err("actor"),
        Code::InvalidShape,
    );
    assert!(shape.token.is_none());

    let kernel = open_at(&tmp.dir.join("ids.sqlite"));
    let err = code_of(
        Kernel::open(
            tmp.dir.join("bad-ids.sqlite"),
            clock(),
            Box::new(FixedIds),
            "u17",
        )
        .and_then(|mut kernel| kernel.begin_transaction(Some(0)).map(|_| ()))
        .expect_err("ids"),
        Code::InvalidId,
    );
    assert!(
        !err.to_string().contains("not-a-ulid"),
        "invalid id was echoed"
    );
    assert_eq!(kernel.revision().expect("rev"), 0);
    let _ = kernel;
}

#[test]
fn write_lock_is_write_locked() {
    let tmp = Tmp::new("lock");
    let mut held = open_at(&tmp.db());
    let mut other = open_at(&tmp.db());
    let tx = held.begin_transaction(Some(0)).expect("hold");
    let err = code_of(
        other.begin_transaction(Some(0)).expect_err("busy"),
        Code::WriteLocked,
    );
    assert_eq!(err.class, Class::User);
    drop(tx);
    let tx = other.begin_transaction(Some(0)).expect("released");
    drop(tx);
}

#[test]
fn freeze_blocks_writes_until_clear() {
    let tmp = Tmp::new("freeze");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);

    let stale = code_of(
        kernel
            .record_write_freeze(Some(0), "UnsealedRows")
            .expect_err("stale"),
        Code::StaleRevision,
    );
    assert_eq!(stale.refs, vec!["AT-032".to_string()]);
    assert_eq!(kernel.kernel_state_count().expect("count"), 0);

    let bad = code_of(
        kernel
            .record_write_freeze(Some(1), "NotACode")
            .expect_err("code"),
        Code::InvalidShape,
    );
    assert!(bad.token.is_none());
    assert_eq!(bad.ids, vec!["NotACode".to_string()]);
    assert_eq!(kernel.kernel_state_count().expect("count"), 0);
    assert_eq!(kernel.revision().expect("rev"), 1);

    let missing = code_of(
        kernel
            .record_write_freeze(None, "UnsealedRows")
            .expect_err("missing"),
        Code::MissingExpectedRevision,
    );
    assert!(missing.ids.is_empty());

    let frozen = kernel
        .record_write_freeze(Some(1), "UnsealedRows")
        .expect("freeze");
    assert!(!frozen.already_present);
    assert_eq!(frozen.seq, 2);
    assert_eq!(frozen.code, "UnsealedRows");
    let info = kernel.commit_at_seq(2).expect("read").expect("commit");
    assert_eq!(info.kind, "freeze");
    assert_eq!(info.expected_revision, 1);
    assert_eq!(kernel.kernel_state_count().expect("count"), 1);

    let blocked = code_of(
        kernel.begin_transaction(Some(2)).expect_err("frozen"),
        Code::WriteFrozen,
    );
    assert_eq!(blocked.class, Class::Bugcheck);
    assert_eq!(blocked.refs, vec!["UnsealedRows".to_string()]);
    assert!(blocked.ids.contains(&frozen.row_id));
    assert!(blocked.ids.contains(&frozen.commit_id));
    let earlier = code_of(
        kernel.begin_transaction(Some(0)).expect_err("order"),
        Code::WriteFrozen,
    );
    assert_eq!(earlier.refs, vec!["UnsealedRows".to_string()]);

    let again = kernel
        .record_write_freeze(Some(2), "IntegrityFailed")
        .expect("again");
    assert!(again.already_present);
    assert_eq!(again.commit_id, frozen.commit_id);
    assert_eq!(again.row_id, frozen.row_id);
    assert_eq!(kernel.kernel_state_count().expect("count"), 1);

    let clear_stale = code_of(
        kernel.clear_write_freeze(Some(0)).expect_err("stale"),
        Code::StaleRevision,
    );
    assert_eq!(clear_stale.class, Class::User);
    assert_eq!(kernel.revision().expect("rev"), 2);
    assert_eq!(kernel.freeze().expect("read").expect("row").seq, 2);

    let cleared = kernel.clear_write_freeze(Some(2)).expect("clear");
    assert!(!cleared.noop);
    assert_eq!(cleared.seq, 3);
    assert_eq!(
        kernel.commit_at_seq(3).expect("read").expect("row").kind,
        "freeze"
    );
    assert_eq!(kernel.kernel_state_count().expect("count"), 2);
    let live = kernel.freeze().expect("read").expect("row");
    assert_eq!(live.seq, 3);
    assert_eq!(live.code, "UnsealedRows");
    assert!(!live.already_present);

    let mut tx = kernel.begin_transaction(Some(3)).expect("resumed");
    tx.create_party(party(&uid("VND1"), "Example Grocer", PartyLabel::Vendor))
        .expect("party");
    assert_eq!(tx.commit().expect("commit").seq, 4);
}

#[test]
fn clear_without_a_freeze_writes_nothing() {
    let tmp = Tmp::new("noclear");
    let mut kernel = open_at(&tmp.db());
    let err = code_of(
        kernel.clear_write_freeze(Some(0)).expect_err("clear"),
        Code::InvalidShape,
    );
    assert!(err.token.is_none());
    assert_eq!(kernel.commit_count().expect("count"), 0);
    let missing = code_of(
        kernel.clear_write_freeze(None).expect_err("missing"),
        Code::MissingExpectedRevision,
    );
    assert!(missing.ids.is_empty());
    let tx = kernel.begin_transaction(Some(0)).expect("not locked");
    drop(tx);
}

#[test]
fn user_error_does_not_persist_a_freeze() {
    let tmp = Tmp::new("nofreeze");
    let mut kernel = open_at(&tmp.db());
    let err = {
        let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
        tx.create_party(party("not-a-ulid", "Example Grocer", PartyLabel::Vendor))
            .expect_err("id")
    };
    let err = code_of(err, Code::InvalidId);
    assert!(
        !err.to_string().contains("not-a-ulid"),
        "invalid id was echoed"
    );
    assert_eq!(kernel.kernel_state_count().expect("count"), 0);
    assert_eq!(kernel.revision().expect("rev"), 0);
    let mut tx = kernel.begin_transaction(Some(0)).expect("retry");
    tx.create_party(party(&uid("VND1"), "Example Grocer", PartyLabel::Vendor))
        .expect("party");
    tx.commit().expect("commit");
}

#[test]
fn recipe_retry_is_a_noop_and_a_different_payload_conflicts() {
    let tmp = Tmp::new("recipe");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let event_id = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let event_id = tx
            .append_event(recipe_half(&books, "EV20", "PS20", "PS21", MINOR, MINOR))
            .expect("event");
        let sealed = tx.commit().expect("commit");
        assert!(!sealed.noop);
        assert_eq!(sealed.seq, 2);
        let info = kernel.commit_at_seq(2).expect("read").expect("row");
        assert_eq!(info.kind, "cross_entity");
        assert_eq!(info.expected_revision, 1);
        assert_eq!(info.id, sealed.commit_id.expect("id"));
        event_id
    };
    assert_eq!(
        event_field(&kernel, "recipe_instance_id", &event_id),
        Some(uid("RR01"))
    );
    assert_eq!(
        event_field(&kernel, "counterpart_entity_id", &event_id),
        Some(uid("XENT"))
    );
    assert_eq!(kernel.posting_count().expect("count"), 2);
    let original = kernel.commit_at_seq(2).expect("read").expect("row").id;

    let retry = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let returned = tx
            .append_event(recipe_half(&books, "EV21", "PS22", "PS23", MINOR, MINOR))
            .expect("retry");
        assert_eq!(returned, event_id);
        tx.commit().expect("noop")
    };
    assert!(retry.noop);
    assert!(retry.commit_id.is_none());
    assert_eq!(retry.seq, 2);
    match retry.subjects.as_slice() {
        [Subject::RecipeInstance {
            recipe_instance_id,
            event_id: stored,
            commit_id,
            seq,
        }] => {
            assert_eq!(recipe_instance_id, &uid("RR01"));
            assert_eq!(stored, &event_id);
            assert_eq!(commit_id, &original);
            assert_eq!(*seq, 2);
        }
        _ => panic!("noop subject"),
    }
    assert_eq!(kernel.revision().expect("rev"), 2);
    assert_eq!(current_halves(&kernel, &uid("RR01")), 1);
    assert_eq!(kernel.commit_count().expect("count"), 2);

    let conflict = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        tx.create_party(party(&uid("VND2"), "Example Grocer", PartyLabel::Vendor))
            .expect("party");
        tx.append_event(recipe_half(
            &books,
            "EV22",
            "PS24",
            "PS25",
            MINOR,
            MINOR + 1,
        ))
        .expect_err("conflict")
    };
    let conflict = code_of(conflict, Code::IdempotencyConflict);
    assert_eq!(conflict.class, Class::User);
    assert_eq!(conflict.refs, vec!["ADR 0004".to_string()]);
    assert_eq!(conflict.ids, vec![uid("RR01"), event_id.clone()]);
    let text = conflict.to_string();
    assert!(
        !text.contains("1500") && !text.contains("1501") && !text.to_lowercase().contains("acme"),
        "idempotency conflict leaked a payload"
    );
    assert!(
        kernel.party(&uid("VND2")).expect("read").is_none(),
        "conflict committed a party"
    );
    assert_eq!(kernel.commit_count().expect("count"), 2);
    assert_eq!(current_halves(&kernel, &uid("RR01")), 1);

    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let returned = tx
        .append_event(recipe_half(&books, "EV21", "PS22", "PS23", MINOR, MINOR))
        .expect("retry");
    assert_eq!(returned, event_id);
    tx.create_party(party(&uid("VND1"), "Example Grocer", PartyLabel::Vendor))
        .expect("party");
    let sealed = tx.commit().expect("commit");
    assert!(!sealed.noop);
    assert_eq!(sealed.seq, 3);
    assert_eq!(
        kernel.commit_at_seq(3).expect("read").expect("row").kind,
        "setup"
    );
    assert_eq!(current_halves(&kernel, &uid("RR01")), 1);
    assert!(kernel.party(&uid("VND1")).expect("read").is_some());
}

#[test]
fn recipe_fields_are_all_or_none_and_the_counterpart_is_not_self() {
    let tmp = Tmp::new("recipe-shape");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);

    let partial = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let mut new = recipe_half(&books, "EV20", "PS20", "PS21", MINOR, MINOR);
        new.counterpart_entity_id = None;
        tx.append_event(new).expect_err("partial")
    };
    assert_eq!(
        code_of(partial, Code::InvalidShape).token,
        Some("recipe_fields")
    );
    assert_eq!(kernel.posting_count().expect("count"), 0);

    let itself = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let mut new = recipe_half(&books, "EV20", "PS20", "PS21", MINOR, MINOR);
        new.counterpart_entity_id = Some(books.entity.clone());
        tx.append_event(new).expect_err("self")
    };
    let itself = code_of(itself, Code::InvalidShape);
    assert_eq!(itself.token, Some("counterpart_self"));
    assert!(
        !itself.to_string().contains("Household"),
        "counterpart check leaked the entity name"
    );
    assert_eq!(kernel.revision().expect("rev"), 1);
    assert_eq!(kernel.commit_count().expect("count"), 1);
}

#[test]
fn recipe_expectations_are_a_set_and_intercompany_postings_name_a_party() {
    let tmp = Tmp::new("multi");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let equity = uid("EQ01");
    let receivable = uid("AR01");
    let payable = uid("AP01");
    {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        tx.create_ledger_account(ledger(
            &equity,
            None,
            AccountType::Equity,
            LedgerKind::Equity,
            None,
            "Opening",
        ))
        .expect("equity");
        tx.create_ledger_account(ledger(
            &receivable,
            None,
            AccountType::Asset,
            LedgerKind::Receivable,
            None,
            "Due from counterpart",
        ))
        .expect("receivable");
        tx.create_ledger_account(ledger(
            &payable,
            None,
            AccountType::Liability,
            LedgerKind::Payable,
            None,
            "Due to counterpart",
        ))
        .expect("payable");
        tx.commit().expect("accounts");
    }

    let half = |event_id: &str,
                usd_debit: &str,
                usd_credit: &str,
                eur_debit: &str,
                eur_credit: &str,
                rows: Vec<(&str, i64)>| {
        let mut new = event(
            event_id,
            vec![
                posting(usd_debit, &books.groceries, Side::Debit, 500, "USD"),
                posting(usd_credit, &equity, Side::Credit, 500, "USD"),
                posting(eur_debit, &books.groceries, Side::Debit, 300, "EUR"),
                posting(eur_credit, &equity, Side::Credit, 300, "EUR"),
            ],
        );
        new.recipe_instance_id = Some(uid("RR02"));
        new.counterpart_entity_id = Some(uid("XENT"));
        new.expectations = rows
            .into_iter()
            .map(|(currency, amount)| CounterpartExpectation {
                currency: currency.to_string(),
                expected_amount_minor: amount,
            })
            .collect();
        new
    };

    let event_id = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let id = tx
            .append_event(half(
                "EV40",
                "PS40",
                "PS41",
                "PS4M",
                "PS4N",
                vec![("EUR", 300), ("USD", 500)],
            ))
            .expect("two currencies");
        let sealed = tx.commit().expect("commit");
        assert_eq!(sealed.seq, 3);
        assert_eq!(
            kernel.commit_at_seq(3).expect("read").expect("row").kind,
            "cross_entity"
        );
        id
    };
    assert_eq!(
        expectation_rows(&kernel, &event_id),
        vec![("EUR".to_string(), 300), ("USD".to_string(), 500)]
    );

    let retry = {
        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        let returned = tx
            .append_event(half(
                "EV41",
                "PS42",
                "PS43",
                "PS4P",
                "PS4Q",
                vec![("USD", 500), ("EUR", 300)],
            ))
            .expect("order does not matter");
        assert_eq!(returned, event_id);
        tx.commit().expect("noop")
    };
    assert!(retry.noop);
    assert_eq!(current_halves(&kernel, &uid("RR02")), 1);

    let changed = {
        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        tx.append_event(half(
            "EV42",
            "PS44",
            "PS45",
            "PS4R",
            "PS4S",
            vec![("USD", 500), ("EUR", 301)],
        ))
        .expect_err("different rows")
    };
    let changed = code_of(changed, Code::IdempotencyConflict);
    assert_eq!(changed.ids, vec![uid("RR02"), event_id.clone()]);
    assert!(
        !changed.to_string().contains("301"),
        "conflict leaked an expected amount"
    );
    assert_eq!(
        expectation_rows(&kernel, &event_id),
        vec![("EUR".to_string(), 300), ("USD".to_string(), 500)]
    );

    let mut reject = |new: NewEvent, code: Code| {
        let err = {
            let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
            tx.append_event(new).expect_err("shape")
        };
        assert_eq!(kernel.revision().expect("rev"), 3);
        code_of(err, code)
    };

    let mut duplicate = half(
        "EV43",
        "PS46",
        "PS47",
        "PS4T",
        "PS4V",
        vec![("USD", 500), ("USD", 200)],
    );
    duplicate.postings.truncate(2);
    assert_eq!(
        reject(duplicate, Code::InvalidShape).token,
        Some("counterpart_expectations")
    );

    let mut empty = half("EV44", "PS48", "PS49", "PS4W", "PS4X", vec![]);
    empty.postings.truncate(2);
    assert_eq!(
        reject(empty, Code::InvalidShape).token,
        Some("counterpart_expectations")
    );

    let mut bad_currency = half("EV45", "PS4A", "PS4B", "PS4Y", "PS4Z", vec![("usd", 500)]);
    bad_currency.postings.truncate(2);
    assert_eq!(
        reject(bad_currency, Code::InvalidShape).token,
        Some("counterpart_expectations")
    );

    let mut non_positive = half("EV46", "PS4C", "PS4D", "PS50", "PS51", vec![("USD", 0)]);
    non_positive.postings.truncate(2);
    assert_eq!(
        reject(non_positive, Code::InvalidMoney).code,
        Code::InvalidMoney
    );

    let mut plain = event(
        "EV47",
        vec![
            posting("PS4E", &books.groceries, Side::Debit, MINOR, "USD"),
            posting("PS4F", &books.card, Side::Credit, MINOR, "USD"),
        ],
    );
    plain.expectations = vec![CounterpartExpectation {
        currency: "USD".to_string(),
        expected_amount_minor: MINOR,
    }];
    assert_eq!(
        reject(plain, Code::InvalidShape).token,
        Some("counterpart_expectations")
    );

    let mut missing_party = recipe_half(&books, "EV48", "PS4G", "PS4H", MINOR, MINOR);
    missing_party.recipe_instance_id = Some(uid("RR06"));
    missing_party.postings[0].ledger_account_id = receivable.clone();
    let missing_party = reject(missing_party, Code::InvalidShape);
    assert_eq!(missing_party.token, Some("recipe_party"));
    assert_eq!(missing_party.refs, vec!["ADR 0004".to_string()]);
    assert_eq!(missing_party.ids, vec![receivable.clone()]);

    let mut missing_payable = recipe_half(&books, "EV4A", "PS4H", "PS4J", MINOR, MINOR);
    missing_payable.recipe_instance_id = Some(uid("RR07"));
    missing_payable.postings[1].ledger_account_id = payable.clone();
    let missing_payable = reject(missing_payable, Code::InvalidShape);
    assert_eq!(missing_payable.token, Some("recipe_party"));
    assert_eq!(missing_payable.refs, vec!["ADR 0004".to_string()]);
    assert_eq!(missing_payable.ids, vec![payable]);

    let mut named = recipe_half(&books, "EV49", "PS4K", "PS52", MINOR, MINOR);
    named.recipe_instance_id = Some(uid("RR06"));
    named.postings[0].ledger_account_id = receivable.clone();
    named.postings[0].party_id = Some(books.employer.clone());
    let named_id = {
        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        let id = tx.append_event(named).expect("party set");
        let sealed = tx.commit().expect("commit");
        assert_eq!(sealed.seq, 4);
        id
    };

    // A corrected replacement is also a half, so a dropped party is the same token.
    let mut dropped = recipe_half(&books, "EV4B", "PS53", "PS54", MINOR, MINOR);
    dropped.recipe_instance_id = Some(uid("RR06"));
    dropped.postings[0].ledger_account_id = receivable.clone();
    let dropped_party = {
        let mut tx = kernel.begin_transaction(Some(4)).expect("begin");
        tx.correct_event(&named_id, Some(dropped))
            .expect_err("replacement party")
    };
    let dropped_party = code_of(dropped_party, Code::InvalidShape);
    assert_eq!(dropped_party.token, Some("recipe_party"));
    assert_eq!(dropped_party.refs, vec!["ADR 0004".to_string()]);
    assert_eq!(dropped_party.ids, vec![receivable]);
    assert_eq!(kernel.revision().expect("rev"), 4);
    assert_eq!(current_halves(&kernel, &uid("RR06")), 1);
}

#[test]
fn correction_supersedes_before_the_replacement_and_a_retired_instance_conflicts() {
    let tmp = Tmp::new("correct");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let original = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let id = tx
            .append_event(recipe_half(&books, "EV20", "PS20", "PS21", MINOR, MINOR))
            .expect("half");
        tx.commit().expect("commit");
        id
    };

    let replacement_id = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let next = recipe_half(&books, "EV23", "PS30", "PS31", MINOR - 100, MINOR - 100);
        let id = tx
            .correct_event(&original, Some(next))
            .expect("correct")
            .expect("replacement");
        let sealed = tx.commit().expect("commit");
        assert_eq!(sealed.seq, 3);
        assert_eq!(
            kernel.commit_at_seq(3).expect("read").expect("row").kind,
            "correct"
        );
        id
    };
    let reversal = event_field(&kernel, "superseded_by", &original).expect("reversal");
    assert_ne!(reversal, replacement_id);
    assert_eq!(event_field(&kernel, "recipe_instance_id", &reversal), None);
    assert_eq!(
        event_field(&kernel, "reverses_id", &reversal),
        Some(original.clone())
    );
    assert_eq!(
        event_field(&kernel, "recipe_instance_id", &replacement_id),
        Some(uid("RR01"))
    );
    assert_eq!(
        event_field(&kernel, "counterpart_entity_id", &replacement_id),
        Some(uid("XENT"))
    );
    assert_eq!(current_halves(&kernel, &uid("RR01")), 1);
    assert!(expectation_rows(&kernel, &reversal).is_empty());
    assert_eq!(
        expectation_rows(&kernel, &replacement_id),
        vec![("USD".to_string(), MINOR - 100)]
    );

    let retired = {
        let tmp = Tmp::new("retired");
        let mut kernel = open_at(&tmp.db());
        let books = chart(&mut kernel);
        let original = {
            let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
            let id = tx
                .append_event(recipe_half(&books, "EV20", "PS20", "PS21", MINOR, MINOR))
                .expect("half");
            tx.commit().expect("commit");
            id
        };
        {
            let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
            assert!(tx.correct_event(&original, None).expect("retire").is_none());
            tx.commit().expect("commit");
        }
        let err = {
            let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
            tx.append_event(recipe_half(&books, "EV24", "PS32", "PS33", MINOR, MINOR))
                .expect_err("retired")
        };
        let err = code_of(err, Code::IdempotencyConflict);
        assert_eq!(err.ids[0], uid("RR01"));
        assert_eq!(current_halves(&kernel, &uid("RR01")), 0);
        err
    };
    assert_eq!(retired.code, Code::IdempotencyConflict);
}

#[test]
fn posting_rejections_and_leaf_success() {
    let tmp = Tmp::new("post");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);

    let reject = |kernel: &mut Kernel, new: NewEvent, code: Code| {
        let err = {
            let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
            tx.append_event(new).expect_err("stage")
        };
        let err = code_of(err, code);
        assert_eq!(kernel.posting_count().expect("count"), 0);
        assert_eq!(kernel.revision().expect("rev"), 1);
        err
    };

    let nonleaf = reject(
        &mut kernel,
        purchase(&books, "PS01", "PS02", &books.food, MINOR, "USD"),
        Code::NonLeafCategory,
    );
    assert_eq!(nonleaf.refs, vec!["INV-003".to_string()]);
    assert_eq!(nonleaf.ids, vec![books.food.clone()]);

    let currency = reject(
        &mut kernel,
        purchase(&books, "PS01", "PS02", &books.groceries, MINOR, "EUR"),
        Code::CurrencyMismatch,
    );
    assert_eq!(currency.class, Class::User);
    assert_eq!(currency.refs, vec!["INV-005".to_string()]);
    assert_eq!(
        currency.ids,
        vec![books.card.clone(), books.card_fin.clone()]
    );
    let text = currency.to_string();
    assert!(
        !text.contains("EUR") && !text.contains("1500"),
        "currency mismatch leaked a payload"
    );

    let mut unbalanced = purchase(&books, "PS01", "PS02", &books.groceries, MINOR, "USD");
    unbalanced.postings[1].amount_minor = MINOR - 100;
    let unbalanced = reject(&mut kernel, unbalanced, Code::Unbalanced);
    assert_eq!(unbalanced.refs, vec!["INV-001".to_string()]);
    assert!(
        !unbalanced.to_string().contains("1500"),
        "unbalanced leaked a magnitude"
    );

    reject(
        &mut kernel,
        event(
            "EV01",
            vec![posting("PS01", &books.groceries, Side::Debit, MINOR, "USD")],
        ),
        Code::InsufficientPostings,
    );
    reject(
        &mut kernel,
        purchase(&books, "PS01", "PS02", &books.groceries, 0, "USD"),
        Code::InvalidMoney,
    );
    let mut unknown = purchase(&books, "PS01", "PS02", &books.groceries, MINOR, "USD");
    unknown.recipe_id = "missing".to_string();
    reject(&mut kernel, unknown, Code::UnknownRecipe);
    let mut dated = purchase(&books, "PS01", "PS02", &books.groceries, MINOR, "USD");
    dated.effective_date = "2026-13-40".to_string();
    reject(&mut kernel, dated, Code::InvalidDate);
    let mut missing = purchase(&books, "PS01", "PS02", &books.groceries, MINOR, "USD");
    missing.postings[0].ledger_account_id = uid("ZZZZ");
    reject(&mut kernel, missing, Code::UnknownTarget);

    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    tx.append_event(purchase(
        &books,
        "PS01",
        "PS02",
        &books.groceries,
        MINOR,
        "USD",
    ))
    .expect("leaf");
    let sealed = tx.commit().expect("commit");
    assert_eq!(sealed.seq, 2);
    assert_eq!(
        kernel.commit_at_seq(2).expect("read").expect("row").kind,
        "interpret"
    );
    assert_eq!(kernel.posting_count().expect("count"), 2);

    let child = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        tx.create_ledger_account(ledger(
            &uid("TAKE"),
            None,
            AccountType::Expense,
            LedgerKind::Category,
            Some(&books.groceries),
            "Takeout",
        ))
        .expect_err("parent")
    };
    let child = code_of(child, Code::CategoryParentInvalid);
    assert_eq!(child.refs, vec!["INV-003".to_string()]);
    assert!(kernel.ledger_account(&uid("TAKE")).expect("read").is_none());
    assert_eq!(kernel.posting_count().expect("count"), 2);
}

#[test]
fn account_and_party_errors() {
    let tmp = Tmp::new("shape");
    let mut kernel = open_at(&tmp.db());

    let uninit = {
        let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
        tx.create_ledger_account(ledger(
            &uid("CSA1"),
            None,
            AccountType::Asset,
            LedgerKind::Cash,
            None,
            "Cash",
        ))
        .expect_err("uninit")
    };
    let uninit = code_of(uninit, Code::DatabaseUninitialized);
    assert_eq!(uninit.refs, vec!["ADR 0004".to_string()]);
    assert_eq!(kernel.revision().expect("rev"), 0);

    let books = chart(&mut kernel);
    let reject = |kernel: &mut Kernel,
                  run: fn(&mut Transaction<'_>, &Books) -> Result<(), Error>,
                  code: Code| {
        let err = {
            let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
            run(&mut tx, &books).expect_err("reject")
        };
        let err = code_of(err, code);
        assert_eq!(kernel.revision().expect("rev"), 1);
        err
    };

    let same_id = reject(
        &mut kernel,
        |tx, _| {
            tx.create_entity(NewEntity {
                id: Some(uid("ENT1")),
                party_id: Some(uid("ENT1")),
                name: "Household".to_string(),
            })
            .map(|_| ())
        },
        Code::InvalidShape,
    );
    assert_eq!(same_id.token, Some("unique_other"));
    let second = reject(
        &mut kernel,
        |tx, _| {
            tx.create_entity(NewEntity {
                id: Some(uid("XENT")),
                party_id: Some(uid("EPT1")),
                name: "Other".to_string(),
            })
            .map(|_| ())
        },
        Code::SecondEntity,
    );
    assert_eq!(second.refs, vec!["ADR 0004".to_string()]);
    assert!(kernel.entity().expect("read").expect("entity").id == books.entity);

    let duplicate = reject(
        &mut kernel,
        |tx, books| {
            tx.create_party(party(&books.employer, "Acme Corp", PartyLabel::Employer))
                .map(|_| ())
        },
        Code::DuplicateId,
    );
    assert_eq!(duplicate.ids, vec![books.employer.clone()]);
    let invalid = reject(
        &mut kernel,
        |tx, _| {
            tx.create_party(party("not-a-ulid", "Example Grocer", PartyLabel::Vendor))
                .map(|_| ())
        },
        Code::InvalidId,
    );
    assert!(invalid.ids.is_empty());
    assert!(invalid.token.is_none());
    let empty = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        tx.create_party(party(&uid("VND1"), "", PartyLabel::Vendor))
            .expect_err("name")
    };
    let empty = code_of(empty, Code::InvalidShape);
    assert!(empty.token.is_none());

    reject(
        &mut kernel,
        |tx, _| {
            tx.create_party(NewParty {
                id: Some(uid("VND1")),
                name: "Example Grocer".to_string(),
                label: PartyLabel::Vendor,
                parent_id: Some(uid("VND1")),
            })
            .map(|_| ())
        },
        Code::UnknownTarget,
    );
    reject(
        &mut kernel,
        |tx, _| {
            tx.create_party(NewParty {
                id: Some(uid("VND1")),
                name: "Example Grocer".to_string(),
                label: PartyLabel::Vendor,
                parent_id: Some(uid("ZZZZ")),
            })
            .map(|_| ())
        },
        Code::UnknownTarget,
    );
    let alias = reject(
        &mut kernel,
        |tx, books| {
            tx.add_party_alias(&books.employer, "Example Grocer")
                .map(|_| ())
        },
        Code::InvalidShape,
    );
    assert_eq!(alias.token, Some("unique_other"));
    reject(
        &mut kernel,
        |tx, _| {
            tx.add_party_alias(&uid("ZZZZ"), "Example Grocer")
                .map(|_| ())
        },
        Code::UnknownTarget,
    );
    let missing_name = code_of(
        {
            let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
            tx.rename(ReferenceKind::Party, &uid("ZZZZ"), "Replacement")
                .expect_err("rename")
        },
        Code::RenameTargetMissing,
    );
    assert_eq!(missing_name.ids, vec![uid("ZZZZ")]);

    for currency in ["usd", "US", "USDD"] {
        let err = {
            let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
            tx.create_financial_account(financial(
                &uid("CSH1"),
                "Checking",
                FinancialKind::Checking,
                currency,
                None,
            ))
            .expect_err("currency")
        };
        code_of(err, Code::InvalidCurrency);
    }
    let last4 = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        tx.create_financial_account(financial(
            &uid("CSH1"),
            "Checking",
            FinancialKind::Checking,
            "USD",
            Some("12ab"),
        ))
        .expect_err("last4")
    };
    assert_eq!(code_of(last4, Code::InvalidShape).token, Some("last4"));

    let parent = code_of(
        {
            let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
            tx.create_ledger_account(ledger(
                &uid("TAKE"),
                None,
                AccountType::Expense,
                LedgerKind::Category,
                Some(&uid("ZZZZ")),
                "Takeout",
            ))
            .expect_err("parent")
        },
        Code::CategoryParentInvalid,
    );
    assert_eq!(parent.refs, vec!["INV-003".to_string()]);

    let typed = code_of(
        {
            let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
            tx.create_ledger_account(ledger(
                &uid("NC01"),
                None,
                AccountType::Income,
                LedgerKind::Category,
                None,
                "Wages",
            ))
            .expect("income");
            tx.create_ledger_account(ledger(
                &uid("TAKE"),
                None,
                AccountType::Expense,
                LedgerKind::Category,
                Some(&uid("NC01")),
                "Takeout",
            ))
            .expect_err("type")
        },
        Code::CategoryParentInvalid,
    );
    assert_eq!(
        typed.refs,
        vec!["INV-003".to_string(), "ADR 0008".to_string()]
    );

    let mismatch = code_of(
        {
            let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
            tx.create_financial_account(financial(
                &uid("CSH1"),
                "Checking",
                FinancialKind::Checking,
                "USD",
                None,
            ))
            .expect("checking");
            tx.create_ledger_account(ledger(
                &uid("CRD1"),
                Some(&uid("CSH1")),
                AccountType::Liability,
                LedgerKind::Card,
                None,
                "Card",
            ))
            .expect_err("kind")
        },
        Code::LedgerKindMismatch,
    );
    assert_eq!(mismatch.refs, vec!["ADR 0008".to_string()]);
    assert!(kernel.ledger_account(&uid("CSA1")).expect("read").is_none());
}

#[test]
fn legal_kind_pairs_commit_and_illegal_pairs_do_not() {
    let tmp = Tmp::new("kinds");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    tx.create_financial_account(NewFinancialAccount {
        id: Some(uid("CSH1")),
        name: "Checking".to_string(),
        kind: FinancialKind::Checking,
        currency: "USD".to_string(),
        tracking_mode: TrackingMode::Transparent,
        institution: Some(String::new()),
        last4: None,
    })
    .expect("checking");
    tx.create_financial_account(financial(
        &uid("N011"),
        "Loan",
        FinancialKind::Loan,
        "USD",
        None,
    ))
    .expect("loan");
    tx.create_financial_account(financial(
        &uid("BRK1"),
        "Brokerage",
        FinancialKind::Brokerage,
        "USD",
        None,
    ))
    .expect("brokerage");
    tx.create_financial_account(financial(
        &uid("REST"),
        "House",
        FinancialKind::RealEstate,
        "USD",
        None,
    ))
    .expect("estate");
    let pairs = [
        (
            uid("CSA1"),
            Some(uid("CSH1")),
            AccountType::Asset,
            LedgerKind::Cash,
            "Cash",
        ),
        (
            uid("ND01"),
            Some(uid("N011")),
            AccountType::Liability,
            LedgerKind::Loan,
            "Loan",
        ),
        (
            uid("NV02"),
            Some(uid("BRK1")),
            AccountType::Asset,
            LedgerKind::Investment,
            "Brokerage",
        ),
        (
            uid("FX01"),
            Some(uid("REST")),
            AccountType::Asset,
            LedgerKind::FixedAsset,
            "House",
        ),
        (
            uid("RCV1"),
            None,
            AccountType::Asset,
            LedgerKind::Receivable,
            "Receivable",
        ),
        (
            uid("PAY1"),
            None,
            AccountType::Liability,
            LedgerKind::Payable,
            "Payable",
        ),
        (
            uid("C001"),
            None,
            AccountType::Asset,
            LedgerKind::Clearing,
            "Clearing",
        ),
        (
            uid("EQ01"),
            None,
            AccountType::Equity,
            LedgerKind::OpeningEquity,
            "Opening",
        ),
        (
            uid("NC01"),
            None,
            AccountType::Income,
            LedgerKind::Category,
            "Wages",
        ),
    ];
    for (id, financial_id, account_type, kind, name) in pairs {
        tx.create_ledger_account(ledger(
            &id,
            financial_id.as_deref(),
            account_type,
            kind,
            None,
            name,
        ))
        .expect(name);
    }
    assert_eq!(tx.commit().expect("commit").seq, 2);
    let institution: Option<String> = kernel
        .connection()
        .query_row(
            "SELECT institution FROM financial_accounts WHERE id = ?1",
            [uid("CSH1")],
            |row| row.get(0),
        )
        .expect("institution");
    assert!(institution.is_none(), "empty institution was stored");
    assert_eq!(
        kernel
            .ledger_account(&uid("EQ01"))
            .expect("read")
            .expect("equity")
            .kind,
        "opening_equity"
    );

    let illegal = |kernel: &mut Kernel, new: NewLedgerAccount| {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        tx.create_ledger_account(new).expect_err("illegal")
    };
    assert_eq!(
        code_of(
            illegal(
                &mut kernel,
                ledger(
                    &uid("TAKE"),
                    Some(&uid("CSH1")),
                    AccountType::Expense,
                    LedgerKind::Category,
                    None,
                    "Food",
                ),
            ),
            Code::InvalidShape,
        )
        .token,
        Some("ledger_kind")
    );
    assert_eq!(
        code_of(
            illegal(
                &mut kernel,
                ledger(
                    &uid("TAKE"),
                    None,
                    AccountType::Liability,
                    LedgerKind::Cash,
                    None,
                    "Cash"
                ),
            ),
            Code::InvalidShape,
        )
        .token,
        Some("ledger_kind")
    );
    assert_eq!(
        code_of(
            illegal(
                &mut kernel,
                ledger(
                    &uid("TAKE"),
                    None,
                    AccountType::Expense,
                    LedgerKind::Receivable,
                    None,
                    "Due",
                ),
            ),
            Code::InvalidShape,
        )
        .token,
        Some("ledger_kind")
    );
    assert_eq!(
        code_of(
            illegal(
                &mut kernel,
                ledger(
                    &uid("TAKE"),
                    None,
                    AccountType::Expense,
                    LedgerKind::Clearing,
                    None,
                    "Clearing",
                ),
            ),
            Code::InvalidShape,
        )
        .token,
        Some("ledger_kind")
    );
    assert_eq!(kernel.revision().expect("rev"), 2);
}

#[test]
fn parsers_reject_contra_and_unknown_labels() {
    assert_eq!(
        AccountType::parse("contra").expect_err("type").token,
        Some("account_type")
    );
    assert_eq!(
        LedgerKind::parse("contra").expect_err("kind").token,
        Some("ledger_kind")
    );
    assert_eq!(
        FinancialKind::parse("paypal").expect_err("fin").token,
        Some("financial_kind")
    );
    assert_eq!(
        TrackingMode::parse("hidden").expect_err("track").token,
        Some("tracking_mode")
    );
    assert_eq!(
        PartyLabel::parse("merchant").expect_err("label").token,
        Some("party_label")
    );
    assert_eq!(
        Side::parse("both").expect_err("side").token,
        Some("posting_side")
    );
    assert_eq!(Code::CurrencyMismatch.class(), Class::User);
    assert!(!persists_freeze(Code::CurrencyMismatch));
    assert!(!persists_freeze(Code::ForeignKeysDisabled));
    assert!(persists_freeze(Code::UnsealedRows));
    let shown = Error::new(Code::StaleRevision, &["AT-032"], vec![]);
    assert_eq!(
        shown.to_string(),
        "code=StaleRevision class=user refs=AT-032"
    );
}

#[test]
fn storage_message_map() {
    let recipe = map_message(
        "UNIQUE constraint failed: accounting_events.recipe_instance_id",
        SqlSite::Staging,
    );
    assert_eq!(recipe.code, Code::IdempotencyConflict);
    assert_eq!(recipe.refs, vec!["ADR 0004".to_string()]);
    let itself = map_message(
        "ADR 0004: counterpart_entity_id must be another entity",
        SqlSite::Staging,
    );
    assert_eq!(itself.code, Code::InvalidShape);
    assert_eq!(itself.token, Some("counterpart_self"));
    let fields = map_message(
        "CHECK constraint failed: (recipe_instance_id IS NULL) = (counterpart_entity_id IS NULL)",
        SqlSite::Staging,
    );
    assert_eq!(fields.token, Some("recipe_fields"));
    let duplicate = map_message(
        "UNIQUE constraint failed: event_counterpart_expectations.event_id, event_counterpart_expectations.currency",
        SqlSite::Staging,
    );
    assert_eq!(duplicate.token, Some("counterpart_expectations"));
    let missing = map_message(
        "ADR 0004: a recipe half needs at least one counterpart expectation",
        SqlSite::Seal,
    );
    assert_eq!(missing.code, Code::ValidatorMissed);
    let amount = map_message(
        "CHECK constraint failed: expected_amount_minor > 0",
        SqlSite::Staging,
    );
    assert_eq!(amount.code, Code::InvalidMoney);

    let revision = map_message(
        "CHECK constraint failed: seq = expected_revision + 1",
        SqlSite::Seal,
    );
    assert_eq!(revision.code, Code::RevisionMismatch);
    assert_eq!(revision.class, Class::User);

    let seal = map_message(
        "AT-032: stale revision (expected_revision is not the current revision)",
        SqlSite::Seal,
    );
    assert_eq!(seal.code, Code::ValidatorMissed);
    assert_eq!(seal.class, Class::Bugcheck);
    assert_eq!(seal.refs, vec!["StaleRevision".to_string()]);
    let staging = map_message(
        "AT-032: stale revision (expected_revision is not the current revision)",
        SqlSite::Staging,
    );
    assert_eq!(staging.code, Code::StaleRevision);
    assert_eq!(staging.class, Class::User);

    let currency = map_message(
        "INV-005: posting currency must match the financial account currency",
        SqlSite::Staging,
    );
    assert_eq!(currency.code, Code::CurrencyMismatch);
    assert_eq!(currency.class, Class::User);
    assert_eq!(currency.refs, vec!["INV-005".to_string()]);

    assert_eq!(
        map_message("UNIQUE constraint failed: parties.id", SqlSite::Staging).code,
        Code::DuplicateId
    );
    assert_eq!(
        map_message(
            "UNIQUE constraint failed: entity.singleton",
            SqlSite::Staging
        )
        .code,
        Code::SecondEntity
    );
    assert_eq!(
        map_message(
            "UNIQUE constraint failed: entity.party_id",
            SqlSite::Staging
        )
        .token,
        Some("unique_other")
    );
    assert_eq!(
        map_message(
            "ADR 0008: ledger accounts are immutable; rename via reference_renames",
            SqlSite::Staging,
        )
        .code,
        Code::AppendOnlyViolation
    );
    let partial = map_message(
        "FOREIGN KEY constraint failed",
        SqlSite::Finalize {
            commits_inserted: false,
        },
    );
    assert_eq!(partial.code, Code::PartialCommit);
    assert_eq!(partial.class, Class::Bugcheck);
    let missed = map_message(
        "FOREIGN KEY constraint failed",
        SqlSite::Finalize {
            commits_inserted: true,
        },
    );
    assert_eq!(missed.code, Code::ValidatorMissed);
    assert_eq!(missed.refs, vec!["UnknownTarget".to_string()]);
    assert_eq!(
        map_message(
            "INV-003/ADR 0008: income/expense postings must use a leaf category account",
            SqlSite::Staging
        )
        .code,
        Code::NonLeafCategory
    );
    assert_eq!(
        map_message("no such rule", SqlSite::Staging).code,
        Code::UnmappedStorageError
    );
}

#[test]
fn bad_clock_writes_nothing() {
    let tmp = Tmp::new("clock");
    struct BadClock;
    impl Clock for BadClock {
        fn now_utc(&mut self) -> String {
            "not-a-timestamp".to_string()
        }
    }
    let mut kernel = Kernel::open(
        tmp.db(),
        Box::new(BadClock),
        Box::new(SequenceIds::new()),
        "u17",
    )
    .expect("open");
    let err = code_of(
        kernel.begin_transaction(Some(0)).expect_err("clock"),
        Code::InvalidDate,
    );
    assert!(err.ids.is_empty());
    assert_eq!(kernel.revision().expect("rev"), 0);
    assert_eq!(kernel.commit_count().expect("count"), 0);
}

fn exec_code(kernel: &Kernel, sql: &str, params: impl rusqlite::Params) -> Code {
    let err = kernel
        .connection()
        .execute(sql, params)
        .expect_err("storage accepted a forbidden write");
    map_sql(err, SqlSite::Staging).code
}

fn i64_sql(kernel: &Kernel, sql: &str) -> i64 {
    kernel
        .connection()
        .query_row(sql, [], |row| row.get(0))
        .expect("scalar")
}

fn i64_cell(kernel: &Kernel, sql: &str, id: &str) -> i64 {
    kernel
        .connection()
        .query_row(sql, [id], |row| row.get(0))
        .expect("scalar")
}

fn register_ids(kernel: &Kernel) -> Vec<String> {
    let mut stmt = kernel
        .connection()
        .prepare("SELECT id FROM register_events ORDER BY id")
        .expect("register");
    stmt.query_map([], |row| row.get(0))
        .expect("rows")
        .map(|row| row.expect("id"))
        .collect()
}

fn index_sql(kernel: &Kernel, name: &str) -> String {
    kernel
        .connection()
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?1",
            [name],
            |row| row.get(0),
        )
        .expect("index")
}

struct Rollback<'a>(&'a rusqlite::Connection);

impl Drop for Rollback<'_> {
    fn drop(&mut self) {
        let _ = self.0.execute_batch("ROLLBACK");
    }
}

/// U18 acceptance: the only accepted update is `superseded_by`, set once, to the
/// reversing event, inside that reversal's still-open commit. Every other update
/// and every delete raises.
#[test]
fn append_only_trigger_rejects_every_other_update() {
    let tmp = Tmp::new("u18-trigger");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let event_id = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let id = tx
            .append_event(purchase(
                &books,
                "PS01",
                "PS02",
                &books.groceries,
                MINOR,
                "USD",
            ))
            .expect("event");
        tx.commit().expect("commit");
        id
    };
    let posting_id = uid("PS01");
    let commit_id = kernel.commit_at_seq(2).expect("read").expect("commit").id;
    assert_eq!(kernel.revision().expect("rev"), 2);
    assert!(event_field(&kernel, "superseded_by", &event_id).is_none());

    let other = uid("EV99");
    let other_commit = uid("C099");
    let instance = uid("RR99");
    let counterpart = uid("XENT");
    let paired = [
        (
            "UPDATE accounting_events SET id = ?1 WHERE id = ?2",
            other.as_str(),
        ),
        (
            "UPDATE accounting_events SET commit_id = ?1 WHERE id = ?2",
            other_commit.as_str(),
        ),
        (
            "UPDATE accounting_events SET recipe_instance_id = ?1 WHERE id = ?2",
            instance.as_str(),
        ),
        (
            "UPDATE accounting_events SET counterpart_entity_id = ?1 WHERE id = ?2",
            counterpart.as_str(),
        ),
    ];
    for (sql, value) in paired {
        assert_eq!(
            exec_code(&kernel, sql, params![value, event_id]),
            Code::SupersedeInvalid,
            "{sql}"
        );
    }
    let fact_updates = [
        "UPDATE accounting_events SET recipe_id = 'other' WHERE id = ?1",
        "UPDATE accounting_events SET recipe_version = '9' WHERE id = ?1",
        "UPDATE accounting_events SET effective_date = '2026-01-03' WHERE id = ?1",
        "UPDATE accounting_events SET description = 'edited' WHERE id = ?1",
        "UPDATE accounting_events SET recorded_at = '2026-01-03T00:00:00Z' WHERE id = ?1",
        "UPDATE accounting_events SET description = description WHERE id = ?1",
        "UPDATE accounting_events SET superseded_by = NULL WHERE id = ?1",
    ];
    for sql in fact_updates {
        assert_eq!(
            exec_code(&kernel, sql, params![event_id]),
            Code::SupersedeInvalid,
            "{sql}"
        );
    }
    assert_eq!(
        exec_code(
            &kernel,
            "UPDATE accounting_events SET reverses_id = ?1 WHERE id = ?2",
            params![other, event_id]
        ),
        Code::SupersedeInvalid
    );
    assert_eq!(
        exec_code(
            &kernel,
            "UPDATE accounting_events SET superseded_by = ?1 WHERE id = ?1",
            params![event_id]
        ),
        Code::SupersedeInvalid
    );
    assert_eq!(
        exec_code(
            &kernel,
            "DELETE FROM accounting_events WHERE id = ?1",
            params![event_id]
        ),
        Code::AppendOnlyViolation
    );
    assert_eq!(
        exec_code(
            &kernel,
            "UPDATE journal_postings SET memo = 'edited' WHERE id = ?1",
            params![posting_id]
        ),
        Code::AppendOnlyViolation
    );
    assert_eq!(
        exec_code(
            &kernel,
            "DELETE FROM journal_postings WHERE id = ?1",
            params![posting_id]
        ),
        Code::AppendOnlyViolation
    );
    assert_eq!(
        exec_code(
            &kernel,
            "INSERT INTO journal_postings(
                id, event_id, ledger_account_id, currency, side, amount_minor
             ) VALUES (?1, ?2, ?3, 'USD', 'debit', 1)",
            params![uid("PSX1"), event_id, uid("GRC1")]
        ),
        Code::CommitSealed
    );
    assert_eq!(
        exec_code(
            &kernel,
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-01-02', ?3)",
            params![uid("EV98"), commit_id, WHEN]
        ),
        Code::CommitSealed
    );
    assert_eq!(
        event_field(&kernel, "description", &event_id),
        Some(String::new())
    );
    assert_eq!(kernel.revision().expect("rev"), 2);
    assert_eq!(kernel.posting_count().expect("count"), 2);

    let conn = kernel.connection();
    conn.execute_batch("BEGIN").expect("begin");
    let rollback = Rollback(conn);
    let reversal = uid("EV02");
    let open_commit = uid("C003");
    assert_eq!(
        exec_code(
            &kernel,
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at, reverses_id
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-02-02', ?3, ?4)",
            params![uid("EV05"), open_commit, WHEN, event_id]
        ),
        Code::ReversalTargetInvalid
    );
    assert_eq!(
        exec_code(
            &kernel,
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at, superseded_by
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-01-02', ?3, ?4)",
            params![uid("EV06"), open_commit, WHEN, event_id]
        ),
        Code::EventInsertedSuperseded
    );
    kernel
        .connection()
        .execute(
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at, reverses_id
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-01-02', ?3, ?4)",
            params![reversal, open_commit, WHEN, event_id],
        )
        .expect("reversal");
    kernel
        .connection()
        .execute(
            "INSERT INTO journal_postings(
                id, event_id, ledger_account_id, currency, side, amount_minor
             ) VALUES (?1, ?2, ?3, 'USD', 'credit', ?4)",
            params![uid("PS03"), reversal, uid("GRC1"), MINOR],
        )
        .expect("reversal category");
    kernel
        .connection()
        .execute(
            "INSERT INTO journal_postings(
                id, event_id, ledger_account_id, currency, side, amount_minor
             ) VALUES (?1, ?2, ?3, 'USD', 'debit', ?4)",
            params![uid("PS04"), reversal, uid("CRD1"), MINOR],
        )
        .expect("reversal card");
    assert_eq!(
        exec_code(
            &kernel,
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at, reverses_id
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-01-02', ?3, ?4)",
            params![uid("EV07"), open_commit, WHEN, reversal]
        ),
        Code::ReversalTargetInvalid
    );
    kernel
        .connection()
        .execute(
            "UPDATE accounting_events SET superseded_by = ?1 WHERE id = ?2",
            params![reversal, event_id],
        )
        .expect("set once");
    assert_eq!(
        event_field(&kernel, "superseded_by", &event_id),
        Some(reversal.clone())
    );
    assert_eq!(
        exec_code(
            &kernel,
            "UPDATE accounting_events SET superseded_by = ?1 WHERE id = ?2",
            params![uid("EV07"), event_id]
        ),
        Code::SupersedeInvalid
    );
    assert_eq!(
        exec_code(
            &kernel,
            "UPDATE accounting_events SET superseded_by = NULL WHERE id = ?1",
            params![event_id]
        ),
        Code::SupersedeInvalid
    );
    assert_eq!(
        exec_code(
            &kernel,
            "UPDATE accounting_events SET description = 'edited', superseded_by = ?1 WHERE id = ?2",
            params![reversal, event_id]
        ),
        Code::SupersedeInvalid
    );
    assert_eq!(
        exec_code(
            &kernel,
            "DELETE FROM accounting_events WHERE id = ?1",
            params![event_id]
        ),
        Code::AppendOnlyViolation
    );
    drop(rollback);
    assert!(event_field(&kernel, "superseded_by", &event_id).is_none());
    assert_eq!(
        i64_cell(
            &kernel,
            "SELECT count(*) FROM accounting_events WHERE id = ?1",
            &reversal
        ),
        0
    );
    assert_eq!(kernel.revision().expect("rev"), 2);
}

#[test]
fn correction_sets_superseded_by_once_and_a_second_correction_reverses_the_replacement() {
    let tmp = Tmp::new("u18-correct");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let original = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let id = tx
            .append_event(purchase(
                &books,
                "PS01",
                "PS02",
                &books.groceries,
                MINOR,
                "USD",
            ))
            .expect("event");
        tx.commit().expect("commit");
        id
    };

    let unbalanced = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let mut next = purchase(&books, "PS03", "PS04", &books.groceries, MINOR, "USD");
        next.id = Some(uid("EV09"));
        next.postings[1].amount_minor = MINOR - 50;
        tx.correct_event(&original, Some(next))
            .expect_err("unbalanced replacement")
    };
    let unbalanced = code_of(unbalanced, Code::Unbalanced);
    assert_eq!(unbalanced.refs, vec!["INV-001".to_string()]);
    assert!(event_field(&kernel, "superseded_by", &original).is_none());
    assert_eq!(kernel.revision().expect("rev"), 2);
    assert_eq!(kernel.commit_count().expect("count"), 2);

    let missing = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        tx.correct_event(&uid("EV99"), None).expect_err("missing")
    };
    let missing = code_of(missing, Code::UnknownTarget);
    assert_eq!(missing.ids, vec![uid("EV99")]);

    let replacement = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let mut next = purchase(&books, "PS05", "PS06", &books.groceries, MINOR - 100, "USD");
        next.id = Some(uid("EV03"));
        next.effective_date = "2026-01-03".to_string();
        let id = tx
            .correct_event(&original, Some(next))
            .expect("correct")
            .expect("replacement");
        let sealed = tx.commit().expect("commit");
        assert_eq!(sealed.seq, 3);
        let info = kernel.commit_at_seq(3).expect("read").expect("row");
        assert_eq!(info.kind, "correct");
        assert_eq!(info.recorded_at, WHEN);
        assert_eq!(info.expected_revision, 2);
        id
    };
    let reversal = event_field(&kernel, "superseded_by", &original).expect("flag");
    assert_ne!(reversal, replacement);
    assert_eq!(
        event_field(&kernel, "reverses_id", &reversal),
        Some(original.clone())
    );
    assert_eq!(
        event_field(&kernel, "effective_date", &reversal),
        Some("2026-01-02".to_string())
    );
    assert_eq!(
        event_field(&kernel, "effective_date", &replacement),
        Some("2026-01-03".to_string())
    );
    assert_eq!(
        event_field(&kernel, "recorded_at", &reversal),
        Some(WHEN.to_string())
    );
    assert_eq!(
        event_field(&kernel, "recorded_at", &replacement),
        Some(WHEN.to_string())
    );
    assert!(event_field(&kernel, "recipe_instance_id", &reversal).is_none());
    assert!(event_field(&kernel, "superseded_by", &reversal).is_none());
    assert_eq!(register_ids(&kernel), vec![replacement.clone()]);

    let again = {
        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        tx.correct_event(&original, None)
            .expect_err("already superseded")
    };
    let again = code_of(again, Code::ReversalTargetInvalid);
    assert_eq!(again.refs, vec!["ADR 0002".to_string()]);
    assert_eq!(again.ids, vec![original.clone()]);
    let reverse_reversal = {
        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        tx.correct_event(&reversal, None)
            .expect_err("reversal is not a target")
    };
    let reverse_reversal = code_of(reverse_reversal, Code::ReversalTargetInvalid);
    assert_eq!(reverse_reversal.ids, vec![reversal.clone()]);

    let final_id = {
        let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
        let mut next = purchase(&books, "PS07", "PS08", &books.groceries, MINOR - 200, "USD");
        next.id = Some(uid("EV08"));
        next.effective_date = "2026-01-04".to_string();
        let id = tx
            .correct_event(&replacement, Some(next))
            .expect("correct the replacement")
            .expect("final");
        tx.commit().expect("commit");
        id
    };
    let reversal_2 = event_field(&kernel, "superseded_by", &replacement).expect("flag");
    assert_eq!(
        event_field(&kernel, "reverses_id", &reversal_2),
        Some(replacement.clone())
    );
    assert_eq!(
        event_field(&kernel, "effective_date", &reversal_2),
        Some("2026-01-03".to_string())
    );
    assert_ne!(reversal_2, reversal);
    assert_eq!(register_ids(&kernel), vec![final_id.clone()]);
    assert_eq!(
        i64_sql(&kernel, "SELECT count(*) FROM accounting_events"),
        5
    );
    assert_eq!(
        i64_sql(&kernel, "SELECT count(*) FROM doctor_superseded_drift"),
        0
    );
    assert_eq!(
        i64_sql(
            &kernel,
            "SELECT coalesce(sum(CASE side WHEN 'debit' THEN amount_minor ELSE -amount_minor END), 0)
             FROM journal_postings"
        ),
        0
    );
    assert_eq!(
        i64_cell(
            &kernel,
            "SELECT balance_minor FROM account_balances WHERE ledger_account_id = ?1",
            &books.groceries
        ),
        MINOR - 200
    );
    assert_eq!(
        i64_cell(
            &kernel,
            "SELECT balance_minor FROM account_balances WHERE ledger_account_id = ?1",
            &books.card
        ),
        MINOR - 200
    );
    let register_index = index_sql(&kernel, "accounting_events_register");
    assert!(
        register_index.contains("superseded_by IS NULL")
            && register_index.contains("reverses_id IS NULL"),
        "register partial index is missing its predicate"
    );
    let reverses_index = index_sql(&kernel, "accounting_events_reverses");
    assert!(
        reverses_index.contains("UNIQUE") && reverses_index.contains("reverses_id"),
        "reversal partial index is missing"
    );
    assert_eq!(
        exec_code(
            &kernel,
            "UPDATE accounting_events SET superseded_by = ?1 WHERE id = ?2",
            params![reversal, original]
        ),
        Code::SupersedeInvalid
    );
    assert_eq!(
        exec_code(
            &kernel,
            "UPDATE accounting_events SET superseded_by = NULL WHERE id = ?1",
            params![original]
        ),
        Code::SupersedeInvalid
    );
    assert_eq!(kernel.revision().expect("rev"), 4);
    assert_eq!(kernel.commit_count().expect("count"), 4);
}

#[test]
fn recorded_at_and_ids_come_from_the_injected_sources() {
    let tmp = Tmp::new("u18-clock");
    let ticks = Rc::new(Cell::new(0));
    let mut kernel = Kernel::open(
        tmp.db(),
        Box::new(TickClock { n: ticks.clone() }),
        Box::new(SequenceIds::new()),
        "u18",
    )
    .expect("open");
    let books = chart(&mut kernel);
    assert_eq!(ticks.get(), 1);

    let (first, second) = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        assert_eq!(ticks.get(), 2);
        let mut earlier = purchase(&books, "PS01", "PS02", &books.groceries, MINOR, "USD");
        earlier.id = None;
        earlier.postings[0].id = None;
        earlier.postings[1].id = None;
        earlier.description = "synthetic memo".to_string();
        let first = tx.append_event(earlier).expect("allocated");
        let mut later = purchase(&books, "PS03", "PS04", &books.groceries, MINOR, "USD");
        later.id = Some(uid("EV02"));
        later.effective_date = "2026-01-05".to_string();
        let second = tx.append_event(later).expect("supplied");
        assert_eq!(ticks.get(), 2, "append must not read the clock again");
        let sealed = tx.commit().expect("commit");
        assert_eq!(sealed.seq, 2);
        assert_eq!(ticks.get(), 2);
        (first, second)
    };
    assert!(is_ulid(&first));
    assert_ne!(first, uid("EV01"));
    assert_eq!(second, uid("EV02"));
    let recorded = kernel
        .commit_at_seq(2)
        .expect("read")
        .expect("row")
        .recorded_at;
    assert_eq!(recorded, "2026-01-02T03:04:02Z");
    assert_eq!(
        event_field(&kernel, "recorded_at", &first),
        Some(recorded.clone())
    );
    assert_eq!(event_field(&kernel, "recorded_at", &second), Some(recorded));
    assert_eq!(
        event_field(&kernel, "description", &first),
        Some("synthetic memo".to_string())
    );
    let posting_ids: Vec<String> = {
        let mut stmt = kernel
            .connection()
            .prepare("SELECT id FROM journal_postings WHERE event_id = ?1")
            .expect("postings");
        stmt.query_map([&first], |row| row.get(0))
            .expect("rows")
            .map(|row| row.expect("id"))
            .collect()
    };
    assert_eq!(posting_ids.len(), 2);
    assert!(posting_ids.iter().all(|id| is_ulid(id)));
    assert_ne!(posting_ids[0], posting_ids[1]);
    assert_eq!(register_ids(&kernel), {
        let mut ids = vec![first.clone(), second];
        ids.sort();
        ids
    });

    let invalid = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let mut bad = purchase(&books, "PS05", "PS06", &books.groceries, MINOR, "USD");
        bad.id = Some("not-a-ulid".to_string());
        tx.append_event(bad).expect_err("id")
    };
    let invalid = code_of(invalid, Code::InvalidId);
    assert!(
        !invalid.to_string().contains("not-a-ulid"),
        "invalid id was echoed"
    );
    assert_eq!(ticks.get(), 3);
    assert_eq!(kernel.revision().expect("rev"), 2);

    let duplicate = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let mut again = purchase(&books, "PS07", "PS08", &books.groceries, MINOR, "USD");
        again.id = Some(first.clone());
        tx.append_event(again).expect_err("duplicate")
    };
    let duplicate = code_of(duplicate, Code::DuplicateId);
    assert_eq!(duplicate.ids, vec![first]);
    assert_eq!(kernel.commit_count().expect("count"), 2);
}

#[test]
fn description_is_part_of_the_recipe_payload() {
    let tmp = Tmp::new("u18-desc");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut original = recipe_half(&books, "EV20", "PS20", "PS21", MINOR, MINOR);
    original.description = "synthetic memo".to_string();
    let event_id = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let id = tx.append_event(original).expect("half");
        tx.commit().expect("commit");
        id
    };
    let retry = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let mut same = recipe_half(&books, "EV21", "PS22", "PS23", MINOR, MINOR);
        same.description = "synthetic memo".to_string();
        let returned = tx.append_event(same).expect("retry");
        assert_eq!(returned, event_id);
        tx.commit().expect("noop")
    };
    assert!(retry.noop);
    assert_eq!(kernel.revision().expect("rev"), 2);

    let changed = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let mut other = recipe_half(&books, "EV22", "PS24", "PS25", MINOR, MINOR);
        other.description = "other memo".to_string();
        tx.append_event(other).expect_err("description")
    };
    let changed = code_of(changed, Code::IdempotencyConflict);
    assert_eq!(changed.ids, vec![uid("RR01"), event_id.clone()]);
    assert!(
        !changed.to_string().contains("memo"),
        "payload conflict leaked a description"
    );
    assert_eq!(
        event_field(&kernel, "description", &event_id),
        Some("synthetic memo".to_string())
    );
    assert_eq!(kernel.commit_count().expect("count"), 2);
}

fn finding<'a>(report: &'a DoctorReport, check_id: &str) -> &'a Finding {
    report
        .findings
        .iter()
        .find(|finding| finding.check_id == check_id)
        .unwrap_or_else(|| panic!("missing {check_id}"))
}

fn assert_quiet(report: &DoctorReport) {
    let text = format!("{report:?}");
    assert!(!text.contains("1500"), "doctor leaked an amount");
    assert!(!text.contains("Acme"), "doctor leaked a name");
    assert!(!text.contains("synthetic"), "doctor leaked a memo");
}

struct WarningCheck;

impl DoctorCheck for WarningCheck {
    fn id(&self) -> &'static str {
        "example.note"
    }
    fn context(&self) -> &'static str {
        "example"
    }
    fn severity(&self) -> Severity {
        Severity::Warning
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, _: &Connection) -> Result<Vec<Finding>, Error> {
        Ok(vec![Finding {
            check_id: "example.note",
            severity: Severity::Warning,
            code: Code::InvalidShape,
            class: Class::User,
            refs: vec!["example".to_string()],
            ids: Vec::new(),
        }])
    }
}

struct ImportCheck;

impl DoctorCheck for ImportCheck {
    fn id(&self) -> &'static str {
        "example.orphan"
    }
    fn context(&self) -> &'static str {
        "example"
    }
    fn severity(&self) -> Severity {
        Severity::Import
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, _: &Connection) -> Result<Vec<Finding>, Error> {
        Ok(vec![Finding {
            check_id: "example.orphan",
            severity: Severity::Import,
            code: Code::OrphanEvidence,
            class: Class::Import,
            refs: Vec::new(),
            ids: Vec::new(),
        }])
    }
}

struct RegisteredDrift;

impl DoctorCheck for RegisteredDrift {
    fn id(&self) -> &'static str {
        "example.drift"
    }
    fn context(&self) -> &'static str {
        "example"
    }
    fn severity(&self) -> Severity {
        Severity::Bugcheck
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, _: &Connection) -> Result<Vec<Finding>, Error> {
        Ok(vec![Finding {
            check_id: "example.drift",
            severity: Severity::Bugcheck,
            code: Code::DoctorDrift,
            class: Class::Bugcheck,
            refs: vec!["example".to_string()],
            ids: vec![uid("DRF1")],
        }])
    }
}

struct RegistryCheck;

impl DoctorCheck for RegistryCheck {
    fn id(&self) -> &'static str {
        "example.registry"
    }
    fn context(&self) -> &'static str {
        "example"
    }
    fn severity(&self) -> Severity {
        Severity::Bugcheck
    }
    fn scope(&self) -> Scope {
        Scope::Registry
    }
    fn run(&self, _: &Connection) -> Result<Vec<Finding>, Error> {
        panic!("registry checks are not run by the kernel doctor");
    }
}

fn seal_purchase(kernel: &mut Kernel, books: &Books) -> String {
    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    let id = tx
        .append_event(purchase(
            books,
            "PS01",
            "PS02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("event");
    tx.commit().expect("commit");
    id
}

#[test]
fn doctor_is_clean_on_a_sealed_event() {
    let tmp = Tmp::new("doctor-clean");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    seal_purchase(&mut kernel, &books);
    let before = kernel.commit_count().expect("count");
    let report = kernel.doctor(None).expect("doctor");
    assert!(report.findings.is_empty(), "{report:?}");
    assert_eq!(report.exit_status, 0);
    assert!(report.freeze.is_none());
    assert!(report.persist_error.is_none());
    assert_eq!(kernel.commit_count().expect("count"), before);
    assert!(kernel.freeze().expect("read").is_none());
    assert_quiet(&report);
}

#[test]
fn doctor_reports_an_active_freeze_and_does_not_clear_it() {
    let tmp = Tmp::new("doctor-freeze");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    let frozen = kernel
        .record_write_freeze(Some(1), "IntegrityFailed")
        .expect("freeze");
    let before = kernel.kernel_state_count().expect("count");
    let rev = kernel.revision().expect("rev");
    let report = kernel.doctor(None).expect("doctor");
    assert_eq!(report.exit_status, 1);
    assert!(report.freeze.is_none());
    assert!(report.persist_error.is_none());
    let found = finding(&report, CHECK_FREEZE);
    assert_eq!(found.code, Code::WriteFrozen);
    assert_eq!(found.class, Class::Bugcheck);
    assert_eq!(found.severity, Severity::Bugcheck);
    assert_eq!(found.refs, vec!["IntegrityFailed".to_string()]);
    assert!(found.ids.contains(&frozen.row_id));
    assert!(found.ids.contains(&frozen.commit_id));
    assert_eq!(kernel.kernel_state_count().expect("count"), before);
    assert_eq!(kernel.revision().expect("rev"), rev);
    assert!(kernel.freeze().expect("read").expect("row").already_present);
    assert_quiet(&report);
}

#[test]
fn planted_unbalanced_event_is_drift_and_freezes() {
    let tmp = Tmp::new("doctor-unbalanced");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let event_id = seal_purchase(&mut kernel, &books);
    kernel
        .connection()
        .execute_batch("DROP TRIGGER journal_postings_open_commit")
        .expect("drop");
    kernel
        .connection()
        .execute(
            "INSERT INTO journal_postings(
                id, event_id, ledger_account_id, currency, side, amount_minor
             ) VALUES (?1, ?2, ?3, 'USD', 'debit', 1)",
            params![uid("PS99"), event_id, books.groceries],
        )
        .expect("plant");
    let postings = kernel.posting_count().expect("count");
    let rev = kernel.revision().expect("rev");
    let report = kernel.doctor(Some(rev)).expect("doctor");
    assert_eq!(report.exit_status, 1);
    let found = finding(&report, CHECK_UNBALANCED);
    assert_eq!(found.code, Code::DoctorDrift);
    assert_eq!(found.refs, vec!["INV-001".to_string()]);
    assert_eq!(found.ids, vec![event_id.clone()]);
    assert!(report.findings.iter().all(|f| f.check_id != CHECK_UNSEALED));
    assert!(report
        .findings
        .iter()
        .all(|f| f.check_id != CHECK_SUPERSEDED_DRIFT));
    let freeze = report.freeze.as_ref().expect("persisted");
    assert!(!freeze.already_present);
    assert_eq!(freeze.code, "DoctorDrift");
    assert_eq!(freeze.seq, rev + 1);
    assert!(report.persist_error.is_none());
    assert_eq!(kernel.posting_count().expect("count"), postings);
    assert_eq!(event_field(&kernel, "superseded_by", &event_id), None);

    let again = kernel.doctor(None).expect("again");
    assert_eq!(again.exit_status, 1);
    assert!(again.freeze.is_none());
    assert!(again.persist_error.is_none());
    assert_eq!(finding(&again, CHECK_UNBALANCED).ids, vec![event_id]);
    let frozen = finding(&again, CHECK_FREEZE);
    assert_eq!(frozen.refs, vec!["DoctorDrift".to_string()]);
    assert_eq!(kernel.kernel_state_count().expect("count"), 1);
    assert_quiet(&again);
}

#[test]
fn planted_superseded_drift_is_not_repaired() {
    let tmp = Tmp::new("doctor-supersede");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let rev = kernel.revision().expect("rev");
    let (first, second) = {
        let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
        let first = tx
            .append_event(purchase(
                &books,
                "PS01",
                "PS02",
                &books.groceries,
                MINOR,
                "USD",
            ))
            .expect("first");
        let mut other = purchase(&books, "PS03", "PS04", &books.groceries, MINOR, "USD");
        other.id = Some(uid("EV02"));
        let second = tx.append_event(other).expect("second");
        tx.commit().expect("commit");
        (first, second)
    };
    kernel
        .connection()
        .execute_batch("DROP TRIGGER accounting_events_only_supersede")
        .expect("drop");
    kernel
        .connection()
        .execute(
            "UPDATE accounting_events SET superseded_by = ?1 WHERE id = ?2",
            params![second, first],
        )
        .expect("plant");
    let rev = kernel.revision().expect("rev");
    let report = kernel.doctor(Some(0)).expect("doctor");
    assert_eq!(report.exit_status, 1);
    let found = finding(&report, CHECK_SUPERSEDED_DRIFT);
    assert_eq!(found.code, Code::DoctorDrift);
    assert_eq!(found.refs, vec!["ADR 0002".to_string()]);
    assert_eq!(found.ids, vec![first.clone()]);
    assert_eq!(
        report.persist_error.as_ref().expect("stale").code,
        Code::StaleRevision
    );
    assert!(report.freeze.is_none());
    assert_eq!(kernel.kernel_state_count().expect("count"), 0);
    assert_eq!(kernel.revision().expect("rev"), rev);
    assert_eq!(
        event_field(&kernel, "superseded_by", &first).as_deref(),
        Some(second.as_str())
    );

    let missing = kernel.doctor(None).expect("missing");
    assert_eq!(missing.exit_status, 1);
    assert_eq!(
        missing.persist_error.as_ref().expect("missing").code,
        Code::MissingExpectedRevision
    );
    assert_eq!(kernel.kernel_state_count().expect("count"), 0);
    assert_quiet(&missing);
}

#[test]
fn planted_unsealed_kernel_row_is_detected_and_context_rows_are_not() {
    let tmp = Tmp::new("doctor-unsealed");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    let event_id = uid("EV99");
    let missing_commit = uid("C999");
    let deletion_id = uid("ED01");
    let deletion_commit = uid("C998");
    let sha = "ab".repeat(32);
    kernel
        .connection()
        .execute_batch("PRAGMA foreign_keys = OFF")
        .expect("fk off");
    kernel
        .connection()
        .execute(
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-01-02', ?3)",
            params![event_id, missing_commit, WHEN],
        )
        .expect("event");
    kernel
        .connection()
        .execute(
            "INSERT INTO evidence_objects(sha256, size_bytes, recorded_at) VALUES (?1, 0, ?2)",
            params![sha, WHEN],
        )
        .expect("object");
    kernel
        .connection()
        .execute(
            "INSERT INTO evidence_deletions(id, sha256, reason, commit_id, recorded_at)
             VALUES (?1, ?2, 'planted', ?3, ?4)",
            params![deletion_id, sha, deletion_commit, WHEN],
        )
        .expect("deletion");
    kernel
        .connection()
        .execute_batch("PRAGMA foreign_keys = ON")
        .expect("fk on");

    let rev = kernel.revision().expect("rev");
    let report = kernel.doctor(Some(rev)).expect("doctor");
    assert_eq!(report.exit_status, 1);
    let unsealed = finding(&report, CHECK_UNSEALED);
    assert_eq!(unsealed.code, Code::UnsealedRows);
    assert_eq!(unsealed.refs, vec!["PR-19".to_string()]);
    assert!(unsealed.ids.contains(&event_id));
    assert!(unsealed.ids.contains(&missing_commit));
    assert!(!unsealed.ids.contains(&deletion_id));
    assert!(!unsealed.ids.contains(&deletion_commit));
    let fk = finding(&report, CHECK_FOREIGN_KEYS);
    assert_eq!(fk.code, Code::ForeignKeyCheckFailed);
    assert!(fk.ids.contains(&event_id));
    assert!(fk.ids.contains(&deletion_id));
    assert_eq!(
        report.freeze.as_ref().expect("persisted").code,
        "ForeignKeyCheckFailed"
    );
    assert_eq!(kernel.posting_count().expect("count"), 0);
    assert_quiet(&report);
}

#[test]
fn planted_foreign_key_is_detected() {
    let tmp = Tmp::new("doctor-fk");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    let ghost = uid("GHST");
    kernel
        .connection()
        .execute_batch("PRAGMA foreign_keys = OFF")
        .expect("fk off");
    kernel
        .connection()
        .execute(
            "INSERT INTO party_aliases(party_id, alias) VALUES (?1, 'synthetic alias')",
            params![ghost],
        )
        .expect("plant");
    kernel
        .connection()
        .execute_batch("PRAGMA foreign_keys = ON")
        .expect("fk on");
    let rev = kernel.revision().expect("rev");
    let report = kernel.doctor(Some(rev)).expect("doctor");
    assert_eq!(report.exit_status, 1);
    let fk = finding(&report, CHECK_FOREIGN_KEYS);
    assert_eq!(fk.ids, vec![ghost]);
    assert!(report.findings.iter().all(|f| f.check_id != CHECK_UNSEALED));
    assert!(report
        .findings
        .iter()
        .all(|f| f.check_id != CHECK_UNBALANCED));
    assert_eq!(
        report.freeze.as_ref().expect("freeze").code,
        "ForeignKeyCheckFailed"
    );
    assert_quiet(&report);
}

#[test]
fn planted_integrity_failure_is_detected() {
    let tmp = Tmp::new("doctor-integrity");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    kernel
        .connection()
        .execute_batch("PRAGMA writable_schema = ON")
        .expect("schema");
    kernel
        .connection()
        .execute(
            "UPDATE sqlite_schema SET rootpage = 99 WHERE type = 'table' AND name = 'parties'",
            [],
        )
        .expect("plant");
    kernel
        .connection()
        .execute_batch("PRAGMA writable_schema = RESET")
        .expect("reset");
    let rev = kernel.revision().expect("rev");
    let report = kernel.doctor(Some(rev)).expect("doctor");
    assert_eq!(report.exit_status, 1);
    let found = finding(&report, CHECK_INTEGRITY);
    assert_eq!(found.code, Code::IntegrityFailed);
    assert!(found.ids.is_empty());
    assert_eq!(
        report.freeze.as_ref().expect("freeze").code,
        "IntegrityFailed"
    );
    assert_quiet(&report);
}

#[test]
fn doctor_on_a_read_only_handle_returns_findings_without_a_freeze() {
    let tmp = Tmp::new("doctor-ro");
    let mut kernel = Kernel::open_observing_disabled_foreign_keys(
        tmp.db(),
        clock(),
        Box::new(SequenceIds::new()),
        "u17",
    )
    .expect("open");
    let event_id = uid("EV99");
    kernel
        .connection()
        .execute(
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-01-02', ?3)",
            params![event_id, uid("C999"), WHEN],
        )
        .expect("plant");
    let report = kernel.doctor(Some(0)).expect("doctor");
    assert_eq!(report.exit_status, 1);
    assert!(finding(&report, CHECK_UNSEALED).ids.contains(&event_id));
    assert!(report.freeze.is_none());
    assert_eq!(
        report.persist_error.as_ref().expect("fk").code,
        Code::ForeignKeysDisabled
    );
    assert_eq!(kernel.kernel_state_count().expect("count"), 0);
    assert_quiet(&report);
}

#[test]
fn a_context_can_register_checks_and_warnings_do_not_fail() {
    let tmp = Tmp::new("doctor-register");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    kernel.register_doctor_check(Box::new(WarningCheck));
    kernel.register_doctor_check(Box::new(RegistryCheck));
    let report = kernel.doctor(None).expect("doctor");
    assert_eq!(report.exit_status, 0);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].check_id, "example.note");
    assert_eq!(report.findings[0].severity, Severity::Warning);
    assert!(report.freeze.is_none());
    assert_eq!(kernel.commit_count().expect("count"), 1);

    kernel.register_doctor_check(Box::new(ImportCheck));
    let imported = kernel.doctor(None).expect("import");
    assert_eq!(imported.exit_status, 1);
    assert!(imported
        .findings
        .iter()
        .any(|f| f.code == Code::OrphanEvidence && f.severity == Severity::Import));
    assert!(imported.freeze.is_none());
    assert!(imported.persist_error.is_none());
    assert_eq!(kernel.kernel_state_count().expect("count"), 0);
    assert_eq!(kernel.commit_count().expect("count"), 1);

    kernel.register_doctor_check(Box::new(RegisteredDrift));
    let rev = kernel.revision().expect("rev");
    let drifted = kernel.doctor(Some(rev)).expect("drift");
    assert_eq!(drifted.exit_status, 1);
    let extra = finding(&drifted, "example.drift");
    assert_eq!(extra.code, Code::DoctorDrift);
    assert_eq!(extra.ids, vec![uid("DRF1")]);
    assert_eq!(drifted.freeze.as_ref().expect("freeze").code, "DoctorDrift");
    assert_quiet(&drifted);
}

#[test]
fn empty_database_doctor_exits_zero() {
    let tmp = Tmp::new("doctor-empty");
    let mut kernel = open_at(&tmp.db());
    let report = kernel.doctor(None).expect("doctor");
    assert_eq!(report.exit_status, 0);
    assert!(report.findings.is_empty());
    assert_eq!(kernel.commit_count().expect("count"), 0);
}

#[derive(Clone)]
enum ProbeAction {
    Record,
    InsertFeed,
    FailStage(Code),
    FailValidate(Code),
    WriteParties,
    UpdateFeed,
    InsertOnValidate,
    NoteSubject,
}

struct Probe {
    id: &'static str,
    tables: &'static [&'static str],
    codes: &'static [Code],
    action: ProbeAction,
    log: Arc<Mutex<Vec<String>>>,
}

impl Probe {
    fn new(id: &'static str, action: ProbeAction) -> Self {
        let codes: &'static [Code] = match action {
            ProbeAction::FailStage(Code::ImportConflict)
            | ProbeAction::FailValidate(Code::ImportConflict) => &[Code::ImportConflict],
            _ => &[],
        };
        Self {
            id,
            tables: &["feeds"],
            codes,
            action,
            log: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn boxed(self) -> Box<dyn ContextParticipant> {
        Box::new(self)
    }
}

impl ContextParticipant for Probe {
    fn id(&self) -> &str {
        self.id
    }
    fn owned_tables(&self) -> &'static [&'static str] {
        self.tables
    }
    fn declared_codes(&self) -> &'static [Code] {
        self.codes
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
        let op = match staged.op {
            StageOp::Append => "append",
            StageOp::Correct => "correct",
        };
        let hint = payload
            .and_then(|item| item.downcast_ref::<String>())
            .cloned()
            .unwrap_or_default();
        self.log.lock().expect("log").push(format!(
            "{}:{op}:{}:{}:{}:{hint}",
            self.id,
            staged.event_id,
            staged.line_ids.join(","),
            staged.target_event_id.as_deref().unwrap_or("")
        ));
        match self.action {
            ProbeAction::FailStage(code) => Err(Error::new(code, &[], vec![])),
            ProbeAction::WriteParties => {
                tx.execute(
                    "INSERT INTO parties(id, name, label, created_at) VALUES (?1, 'Nope', 'person', ?2)",
                    params![uid("NP01"), staged.recorded_at],
                )?;
                Ok(StageOutcome::empty())
            }
            ProbeAction::UpdateFeed => {
                tx.execute("UPDATE feeds SET name = 'changed'", [])?;
                Ok(StageOutcome::empty())
            }
            ProbeAction::InsertFeed | ProbeAction::InsertOnValidate => {
                let id = uid("FEED");
                tx.insert_row(
                    "feeds",
                    &id,
                    "INSERT INTO feeds(id, kind, name) VALUES (?1, 'manual', ?2)",
                    params![id, "Synthetic feed"],
                )?;
                Ok(StageOutcome {
                    rows_staged: 1,
                    subjects: Vec::new(),
                })
            }
            ProbeAction::NoteSubject => Ok(StageOutcome {
                rows_staged: 0,
                subjects: vec![Subject::Observation {
                    feed_id: uid("FEED"),
                    external_id: "ext-1".to_string(),
                    commit_id: uid("CMT1"),
                    seq: 2,
                }],
            }),
            ProbeAction::Record | ProbeAction::FailValidate(_) => Ok(StageOutcome::empty()),
        }
    }
    fn validate(&self, tx: &ContextTx<'_>, set: &CommitStagedSet) -> Result<(), Error> {
        self.log.lock().expect("log").push(format!(
            "{}:validate:{}:{}",
            self.id,
            set.events.len(),
            set.own_rows.len()
        ));
        match self.action {
            ProbeAction::FailValidate(code) if !set.events.is_empty() => {
                Err(Error::new(code, &[], vec![]))
            }
            ProbeAction::InsertOnValidate if !set.events.is_empty() => {
                let id = uid("FED2");
                tx.execute(
                    "INSERT INTO feeds(id, kind, name) VALUES (?1, 'manual', ?2)",
                    params![id, "Second feed"],
                )?;
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn open_probe(path: &Path, probe: Probe) -> Kernel {
    Kernel::open_with(
        path,
        clock(),
        Box::new(SequenceIds::new()),
        "u22",
        vec![probe.boxed()],
    )
    .expect("open")
}

fn count_table(kernel: &Kernel, table: &str) -> i64 {
    kernel
        .connection()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count")
}

#[test]
fn participant_link_commits_with_the_event() {
    let tmp = Tmp::new("hook-ok");
    let probe = Probe::new("feeds", ProbeAction::InsertFeed);
    let log = Arc::clone(&probe.log);
    let mut kernel = open_probe(&tmp.db(), probe);
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let mut payloads = ParticipantPayloads::new();
    payloads.insert("feeds", ParticipantPayload::new("hint".to_string()));
    let event_id = tx
        .append_event_with(
            purchase(&books, "PS01", "PS02", &books.groceries, MINOR, "USD"),
            payloads,
        )
        .expect("event");
    let sealed = tx.commit().expect("commit");
    assert!(!sealed.noop);
    assert_eq!(sealed.seq, 2);
    assert_eq!(
        kernel.commit_at_seq(2).expect("row").expect("info").kind,
        "interpret"
    );
    assert_eq!(count_table(&kernel, "accounting_events"), 1);
    assert_eq!(count_table(&kernel, "feeds"), 1);
    let entries = log.lock().expect("log").clone();
    let staged = entries
        .iter()
        .find(|line| line.contains(":append:"))
        .expect("stage");
    assert!(staged.contains(&event_id));
    assert!(staged.contains(&uid("PS01")));
    assert!(staged.contains(&uid("PS02")));
    assert!(staged.contains("hint"));
    assert!(entries.iter().any(|line| line.contains(":validate:")));
}

#[test]
fn stage_or_validate_error_rolls_back_the_event_and_the_link() {
    let tmp = Tmp::new("hook-stage");
    let mut kernel = open_probe(
        &tmp.db(),
        Probe::new("feeds", ProbeAction::FailStage(Code::ImportConflict)),
    );
    let books = chart(&mut kernel);
    let err = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        tx.append_event(purchase(
            &books,
            "PS01",
            "PS02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect_err("stage")
    };
    let err = code_of(err, Code::ImportConflict);
    assert!(err.refs.iter().any(|r| r == "ADR 0011"));
    assert_eq!(err.class, Class::Import);
    assert_eq!(count_table(&kernel, "accounting_events"), 0);
    assert_eq!(count_table(&kernel, "feeds"), 0);
    assert!(kernel.freeze().expect("freeze").is_none());
    assert_eq!(kernel.revision().expect("rev"), 1);

    let tmp = Tmp::new("hook-validate");
    let mut kernel = open_probe(
        &tmp.db(),
        Probe::new("feeds", ProbeAction::FailValidate(Code::ImportConflict)),
    );
    let books = chart(&mut kernel);
    let err = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        tx.append_event(purchase(
            &books,
            "PS01",
            "PS02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("staged");
        tx.commit().expect_err("validate")
    };
    let err = code_of(err, Code::ImportConflict);
    assert!(err.refs.iter().any(|r| r == "ADR 0011"));
    assert_eq!(count_table(&kernel, "accounting_events"), 0);
    assert_eq!(count_table(&kernel, "feeds"), 0);
    assert!(kernel.freeze().expect("freeze").is_none());
}

#[test]
fn undeclared_participant_code_is_unmapped_and_authorizer_denies_kernel_writes() {
    let tmp = Tmp::new("hook-undeclared");
    let mut kernel = open_probe(
        &tmp.db(),
        Probe::new("feeds", ProbeAction::FailStage(Code::RefundCapExceeded)),
    );
    let books = chart(&mut kernel);
    let err = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        tx.append_event(purchase(
            &books,
            "PS01",
            "PS02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect_err("code")
    };
    let err = code_of(err, Code::UnmappedStorageError);
    assert_eq!(err.refs, vec!["ADR 0011".to_string()]);
    assert_eq!(count_table(&kernel, "accounting_events"), 0);
    assert!(kernel.freeze().expect("freeze").is_some());

    let tmp = Tmp::new("hook-auth");
    let mut kernel = open_probe(&tmp.db(), Probe::new("feeds", ProbeAction::WriteParties));
    let books = chart(&mut kernel);
    let err = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        tx.append_event(purchase(
            &books,
            "PS01",
            "PS02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect_err("parties")
    };
    let err = code_of(err, Code::UnmappedStorageError);
    assert_eq!(err.refs, vec!["ADR 0011".to_string()]);
    assert_eq!(count_table(&kernel, "accounting_events"), 0);
    assert_eq!(count_table(&kernel, "parties"), 1);

    let tmp = Tmp::new("hook-update");
    let mut kernel = open_probe(&tmp.db(), Probe::new("feeds", ProbeAction::UpdateFeed));
    let books = chart(&mut kernel);
    let err = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        tx.append_event(purchase(
            &books,
            "PS01",
            "PS02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect_err("update")
    };
    assert_eq!(err.code, Code::UnmappedStorageError);
    assert_eq!(count_table(&kernel, "accounting_events"), 0);

    let tmp = Tmp::new("hook-ro");
    let mut kernel = open_probe(
        &tmp.db(),
        Probe::new("feeds", ProbeAction::InsertOnValidate),
    );
    let books = chart(&mut kernel);
    let err = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        tx.append_event(purchase(
            &books,
            "PS01",
            "PS02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("event");
        tx.commit().expect_err("validate insert")
    };
    assert_eq!(err.code, Code::UnmappedStorageError);
    assert_eq!(count_table(&kernel, "accounting_events"), 0);
    assert_eq!(count_table(&kernel, "feeds"), 0);
}

#[test]
fn correct_stages_participants_once_after_the_replacement() {
    let tmp = Tmp::new("hook-correct");
    let probe = Probe::new("feeds", ProbeAction::Record);
    let log = Arc::clone(&probe.log);
    let mut kernel = open_probe(&tmp.db(), probe);
    let books = chart(&mut kernel);
    let original = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let id = tx
            .append_event(purchase(
                &books,
                "PS01",
                "PS02",
                &books.groceries,
                MINOR,
                "USD",
            ))
            .expect("event");
        tx.commit().expect("commit");
        id
    };
    log.lock().expect("log").clear();
    let replacement_id = {
        let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
        let id = tx
            .correct_event(
                &original,
                Some(event(
                    "EV02",
                    vec![
                        posting("PS03", &books.groceries, Side::Debit, MINOR, "USD"),
                        posting("PS04", &books.card, Side::Credit, MINOR, "USD"),
                    ],
                )),
            )
            .expect("correct")
            .expect("replacement");
        tx.commit().expect("commit");
        id
    };
    let entries = log.lock().expect("log").clone();
    let staged: Vec<_> = entries
        .iter()
        .filter(|line| line.contains(":correct:"))
        .collect();
    assert_eq!(staged.len(), 1);
    assert!(staged[0].contains(&replacement_id));
    assert!(staged[0].contains(&uid("PS03")));
    assert!(staged[0].contains(&original));
    assert!(entries.iter().any(|line| line.contains(":validate:")));
}

#[test]
fn identical_retry_is_a_noop_only_when_participants_stage_nothing() {
    let tmp = Tmp::new("hook-noop");
    let mut kernel = open_probe(&tmp.db(), Probe::new("feeds", ProbeAction::NoteSubject));
    let books = chart(&mut kernel);
    let first = {
        let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
        let id = tx
            .append_event(recipe_half(&books, "EV20", "PS20", "PS21", MINOR, MINOR))
            .expect("event");
        let sealed = tx.commit().expect("commit");
        assert!(!sealed.noop);
        id
    };
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let again = tx
        .append_event(recipe_half(&books, "EV20", "PS20", "PS21", MINOR, MINOR))
        .expect("retry");
    assert_eq!(again, first);
    let sealed = tx.commit().expect("noop");
    assert!(sealed.noop);
    assert_eq!(sealed.seq, 2);
    assert!(sealed.commit_id.is_none());
    assert!(sealed
        .subjects
        .iter()
        .any(|subject| matches!(subject, Subject::RecipeInstance { .. })));
    assert!(sealed
        .subjects
        .iter()
        .any(|subject| matches!(subject, Subject::Observation { seq: 2, .. })));
    assert_eq!(kernel.commit_count().expect("count"), 2);
}

#[test]
fn context_operation_writes_in_the_open_transaction() {
    let tmp = Tmp::new("hook-direct");
    let mut kernel = open_probe(&tmp.db(), Probe::new("feeds", ProbeAction::Record));
    let _books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    tx.note_subject(Subject::Observation {
        feed_id: uid("FEED"),
        external_id: "ext-direct".to_string(),
        commit_id: uid("CMT1"),
        seq: 1,
    })
    .expect("subject");
    let noop = tx.commit().expect("noop");
    assert!(noop.noop);
    assert!(matches!(
        noop.subjects.as_slice(),
        [Subject::Observation { seq: 1, .. }]
    ));

    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    tx.with_participant("feeds", true, |ctx| {
        let id = uid("FD01");
        ctx.insert_row(
            "feeds",
            &id,
            "INSERT INTO feeds(id, kind, name) VALUES (?1, 'manual', ?2)",
            params![id, "Direct feed"],
        )?;
        Ok(())
    })
    .expect("insert");
    let sealed = tx.commit().expect("commit");
    assert!(!sealed.noop);
    assert_eq!(
        kernel
            .commit_at_seq(sealed.seq)
            .expect("row")
            .expect("info")
            .kind,
        "import"
    );
    assert_eq!(count_table(&kernel, "feeds"), 1);
}

#[test]
fn participants_run_in_registration_order_and_open_rejects_duplicates() {
    let tmp = Tmp::new("hook-order");
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut kernel = Kernel::open_with(
        tmp.db(),
        clock(),
        Box::new(SequenceIds::new()),
        "u22",
        vec![
            Box::new(Probe {
                id: "alpha",
                tables: &["feeds"],
                codes: &[],
                action: ProbeAction::Record,
                log: Arc::clone(&log),
            }),
            Box::new(Probe {
                id: "beta",
                tables: &["tags"],
                codes: &[],
                action: ProbeAction::Record,
                log: Arc::clone(&log),
            }),
        ],
    )
    .expect("open");
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    tx.append_event(purchase(
        &books,
        "PS01",
        "PS02",
        &books.groceries,
        MINOR,
        "USD",
    ))
    .expect("event");
    tx.commit().expect("commit");
    let entries = log.lock().expect("log").clone();
    let staged: Vec<_> = entries
        .iter()
        .filter(|line| line.contains(":append:"))
        .collect();
    assert_eq!(staged.len(), 2);
    assert!(staged[0].starts_with("alpha:"));
    assert!(staged[1].starts_with("beta:"));

    let dup = Kernel::open_with(
        tmp.db(),
        clock(),
        Box::new(SequenceIds::new()),
        "u22",
        vec![
            Probe::new("feeds", ProbeAction::Record).boxed(),
            Probe::new("feeds", ProbeAction::Record).boxed(),
        ],
    )
    .expect_err("dup");
    assert_eq!(dup.code, Code::InvalidShape);
    assert!(dup.refs.iter().any(|r| r == "ADR 0011"));

    let overlap = Kernel::open_with(
        tmp.db(),
        clock(),
        Box::new(SequenceIds::new()),
        "u22",
        vec![
            Probe::new("one", ProbeAction::Record).boxed(),
            Probe::new("two", ProbeAction::Record).boxed(),
        ],
    )
    .expect_err("overlap");
    assert_eq!(overlap.code, Code::InvalidShape);
}

fn user_code(err: Error, code: Code) -> Error {
    let err = code_of(err, code);
    assert_eq!(err.class, Class::User, "{err}");
    assert_ne!(err.code, Code::ValidatorMissed);
    err
}

fn group_state(kernel: &Kernel, group_id: &str) -> String {
    kernel
        .connection()
        .query_row(
            "SELECT state FROM settlement_group_current WHERE group_id = ?1",
            [group_id],
            |row| row.get(0),
        )
        .expect("group state")
}

fn last_commit_kind(kernel: &Kernel) -> String {
    kernel
        .connection()
        .query_row(
            "SELECT kind FROM commits ORDER BY seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("kind")
}

fn event_lines(conn: &Connection, event_id: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT id FROM journal_postings WHERE event_id = ?1 ORDER BY rowid")
        .expect("lines");
    stmt.query_map([event_id], |row| row.get(0))
        .expect("map")
        .map(|row| row.expect("id"))
        .collect()
}

fn open_import(path: &Path) -> Kernel {
    let import = ObservationImport::new(path.with_file_name("evidence"));
    Kernel::open_with(
        path,
        clock(),
        Box::new(SequenceIds::new()),
        "u19",
        vec![import.participant()],
    )
    .expect("open")
}

fn sample_row(fin: &str, id: &str) -> ObservationInput {
    ObservationInput {
        id: Some(uid(id)),
        external_id: format!("row-{id}"),
        financial_account_id: fin.to_string(),
        cross_check_account_id: None,
        occurred_date: "2026-01-02".to_string(),
        posted_date: None,
        direction: "outflow".to_string(),
        amount_minor: MINOR,
        currency: "USD".to_string(),
        description: String::new(),
        row_hash: "ab".repeat(32),
        payload_json: r#"{"source":"synthetic"}"#.to_string(),
        corroborates_id: None,
    }
}

type SeenMonths = Vec<(String, Vec<String>)>;

struct CloseProbe {
    seen: Arc<Mutex<SeenMonths>>,
    through: &'static str,
}

impl ClosedMonthCheck for CloseProbe {
    fn is_violated(&self, earliest: &str, accounts: &[String]) -> bool {
        self.seen
            .lock()
            .expect("seen")
            .push((earliest.to_string(), accounts.to_vec()));
        earliest <= self.through
    }
}

struct RawPair<'a> {
    event_id: &'a str,
    recorded_at: &'a str,
    debit_account: &'a str,
    debit_id: &'a str,
    debit_amount: i64,
    credit_account: &'a str,
    credit_id: &'a str,
    credit_amount: i64,
}

fn insert_raw_pair(tx: &Transaction<'_>, pair: RawPair<'_>) {
    let commit_id = tx.open_commit_id().to_string();
    tx.db()
        .execute(
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-01-02', ?3)",
            params![pair.event_id, commit_id, pair.recorded_at],
        )
        .expect("raw event");
    for (id, account, side, amount) in [
        (
            pair.debit_id,
            pair.debit_account,
            "debit",
            pair.debit_amount,
        ),
        (
            pair.credit_id,
            pair.credit_account,
            "credit",
            pair.credit_amount,
        ),
    ] {
        tx.db()
            .execute(
                "INSERT INTO journal_postings(
                    id, event_id, ledger_account_id, currency, side, amount_minor
                 ) VALUES (?1, ?2, ?3, 'USD', ?4, ?5)",
                params![id, pair.event_id, account, side, amount],
            )
            .expect("raw posting");
    }
}

#[test]
fn u19_caller_revision_is_not_reread() {
    let tmp = Tmp::new("u19-rev");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let steps = [
        (1, "EV02", "P210", "P211"),
        (2, "EV03", "P220", "P221"),
        (3, "EV04", "P230", "P231"),
    ];
    for (expected, event_id, debit, credit) in steps {
        let mut tx = kernel.begin_transaction(Some(expected)).expect("begin");
        let mut row = purchase(&books, debit, credit, &books.groceries, MINOR, "USD");
        row.id = Some(uid(event_id));
        tx.append_event(row).expect("event");
        let sealed = tx.commit().expect("commit");
        assert_eq!(sealed.seq, expected + 1);
    }
    assert_eq!(kernel.revision().expect("rev"), 4);
    let before = kernel.commit_count().expect("count");
    let stale = user_code(
        kernel.begin_transaction(Some(3)).expect_err("stale"),
        Code::StaleRevision,
    );
    assert!(stale.refs.iter().any(|r| r == "AT-032"));
    assert_eq!(kernel.commit_count().expect("count"), before);
    assert_eq!(count_table(&kernel, "accounting_events"), 3);

    let mut tx = kernel.begin_transaction(Some(4)).expect("begin");
    let mut row = purchase(&books, "P240", "P241", &books.groceries, MINOR, "USD");
    row.id = Some(uid("EV05"));
    tx.append_event(row).expect("event");
    let sealed = tx.commit().expect("commit");
    assert_eq!(sealed.seq, 5);
    let (expected, seq): (i64, i64) = kernel
        .connection()
        .query_row(
            "SELECT expected_revision, seq FROM commits WHERE seq = 5",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("stored");
    assert_eq!(expected, 4);
    assert_eq!(seq, 5);
}

#[test]
fn u19_validator_rejects_unbalanced_before_the_seal() {
    let tmp = Tmp::new("u19-unbal");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let rev = kernel.revision().expect("rev");
    let events = count_table(&kernel, "accounting_events");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    let recorded_at = tx.open_recorded_at().to_string();
    insert_raw_pair(
        &tx,
        RawPair {
            event_id: &uid("EV91"),
            recorded_at: &recorded_at,
            debit_account: &books.groceries,
            debit_id: &uid("DB01"),
            debit_amount: 1000,
            credit_account: &books.card,
            credit_id: &uid("CB01"),
            credit_amount: 500,
        },
    );
    tx.testing_note_row();
    let err = user_code(tx.commit().expect_err("unbalanced"), Code::Unbalanced);
    assert!(err.refs.iter().any(|r| r == "INV-001"));
    assert_eq!(kernel.revision().expect("rev"), rev);
    assert_eq!(count_table(&kernel, "accounting_events"), events);
    kernel.begin_transaction(Some(rev)).expect("not frozen");
}

#[test]
fn at013_unbalanced_append_rolls_back_the_transaction() {
    let tmp = Tmp::new("at013");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let rev = kernel.revision().expect("rev");
    let parties = count_table(&kernel, "parties");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    tx.create_party(party(&uid("VND1"), "Example Vendor", PartyLabel::Vendor))
        .expect("party");
    let mut bad = purchase(&books, "P013", "P014", &books.groceries, MINOR, "USD");
    bad.id = Some(uid("EV13"));
    bad.postings[1].amount_minor = MINOR - 100;
    let err = user_code(
        tx.append_event(bad).expect_err("unbalanced"),
        Code::Unbalanced,
    );
    drop(tx);
    assert!(err.refs.iter().any(|r| r == "INV-001"));
    assert_eq!(count_table(&kernel, "parties"), parties);
    assert_eq!(kernel.revision().expect("rev"), rev);
    assert_eq!(count_table(&kernel, "accounting_events"), 0);
}

#[test]
fn u19_validator_rejects_a_stale_revision_inside_the_commit() {
    let tmp = Tmp::new("u19-drift");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    let rev = kernel.revision().expect("rev");
    let before = kernel.commit_count().expect("count");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    tx.db()
        .execute(
            "INSERT INTO commits(id, expected_revision, seq, kind, actor, recorded_at)
             VALUES (?1, ?2, ?3, 'setup', 'u19', ?4)",
            params![uid("CMT1"), rev, rev + 1, WHEN],
        )
        .expect("drift");
    tx.testing_note_row();
    let err = user_code(tx.commit().expect_err("stale"), Code::StaleRevision);
    assert!(err.refs.iter().any(|r| r == "AT-032"));
    assert_eq!(kernel.commit_count().expect("count"), before);
}

#[test]
fn u19_recorded_at_is_the_commit_timestamp() {
    let tmp = Tmp::new("u19-stamp");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    insert_raw_pair(
        &tx,
        RawPair {
            event_id: &uid("EVTM"),
            recorded_at: "2026-01-03T00:00:00Z",
            debit_account: &books.groceries,
            debit_id: &uid("DTM1"),
            debit_amount: 1000,
            credit_account: &books.card,
            credit_id: &uid("CTM1"),
            credit_amount: 1000,
        },
    );
    tx.testing_note_row();
    user_code(tx.commit().expect_err("stamp"), Code::RecordedAtMismatch);
    assert_eq!(kernel.revision().expect("rev"), rev);
}

#[test]
fn u19_validator_rejects_a_recipe_half_without_expectations() {
    let tmp = Tmp::new("u19-half");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    let commit_id = tx.open_commit_id().to_string();
    let recorded_at = tx.open_recorded_at().to_string();
    let event_id = uid("EVHF");
    tx.db()
        .execute(
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at,
                recipe_instance_id, counterpart_entity_id
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-01-02', ?3, ?4, ?5)",
            params![event_id, commit_id, recorded_at, uid("RR19"), uid("XENT")],
        )
        .expect("half");
    tx.db()
        .execute(
            "INSERT INTO journal_postings(
                id, event_id, ledger_account_id, currency, side, amount_minor
             ) VALUES (?1, ?2, ?3, 'USD', 'debit', 1000)",
            params![uid("DH01"), event_id, books.groceries],
        )
        .expect("debit");
    tx.db()
        .execute(
            "INSERT INTO journal_postings(
                id, event_id, ledger_account_id, currency, side, amount_minor
             ) VALUES (?1, ?2, ?3, 'USD', 'credit', 1000)",
            params![uid("CH01"), event_id, books.card],
        )
        .expect("credit");
    tx.testing_note_row();
    let err = user_code(tx.commit().expect_err("half"), Code::InvalidShape);
    assert_eq!(err.token, Some("counterpart_expectations"));
    assert_eq!(kernel.revision().expect("rev"), rev);
}

#[test]
fn u19_validator_rejects_a_reversal_without_the_supersede_flag() {
    let tmp = Tmp::new("u19-flag");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let target = tx
        .append_event(purchase(
            &books,
            "PT01",
            "PT02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("target");
    tx.commit().expect("commit");
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let commit_id = tx.open_commit_id().to_string();
    let recorded_at = tx.open_recorded_at().to_string();
    let reversal = uid("EVRV");
    tx.db()
        .execute(
            "INSERT INTO accounting_events(
                id, commit_id, recipe_id, recipe_version, effective_date, recorded_at, reverses_id
             ) VALUES (?1, ?2, 'u17_probe', '1', '2026-01-02', ?3, ?4)",
            params![reversal, commit_id, recorded_at, target],
        )
        .expect("reversal");
    tx.db()
        .execute(
            "INSERT INTO journal_postings(
                id, event_id, ledger_account_id, currency, side, amount_minor
             ) VALUES (?1, ?2, ?3, 'USD', 'credit', ?4)",
            params![uid("RV01"), reversal, books.groceries, MINOR],
        )
        .expect("credit");
    tx.db()
        .execute(
            "INSERT INTO journal_postings(
                id, event_id, ledger_account_id, currency, side, amount_minor
             ) VALUES (?1, ?2, ?3, 'USD', 'debit', ?4)",
            params![uid("RV02"), reversal, books.card, MINOR],
        )
        .expect("debit");
    tx.testing_note_row();
    user_code(tx.commit().expect_err("flag"), Code::SupersedeMissing);
    let still: Option<String> = kernel
        .connection()
        .query_row(
            "SELECT superseded_by FROM accounting_events WHERE id = ?1",
            [&target],
            |row| row.get(0),
        )
        .expect("target");
    assert!(still.is_none());
}

#[test]
fn closed_month_seam_rejects_and_default_does_not() {
    let tmp = Tmp::new("u19-month");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let mut january = purchase(&books, "PJ01", "PJ02", &books.groceries, MINOR, "USD");
    january.id = Some(uid("EVJ1"));
    tx.append_event(january).expect("january");
    tx.commit().expect("default allows january");

    let seen = Arc::new(Mutex::new(Vec::new()));
    kernel
        .set_closed_month_check(Box::new(CloseProbe {
            seen: Arc::clone(&seen),
            through: "2026-01-31",
        }))
        .expect("seam");
    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    let mut again = purchase(&books, "PJ03", "PJ04", &books.groceries, MINOR, "USD");
    again.id = Some(uid("EVJ2"));
    tx.append_event(again).expect("stage");
    let err = user_code(tx.commit().expect_err("closed"), Code::ClosedMonthViolation);
    assert!(err.refs.iter().any(|r| r == "ADR 0002"));
    assert_eq!(kernel.revision().expect("rev"), rev);
    assert_eq!(count_table(&kernel, "accounting_events"), 1);
    kernel.begin_transaction(Some(rev)).expect("not frozen");
    let saw = seen.lock().expect("seen").clone();
    assert_eq!(saw[0].0, "2026-01-02");
    assert_eq!(saw[0].1, vec![books.card_fin.clone()]);

    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    let mut march = purchase(&books, "PM01", "PM02", &books.groceries, MINOR, "USD");
    march.id = Some(uid("EVM1"));
    march.effective_date = "2026-03-01".to_string();
    tx.append_event(march).expect("march");
    tx.commit().expect("march commits");

    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    let mut replacement = purchase(&books, "PJ05", "PJ06", &books.groceries, MINOR, "USD");
    replacement.id = Some(uid("EVJ3"));
    replacement.effective_date = "2026-03-01".to_string();
    tx.correct_event(&uid("EVJ1"), Some(replacement))
        .expect("stage correction");
    user_code(
        tx.commit().expect_err("reversal date"),
        Code::ClosedMonthViolation,
    );
    let flagged: Option<String> = kernel
        .connection()
        .query_row(
            "SELECT superseded_by FROM accounting_events WHERE id = ?1",
            [uid("EVJ1")],
            |row| row.get(0),
        )
        .expect("flag");
    assert!(flagged.is_none());
}

#[test]
fn u19_assertion_currency_must_match_the_account() {
    let tmp = Tmp::new("u19-ccy");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let commit_id = tx.open_commit_id().to_string();
    let recorded_at = tx.open_recorded_at().to_string();
    tx.db()
        .execute(
            "INSERT INTO balance_assertions(
                id, financial_account_id, cutoff, balance_minor, currency, source,
                commit_id, recorded_at
             ) VALUES (?1, ?2, '2026-01-02', 1000, 'EUR', 'manual', ?3, ?4)",
            params![uid("BA01"), books.card_fin, commit_id, recorded_at],
        )
        .expect("assertion");
    tx.testing_note_row();
    let err = user_code(tx.commit().expect_err("currency"), Code::CurrencyMismatch);
    assert!(err.refs.iter().any(|r| r == "INV-005"));
    assert!(err.ids.iter().any(|id| id == &books.card_fin));
    assert!(!err.to_string().contains("1000"));
    assert_eq!(count_table(&kernel, "balance_assertions"), 0);
}

#[test]
fn at004_missing_side_stays_draft_without_clearing() {
    let tmp = Tmp::new("at004");
    let mut kernel = open_import(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: Some(uid("FED1")),
            kind: "manual".to_string(),
            name: "Synthetic".to_string(),
        })
        .expect("feed");
    let outcome = tx
        .import_observations(ImportBatch {
            feed_id: feed,
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![sample_row(&books.card_fin, "RB01")],
        })
        .expect("import");
    let observation = outcome.observation_ids[0].clone();
    let group = tx
        .draft_group(DraftGroup {
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            members: vec![
                GroupMember::Observation {
                    role: "outflow".to_string(),
                    observation_id: observation.clone(),
                },
                GroupMember::Expected {
                    role: "inflow".to_string(),
                    expected_json: r#"{"slot":"missing-side"}"#.to_string(),
                },
            ],
        })
        .expect("draft");
    tx.commit().expect("draft commits");

    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let event_id = tx
        .append_event_with(
            purchase(&books, "P401", "P402", &books.groceries, MINOR, "USD"),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: observation,
            }]),
        )
        .expect("event");
    tx.commit().expect("event commits");
    let lines = event_lines(kernel.connection(), &event_id);
    let events = count_table(&kernel, "accounting_events");
    let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
    let err = user_code(
        tx.reconcile_group(ReconcileGroup {
            group_id: Some(group.clone()),
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: lines,
        })
        .expect_err("incomplete"),
        Code::RecipeIncomplete,
    );
    drop(tx);
    assert!(err.refs.iter().any(|r| r == "INV-008"));
    assert!(!err.to_string().contains("missing-side"));
    assert_eq!(count_table(&kernel, "accounting_events"), events);
    assert_eq!(count_table(&kernel, "settlement_postings"), 0);
    assert_eq!(
        kernel
            .connection()
            .query_row(
                "SELECT count(*) FROM ledger_accounts WHERE kind = 'clearing'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("clearing"),
        0
    );
    assert_eq!(group_state(&kernel, &group), "draft");
}

#[test]
fn at030_clearing_residuals_do_not_cross_cancel() {
    let tmp = Tmp::new("at030");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    let clearing = uid("CR01");
    let cash = uid("CSH1");
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    tx.create_ledger_account(ledger(
        &clearing,
        None,
        AccountType::Asset,
        LedgerKind::Clearing,
        None,
        "Clearing",
    ))
    .expect("clearing");
    tx.create_ledger_account(ledger(
        &cash,
        None,
        AccountType::Asset,
        LedgerKind::Cash,
        None,
        "Example Cash",
    ))
    .expect("cash");
    let mut left = event(
        "EVA1",
        vec![
            posting("PA1D", &clearing, Side::Debit, 1000, "USD"),
            posting("PA1C", &cash, Side::Credit, 1000, "USD"),
        ],
    );
    left.id = Some(uid("EVA1"));
    let mut right = event(
        "EVB1",
        vec![
            posting("PB1D", &cash, Side::Debit, 1000, "USD"),
            posting("PB1C", &clearing, Side::Credit, 1000, "USD"),
        ],
    );
    right.id = Some(uid("EVB1"));
    tx.append_event(left).expect("left");
    tx.append_event(right).expect("right");
    tx.commit().expect("events");

    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let err = user_code(
        tx.reconcile_group(ReconcileGroup {
            group_id: None,
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: vec![uid("PA1D")],
        })
        .expect_err("debit residual"),
        Code::NonzeroClearingResidual,
    );
    drop(tx);
    assert!(err.refs.iter().any(|r| r == "AT-030"));
    assert!(!err.to_string().contains("1000"));
    assert_eq!(count_table(&kernel, "settlement_groups"), 0);

    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    user_code(
        tx.reconcile_group(ReconcileGroup {
            group_id: None,
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: vec![uid("PB1C")],
        })
        .expect_err("credit residual"),
        Code::NonzeroClearingResidual,
    );
    drop(tx);

    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let group = tx
        .reconcile_group(ReconcileGroup {
            group_id: None,
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: vec![uid("PA1D"), uid("PB1C")],
        })
        .expect("both sides");
    let sealed = tx.commit().expect("settle");
    assert_eq!(sealed.seq, 3);
    assert_eq!(last_commit_kind(&kernel), "settle");
    assert_eq!(group_state(&kernel, &group), "reconciled");
    let stored: i64 = kernel
        .connection()
        .query_row(
            "SELECT expected_revision FROM commits WHERE seq = 3",
            [],
            |row| row.get(0),
        )
        .expect("expected");
    assert_eq!(stored, 2);
}

#[test]
fn at030_validator_does_not_net_residuals_across_groups() {
    let tmp = Tmp::new("at030-groups");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    let clearing = uid("CR01");
    let cash = uid("CSH1");
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    tx.create_ledger_account(ledger(
        &clearing,
        None,
        AccountType::Asset,
        LedgerKind::Clearing,
        None,
        "Clearing",
    ))
    .expect("clearing");
    tx.create_ledger_account(ledger(
        &cash,
        None,
        AccountType::Asset,
        LedgerKind::Cash,
        None,
        "Example Cash",
    ))
    .expect("cash");
    tx.append_event(event(
        "EVA1",
        vec![
            posting("PA1D", &clearing, Side::Debit, 1000, "USD"),
            posting("PA1C", &cash, Side::Credit, 1000, "USD"),
        ],
    ))
    .expect("left");
    tx.append_event(event(
        "EVB1",
        vec![
            posting("PB1D", &cash, Side::Debit, 1000, "USD"),
            posting("PB1C", &clearing, Side::Credit, 1000, "USD"),
        ],
    ))
    .expect("right");
    tx.commit().expect("events");

    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let commit_id = tx.open_commit_id().to_string();
    let recorded_at = tx.open_recorded_at().to_string();
    for (group, state, posting) in [
        (uid("GRP1"), uid("ST01"), uid("PA1D")),
        (uid("GRP2"), uid("ST02"), uid("PB1C")),
    ] {
        tx.db()
            .execute(
                "INSERT INTO settlement_groups(
                    id, recipe_id, recipe_version, commit_id, recorded_at
                 ) VALUES (?1, 'u17_probe', '1', ?2, ?3)",
                params![group, commit_id, recorded_at],
            )
            .expect("group");
        tx.db()
            .execute(
                "INSERT INTO settlement_group_states(
                    id, group_id, seq, state, commit_id, recorded_at
                 ) VALUES (?1, ?2, 1, 'reconciled', ?3, ?4)",
                params![state, group, commit_id, recorded_at],
            )
            .expect("state");
        tx.db()
            .execute(
                "INSERT INTO settlement_postings(group_id, posting_id, commit_id)
                 VALUES (?1, ?2, ?3)",
                params![group, posting, commit_id],
            )
            .expect("posting");
    }
    tx.testing_note_row();
    user_code(
        tx.commit().expect_err("cross"),
        Code::NonzeroClearingResidual,
    );
    assert_eq!(count_table(&kernel, "settlement_groups"), 0);
    assert_eq!(kernel.revision().expect("rev"), 2);
}

#[test]
fn inv006_draft_group_has_no_postings() {
    let tmp = Tmp::new("inv006");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let group = tx
        .draft_group(DraftGroup {
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            members: vec![GroupMember::Expected {
                role: "outflow".to_string(),
                expected_json: r#"{"slot":"open"}"#.to_string(),
            }],
        })
        .expect("draft");
    tx.redraft_group(
        &group,
        vec![GroupMember::Expected {
            role: "outflow".to_string(),
            expected_json: r#"{"slot":"open"}"#.to_string(),
        }],
    )
    .expect("redraft");
    let sealed = tx.commit().expect("commit");
    assert_eq!(last_commit_kind(&kernel), "settle");
    assert_eq!(sealed.seq, 2);
    assert_eq!(count_table(&kernel, "settlement_postings"), 0);
    assert_eq!(group_state(&kernel, &group), "draft");
    let seq: i64 = kernel
        .connection()
        .query_row(
            "SELECT seq FROM settlement_group_current WHERE group_id = ?1",
            [&group],
            |row| row.get(0),
        )
        .expect("seq");
    assert_eq!(seq, 2);
}

#[test]
fn inv006_validator_rejects_postings_on_a_draft() {
    let tmp = Tmp::new("inv006-raw");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let event_id = tx
        .append_event(purchase(
            &books,
            "P601",
            "P602",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("event");
    let group = tx
        .draft_group(DraftGroup {
            id: Some(uid("GRP6")),
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            members: vec![GroupMember::Expected {
                role: "outflow".to_string(),
                expected_json: r#"{"slot":"open"}"#.to_string(),
            }],
        })
        .expect("draft");
    tx.commit().expect("commit");
    let posting = event_lines(kernel.connection(), &event_id)[0].clone();
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    tx.db()
        .execute(
            "INSERT INTO settlement_postings(group_id, posting_id, commit_id)
             VALUES (?1, ?2, ?3)",
            params![group, posting, tx.open_commit_id()],
        )
        .expect("link");
    tx.testing_note_row();
    let err = user_code(tx.commit().expect_err("draft"), Code::DraftHasPostings);
    assert!(err.refs.iter().any(|r| r == "INV-006"));
    assert_eq!(count_table(&kernel, "settlement_postings"), 0);
    assert_eq!(group_state(&kernel, &uid("GRP6")), "draft");
}

#[test]
fn posting_belongs_to_one_group() {
    let tmp = Tmp::new("one-group");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let event_id = tx
        .append_event(purchase(
            &books,
            "P701",
            "P702",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("event");
    let lines = event_lines(tx.db(), &event_id);
    let group = tx
        .reconcile_group(ReconcileGroup {
            group_id: None,
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: lines.clone(),
        })
        .expect("reconcile");
    tx.commit().expect("commit");
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let err = user_code(
        tx.reconcile_group(ReconcileGroup {
            group_id: None,
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: vec![lines[0].clone()],
        })
        .expect_err("exclusive"),
        Code::PostingAlreadySettled,
    );
    drop(tx);
    assert!(err.ids.iter().any(|id| id == &group));
    assert_eq!(group_state(&kernel, &group), "reconciled");
    assert_eq!(count_table(&kernel, "settlement_groups"), 1);
}

#[test]
fn settlement_posting_must_be_current() {
    let tmp = Tmp::new("current");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let event_id = tx
        .append_event(purchase(
            &books,
            "P801",
            "P802",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("event");
    tx.commit().expect("commit");
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let mut replacement = purchase(&books, "P803", "P804", &books.groceries, MINOR, "USD");
    replacement.id = Some(uid("EV82"));
    tx.correct_event(&event_id, Some(replacement))
        .expect("correct");
    tx.commit().expect("correct commits");
    let reversal: String = kernel
        .connection()
        .query_row(
            "SELECT id FROM accounting_events WHERE reverses_id = ?1",
            [&event_id],
            |row| row.get(0),
        )
        .expect("reversal");
    let reversal_line = event_lines(kernel.connection(), &reversal)[0].clone();
    let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
    user_code(
        tx.reconcile_group(ReconcileGroup {
            group_id: None,
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: vec![reversal_line],
        })
        .expect_err("reversal"),
        Code::SettlementPostingNotCurrent,
    );
}

#[test]
fn invalid_group_transition_on_a_second_dissolve() {
    let tmp = Tmp::new("dissolve-twice");
    let mut kernel = open_at(&tmp.db());
    let _books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let group = tx
        .draft_group(DraftGroup {
            id: Some(uid("GRPD")),
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            members: vec![GroupMember::Expected {
                role: "outflow".to_string(),
                expected_json: r#"{"slot":"open"}"#.to_string(),
            }],
        })
        .expect("draft");
    tx.dissolve_group(&group).expect("dissolve");
    tx.commit().expect("commit");
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    user_code(
        tx.dissolve_group(&group).expect_err("again"),
        Code::InvalidGroupTransition,
    );
    drop(tx);
    let dissolved: i64 = kernel
        .connection()
        .query_row(
            "SELECT count(*) FROM settlement_group_states
             WHERE group_id = ?1 AND state = 'dissolved'",
            [&group],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(dissolved, 1);
    assert_eq!(group_state(&kernel, &group), "dissolved");
}

#[test]
fn reconciled_group_dissolves_only_with_reversal() {
    let tmp = Tmp::new("dissolve-rev");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let event_id = tx
        .append_event(purchase(
            &books,
            "P901",
            "P902",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("event");
    let lines = event_lines(tx.db(), &event_id);
    let group = tx
        .reconcile_group(ReconcileGroup {
            group_id: None,
            id: Some(uid("GRP9")),
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: lines,
        })
        .expect("reconcile");
    tx.commit().expect("commit");
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    tx.dissolve_group(&group).expect("stage");
    user_code(
        tx.commit().expect_err("no reversal"),
        Code::DissolveWithoutReversal,
    );
    assert_eq!(group_state(&kernel, &group), "reconciled");
}

#[test]
fn dissolved_observed_leg_must_be_reposted_and_regrouped() {
    let tmp = Tmp::new("regroup");
    let mut kernel = open_import(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: Some(uid("FED9")),
            kind: "manual".to_string(),
            name: "Synthetic".to_string(),
        })
        .expect("feed");
    let observation = tx
        .import_observations(ImportBatch {
            feed_id: feed,
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![sample_row(&books.card_fin, "RB09")],
        })
        .expect("import")
        .observation_ids[0]
        .clone();
    let event_id = tx
        .append_event_with(
            purchase(&books, "P911", "P912", &books.groceries, MINOR, "USD"),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: observation.clone(),
            }]),
        )
        .expect("event");
    let lines = event_lines(tx.db(), &event_id);
    let group = tx
        .reconcile_group(ReconcileGroup {
            group_id: None,
            id: Some(uid("GRPA")),
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: lines,
        })
        .expect("reconcile");
    tx.commit().expect("commit");

    let mut replacement = purchase(&books, "P913", "P914", &books.groceries, MINOR, "USD");
    replacement.id = Some(uid("EV9B"));
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    tx.correct_event(&event_id, Some(replacement.clone()))
        .expect("correct");
    tx.dissolve_group(&group).expect("dissolve");
    user_code(
        tx.commit().expect_err("repost"),
        Code::DissolveWithoutRepost,
    );
    assert_eq!(group_state(&kernel, &group), "reconciled");
    let flagged: Option<String> = kernel
        .connection()
        .query_row(
            "SELECT superseded_by FROM accounting_events WHERE id = ?1",
            [&event_id],
            |row| row.get(0),
        )
        .expect("flag");
    assert!(flagged.is_none());

    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    tx.correct_event_with(
        &event_id,
        Some(replacement.clone()),
        observation_links(vec![ObservationLink {
            line_index: 1,
            observation_id: observation.clone(),
        }]),
    )
    .expect("relink");
    tx.dissolve_group(&group).expect("dissolve");
    user_code(tx.commit().expect_err("regroup"), Code::LegsNotRegrouped);
    assert_eq!(group_state(&kernel, &group), "reconciled");

    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let next = tx
        .correct_event_with(
            &event_id,
            Some(replacement),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: observation,
            }]),
        )
        .expect("relink")
        .expect("replacement");
    let next_lines = event_lines(tx.db(), &next);
    tx.dissolve_group(&group).expect("dissolve");
    let fresh = tx
        .reconcile_group(ReconcileGroup {
            group_id: None,
            id: Some(uid("GRPB")),
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: next_lines,
        })
        .expect("new group");
    let sealed = tx.commit().expect("commit");
    assert_eq!(last_commit_kind(&kernel), "correct");
    assert_eq!(sealed.seq, 3);
    assert_eq!(group_state(&kernel, &group), "dissolved");
    assert_eq!(group_state(&kernel, &fresh), "reconciled");
    let flagged: String = kernel
        .connection()
        .query_row(
            "SELECT superseded_by FROM accounting_events WHERE id = ?1",
            [&event_id],
            |row| row.get(0),
        )
        .expect("flagged");
    assert!(is_ulid(&flagged));
}

#[test]
fn voided_observation_need_not_be_reposted() {
    let tmp = Tmp::new("void-repost");
    let mut kernel = open_import(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: Some(uid("FEDA")),
            kind: "manual".to_string(),
            name: "Synthetic".to_string(),
        })
        .expect("feed");
    let observation = tx
        .import_observations(ImportBatch {
            feed_id: feed,
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![sample_row(&books.card_fin, "RBA1")],
        })
        .expect("import")
        .observation_ids[0]
        .clone();
    let event_id = tx
        .append_event_with(
            purchase(&books, "PA11", "PA12", &books.groceries, MINOR, "USD"),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: observation.clone(),
            }]),
        )
        .expect("event");
    let lines = event_lines(tx.db(), &event_id);
    let group = tx
        .reconcile_group(ReconcileGroup {
            group_id: None,
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: lines,
        })
        .expect("reconcile");
    tx.commit().expect("commit");
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    tx.void_observation(&observation, "other").expect("void");
    tx.correct_event(&event_id, None).expect("retire");
    tx.dissolve_group(&group).expect("dissolve");
    tx.commit().expect("voided leg");
    assert_eq!(group_state(&kernel, &group), "dissolved");
}

#[test]
fn correction_that_touches_a_reconciled_group_is_transitive_invalid() {
    let tmp = Tmp::new("transitive");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let event_id = tx
        .append_event(purchase(
            &books,
            "PB01",
            "PB02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("event");
    let lines = event_lines(tx.db(), &event_id);
    let group = tx
        .reconcile_group(ReconcileGroup {
            group_id: None,
            id: None,
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: lines,
        })
        .expect("reconcile");
    tx.commit().expect("commit");
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let mut replacement = purchase(&books, "PB03", "PB04", &books.groceries, MINOR, "USD");
    replacement.id = Some(uid("EVB2"));
    tx.correct_event(&event_id, Some(replacement))
        .expect("correct");
    let err = user_code(tx.commit().expect_err("group"), Code::TransitiveInvalid);
    assert!(err.refs.iter().any(|r| r == "INV-013"));
    assert_eq!(group_state(&kernel, &group), "reconciled");
    let flagged: Option<String> = kernel
        .connection()
        .query_row(
            "SELECT superseded_by FROM accounting_events WHERE id = ?1",
            [&event_id],
            |row| row.get(0),
        )
        .expect("flag");
    assert!(flagged.is_none());
    kernel.begin_transaction(Some(2)).expect("not frozen");
}

#[test]
fn correction_of_a_claim_opening_is_transitive_invalid() {
    let tmp = Tmp::new("claim");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let receivable = uid("RCV1");
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    tx.create_ledger_account(ledger(
        &receivable,
        None,
        AccountType::Asset,
        LedgerKind::Receivable,
        None,
        "Example Receivable",
    ))
    .expect("receivable");
    let event_id = tx
        .append_event(purchase(
            &books,
            "PC01",
            "PC02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("event");
    tx.commit().expect("event");
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let commit_id = tx.open_commit_id().to_string();
    let recorded_at = tx.open_recorded_at().to_string();
    tx.db()
        .execute(
            "INSERT INTO obligations(
                id, party_id, direction, ledger_account_id, currency, original_minor,
                opened_event_id, commit_id, recorded_at
             ) VALUES (?1, ?2, 'receivable', ?3, 'USD', 1000, ?4, ?5, ?6)",
            params![
                uid("RMB1"),
                books.employer,
                receivable,
                event_id,
                commit_id,
                recorded_at
            ],
        )
        .expect("obligation");
    tx.testing_note_row();
    tx.commit().expect("obligation commits");
    assert_eq!(count_table(&kernel, "obligations"), 1);

    let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
    let mut replacement = purchase(&books, "PC03", "PC04", &books.groceries, MINOR, "USD");
    replacement.id = Some(uid("EVC2"));
    tx.correct_event(&event_id, Some(replacement))
        .expect("correct");
    user_code(tx.commit().expect_err("claim"), Code::TransitiveInvalid);
    assert_eq!(count_table(&kernel, "obligations"), 1);
    let flagged: Option<String> = kernel
        .connection()
        .query_row(
            "SELECT superseded_by FROM accounting_events WHERE id = ?1",
            [&event_id],
            |row| row.get(0),
        )
        .expect("flag");
    assert!(flagged.is_none());
    kernel.begin_transaction(Some(3)).expect("not frozen");
}

#[test]
fn atomic_group_commit_seals_one_revision() {
    let tmp = Tmp::new("atomic");
    let mut kernel = open_at(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let event_id = tx
        .append_event(purchase(
            &books,
            "PD01",
            "PD02",
            &books.groceries,
            MINOR,
            "USD",
        ))
        .expect("event");
    let lines = event_lines(tx.db(), &event_id);
    tx.reconcile_group(ReconcileGroup {
        group_id: None,
        id: None,
        recipe_id: "u17_probe".to_string(),
        recipe_version: "1".to_string(),
        recipe_instance_id: None,
        posting_ids: lines,
    })
    .expect("reconcile");
    let sealed = tx.commit().expect("one commit");
    assert_eq!(sealed.seq, 2);
    assert_eq!(kernel.commit_count().expect("count"), 2);
    assert_eq!(last_commit_kind(&kernel), "settle");
    let expected: i64 = kernel
        .connection()
        .query_row(
            "SELECT expected_revision FROM commits WHERE seq = 2",
            [],
            |row| row.get(0),
        )
        .expect("expected");
    assert_eq!(expected, 1);
}

#[test]
fn u34_worklist_facts_skip_hint_rows_and_the_strip_sums_after_each_change() {
    let tmp = Tmp::new("u34");
    let mut kernel = open_import(&tmp.db());
    let books = chart(&mut kernel);
    let hint = uid("FED2");
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: Some(uid("FED1")),
            kind: "manual".to_string(),
            name: "Synthetic".to_string(),
        })
        .expect("statements");
    tx.ensure_feed(NewFeed {
        id: Some(hint.clone()),
        kind: "monarch_csv".to_string(),
        name: "Hints".to_string(),
    })
    .expect("hints");
    let statement = tx
        .import_observations(ImportBatch {
            feed_id: feed,
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![
                sample_row(&books.card_fin, "RB01"),
                sample_row(&books.card_fin, "RB02"),
            ],
        })
        .expect("statements");
    let kept = statement.observation_ids[0].clone();
    let voided = statement.observation_ids[1].clone();
    let hinted = tx
        .import_observations(ImportBatch {
            feed_id: hint.clone(),
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![sample_row(&books.card_fin, "RB03")],
        })
        .expect("hint");
    tx.commit().expect("import");

    let mut counts = classify_worklist(&kernel, &hint);
    assert!(counts.holds(2), "{counts:?}");
    assert_eq!(counts.unassigned, 2);
    assert_eq!(counts.voided, 0);
    assert!(!worklist_ids(&kernel, &hint).contains(&hinted.observation_ids[0]));
    assert_eq!(
        worklist_facts(&kernel, std::slice::from_ref(&hint))
            .expect("facts")
            .stamp
            .import_runs,
        2
    );

    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    tx.void_observation(&voided, "duplicate").expect("void");
    tx.commit().expect("void");
    counts = classify_worklist(&kernel, &hint);
    assert!(counts.holds(2), "{counts:?}");
    assert_eq!(counts.unassigned, 1);
    assert_eq!(counts.voided, 1);

    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    tx.draft_group(DraftGroup {
        id: None,
        recipe_id: "u17_probe".to_string(),
        recipe_version: "1".to_string(),
        recipe_instance_id: None,
        members: vec![
            GroupMember::Observation {
                role: "outflow".to_string(),
                observation_id: kept,
            },
            GroupMember::Expected {
                role: "inflow".to_string(),
                expected_json: r#"{"slot":"inflow"}"#.to_string(),
            },
        ],
    })
    .expect("draft");
    tx.commit().expect("draft");
    counts = classify_worklist(&kernel, &hint);
    assert!(counts.holds(2), "{counts:?}");
    assert_eq!(counts.blocked, 1);
    assert_eq!(counts.interpreted, 1);
    assert_eq!(counts.voided, 1);
    assert_eq!(counts.unassigned, 0);
    let facts = worklist_facts(&kernel, &[hint]).expect("facts");
    assert!(facts.draft_participants.iter().any(|row| row.expected));
    assert!(facts
        .draft_participants
        .iter()
        .all(|row| row.role == "outflow" || row.role == "inflow"));
    assert_eq!(facts.stamp.commit_seq, kernel.revision().expect("rev"));
}

fn worklist_ids(kernel: &Kernel, hint: &str) -> Vec<String> {
    worklist_facts(kernel, &[hint.to_string()])
        .expect("facts")
        .observations
        .into_iter()
        .map(|row| row.id)
        .collect()
}

fn classify_worklist(kernel: &Kernel, hint: &str) -> StripCounts {
    let facts = worklist_facts(kernel, &[hint.to_string()]).expect("facts");
    let mut by_group: std::collections::BTreeMap<String, (u32, Vec<String>)> =
        std::collections::BTreeMap::new();
    for row in &facts.draft_participants {
        let entry = by_group
            .entry(row.group_id.clone())
            .or_insert((0, Vec::new()));
        if row.expected {
            entry.0 += 1;
        }
        if let Some(id) = &row.observation_id {
            entry.1.push(id.clone());
        }
    }
    let places: Vec<StripPlace> = facts
        .observations
        .iter()
        .filter_map(|row| {
            let drafts = if row.review_state.as_deref() == Some("interpreted") {
                by_group
                    .values()
                    .filter(|(_, ids)| ids.iter().any(|id| id == &row.id))
                    .map(|(expected, _)| GroupFacts {
                        expected_slots: *expected,
                        slot_unfilled: false,
                        residual_nonzero: false,
                        unanswered_question: false,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            place(&ObservationFacts {
                hint: false,
                voided: row.voided,
                review_state: parse_review_state(
                    row.review_state.as_deref().unwrap_or("unreviewed"),
                )
                .unwrap_or(ReviewState::Unreviewed),
                in_suggestion: false,
                drafts,
            })
        })
        .collect();
    let counts = tally(&places);
    assert!(counts.holds(places.len()), "{counts:?}");
    counts
}

#[test]
fn review_command_facts_load_the_current_event_lines_and_group() {
    let tmp = Tmp::new("u35-facts");
    let mut kernel = open_import(&tmp.db());
    let books = chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: Some(uid("FED9")),
            kind: "manual".to_string(),
            name: "Synthetic".to_string(),
        })
        .expect("feed");
    let observation = tx
        .import_observations(ImportBatch {
            feed_id: feed,
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![sample_row(&books.card_fin, "RB35")],
        })
        .expect("import")
        .observation_ids[0]
        .clone();
    let event_id = tx
        .append_event_with(
            purchase(&books, "PX01", "PX02", &books.groceries, MINOR, "USD"),
            observation_links(vec![ObservationLink {
                line_index: 1,
                observation_id: observation.clone(),
            }]),
        )
        .expect("event");
    let lines = event_lines(tx.db(), &event_id);
    let group = tx
        .reconcile_group(ReconcileGroup {
            group_id: None,
            id: Some(uid("GR35")),
            recipe_id: "u17_probe".to_string(),
            recipe_version: "1".to_string(),
            recipe_instance_id: None,
            posting_ids: lines,
        })
        .expect("group");
    tx.commit().expect("commit");

    let facts =
        review_command_facts(&kernel, std::slice::from_ref(&observation), &[]).expect("facts");
    assert_eq!(facts.observations.len(), 1);
    assert!(!facts.observations[0].voided);
    assert_eq!(
        facts.observations[0].review_state.as_deref(),
        Some("reconciled")
    );
    assert!(facts.drafts.is_empty());
    assert_eq!(facts.events.len(), 1);
    assert_eq!(facts.events[0].event_id, event_id);
    assert!(!facts.events[0].is_reversal);
    assert!(!facts.events[0].superseded);
    assert_eq!(facts.events[0].lines.len(), 2);
    assert_eq!(facts.events[0].observation_ids, vec![observation.clone()]);
    assert_eq!(facts.events[0].group_ids, vec![group.clone()]);
    assert_eq!(facts.groups.len(), 1);
    assert_eq!(facts.groups[0].group_id, group);
    assert_eq!(facts.groups[0].live_observation_ids, vec![observation]);
    assert_eq!(facts.groups[0].event_ids, vec![event_id]);
    assert!(facts.events[0]
        .lines
        .iter()
        .any(|line| line.side == "credit" && line.amount_minor == MINOR));

    let missing =
        review_command_facts(&kernel, &["not-a-ulid".to_string()], &[uid("ZZ99")]).expect("none");
    assert!(missing.observations.is_empty());
    assert!(missing.events.is_empty());
}

// ---------------------------------------------------------------- claims (ADR 0013)

fn claim_chart(kernel: &mut Kernel) -> (Books, String, String, String) {
    let books = chart(kernel);
    let (receivable, payable, other) = (uid("RCV1"), uid("PAY1"), uid("PTY1"));
    let mut tx = kernel.begin_transaction(Some(1)).expect("begin");
    tx.create_ledger_account(ledger(
        &receivable,
        None,
        AccountType::Asset,
        LedgerKind::Receivable,
        None,
        "Due from Sidecar",
    ))
    .expect("receivable");
    tx.create_ledger_account(ledger(
        &payable,
        None,
        AccountType::Liability,
        LedgerKind::Payable,
        None,
        "Due to Sidecar",
    ))
    .expect("payable");
    tx.create_party(party(&other, "Sidecar", PartyLabel::Organization))
        .expect("party");
    tx.commit().expect("chart");
    (books, receivable, payable, other)
}

fn half_event(id: &str, postings: Vec<NewPosting>, instance: &str, amount: i64) -> NewEvent {
    let mut new = event(id, postings);
    new.recipe_instance_id = Some(uid(instance));
    new.counterpart_entity_id = Some(uid("ENT2"));
    new.expectations = vec![CounterpartExpectation {
        currency: "USD".to_string(),
        expected_amount_minor: amount,
    }];
    new
}

#[test]
fn a_half_opens_a_claim_and_a_later_half_settles_it_in_parts() {
    let tmp = Tmp::new("claim-open");
    let mut kernel = open_at(&tmp.db());
    let (books, receivable, _, other) = claim_chart(&mut kernel);
    let mut ar = posting("CP01", &receivable, Side::Debit, 1200, "USD");
    ar.party_id = Some(other.clone());
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    tx.append_event(half_event(
        "CE01",
        vec![ar, posting("CP02", &books.card, Side::Credit, 1200, "USD")],
        "XN01",
        1200,
    ))
    .expect("half");
    let claim = tx
        .open_obligation(NewObligation {
            id: Some(uid("QB01")),
            posting_id: uid("CP01"),
        })
        .expect("claim");
    tx.commit().expect("commit");
    let facts = claim_facts(&kernel).expect("facts");
    assert_eq!(facts.halves.len(), 1);
    assert_eq!(
        facts.halves[0].expectations,
        vec![("USD".to_string(), 1200)]
    );
    assert_eq!(facts.claims.len(), 1);
    assert_eq!(facts.claims[0].obligation_id, claim);
    assert_eq!(facts.claims[0].direction, "receivable");
    assert_eq!(facts.claims[0].remaining_minor, 1200);
    assert_eq!(facts.claims[0].recipe_instance_id, Some(uid("XN01")));

    // A 700 repayment leaves 500 open; more than 500 is refused.
    for (rev, (event_id, lines, amount)) in [
        ("CE02", ("CP03", "CP04"), 700),
        ("CE03", ("CP05", "CP06"), 500),
    ]
    .into_iter()
    .enumerate()
    {
        let mut cr = posting(lines.0, &receivable, Side::Credit, amount, "USD");
        cr.party_id = Some(other.clone());
        let mut tx = kernel
            .begin_transaction(Some(3 + rev as i64))
            .expect("begin");
        let instance = format!("XS0{rev}");
        tx.append_event(half_event(
            event_id,
            vec![
                posting(lines.1, &books.card, Side::Debit, amount, "USD"),
                cr,
            ],
            &instance,
            amount,
        ))
        .expect("settle half");
        if rev == 1 {
            let err = tx
                .settle_obligation(NewClaimSettlement {
                    id: None,
                    obligation_id: claim.clone(),
                    posting_id: uid(lines.0),
                    kind: ClaimSettlementKind::Payment,
                    amount_minor: 501,
                })
                .expect_err("over the cap");
            assert_eq!(err.token, Some("claim_posting"), "{err}");
            break;
        }
        tx.settle_obligation(NewClaimSettlement {
            id: None,
            obligation_id: claim.clone(),
            posting_id: uid(lines.0),
            kind: ClaimSettlementKind::Payment,
            amount_minor: amount,
        })
        .expect("settle");
        tx.commit().expect("commit");
    }
    let facts = claim_facts(&kernel).expect("facts");
    assert_eq!(facts.claims[0].remaining_minor, 500);
    assert_eq!(facts.settlements.len(), 1);
}

#[test]
fn a_claim_needs_a_staged_party_posting_on_the_opening_side() {
    let tmp = Tmp::new("claim-shape");
    let mut kernel = open_at(&tmp.db());
    let (books, receivable, payable, other) = claim_chart(&mut kernel);
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    // A receivable credit does not open a claim.
    let mut wrong_side = posting("CP11", &receivable, Side::Credit, 300, "USD");
    wrong_side.party_id = Some(other.clone());
    tx.append_event(event(
        "CE11",
        vec![
            posting("CP12", &books.card, Side::Debit, 300, "USD"),
            wrong_side,
        ],
    ))
    .expect("event");
    let err = tx
        .open_obligation(NewObligation {
            id: None,
            posting_id: uid("CP11"),
        })
        .expect_err("wrong side");
    assert_eq!(err.token, Some("claim_posting"));
    drop(tx);
    // A payable credit with a party opens a payable claim; twice is refused.
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    let mut ap = posting("CP13", &payable, Side::Credit, 300, "USD");
    ap.party_id = Some(other);
    tx.append_event(event(
        "CE12",
        vec![
            posting("CP14", &books.groceries, Side::Debit, 300, "USD"),
            ap,
        ],
    ))
    .expect("event");
    tx.open_obligation(NewObligation {
        id: None,
        posting_id: uid("CP13"),
    })
    .expect("payable claim");
    user_code(
        tx.open_obligation(NewObligation {
            id: None,
            posting_id: uid("CP13"),
        })
        .expect_err("twice"),
        Code::DuplicateId,
    );
    drop(tx);
    // A committed posting is not staged in a later commit.
    let mut tx = kernel.begin_transaction(Some(2)).expect("begin");
    tx.append_event(purchase(
        &books,
        "CP15",
        "CP16",
        &books.groceries,
        300,
        "USD",
    ))
    .expect("event");
    tx.commit().expect("commit");
    let mut tx = kernel.begin_transaction(Some(3)).expect("begin");
    let err = tx
        .open_obligation(NewObligation {
            id: None,
            posting_id: uid("CP15"),
        })
        .expect_err("not staged");
    assert_eq!(err.token, Some("claim_not_staged"));
    drop(tx);
    let rows = kernel.ledger_accounts_of_kind("payable").expect("payables");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "Due to Sidecar");
}
