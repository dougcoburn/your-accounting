//! Slice 6 acceptance. Domain rules are unit-tested on plain values.
//! These tests run the application commands against SQLite.
//!
//! Names, last-4s, and amounts are synthetic. Errors and the worklist JSON
//! must not carry a description or an amount.

use std::path::{Path, PathBuf};

use accounting_kernel::v2::{
    AccountType, FinancialKind, FixedClock, ImportBatch, Kernel, LedgerKind, NewEntity, NewFeed,
    NewFinancialAccount, NewLedgerAccount, ObservationImport, ObservationInput, SequenceIds,
    TrackingMode,
};
use accounting_recipes::v2::{
    commit_recipe, expand_card_purchase, expand_dividend, expand_recurring_bill, expand_transfer,
    recipes_participant, register_recipe_checks, CategoryAccount, ChangeSet, CorrectionCommit, Leg,
    PlanState, PlannedGroup, PlannedMember, CARD_PURCHASE, VERSION,
};
use rusqlite::Connection;
use ya_app::correct::{self, VoidOutcome};
use ya_app::worklist;

const WHEN: &str = "2026-12-12T00:00:00Z";

struct Books {
    feed: String,
    checking_fin: String,
    checking: String,
    savings_fin: String,
    savings: String,
    card_fin: String,
    card: String,
    groceries: String,
    dining: String,
    utilities: String,
    interest: String,
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ya-slice6-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn open(dir: &Path) -> Kernel {
    let evidence = dir.join("evidence");
    std::fs::create_dir_all(&evidence).expect("evidence");
    let import = ObservationImport::new(&evidence);
    let mut kernel = Kernel::open_with(
        dir.join("entity.sqlite"),
        Box::new(FixedClock {
            timestamp: WHEN.to_string(),
        }),
        Box::new(SequenceIds::new()),
        "u35",
        vec![import.participant(), recipes_participant()],
    )
    .expect("open");
    import.register_doctor_checks(&mut kernel);
    register_recipe_checks(&mut kernel);
    kernel
}

fn must<T>(result: Result<T, accounting_kernel::v2::Error>) -> T {
    result.unwrap_or_else(|err| {
        panic!(
            "code={} token={}",
            err.code.as_str(),
            err.token.unwrap_or("-")
        )
    })
}

fn chart(kernel: &mut Kernel) -> Books {
    let mut tx = must(kernel.begin_transaction(Some(0)));
    must(tx.create_entity(NewEntity {
        id: None,
        party_id: None,
        name: "Acme Corp".to_string(),
    }));
    let feed = must(tx.ensure_feed(NewFeed {
        id: None,
        kind: "bankstmt_json".to_string(),
        name: "synthetic".to_string(),
    }));
    let checking_fin = account(
        &mut tx,
        "Checking 4242",
        FinancialKind::Checking,
        Some("4242"),
    );
    let savings_fin = account(
        &mut tx,
        "Savings 1111",
        FinancialKind::Savings,
        Some("1111"),
    );
    let card_fin = account(
        &mut tx,
        "Card 3782",
        FinancialKind::CreditCard,
        Some("3782"),
    );
    let checking = cash(&mut tx, "Checking 4242", &checking_fin);
    let savings = cash(&mut tx, "Savings 1111", &savings_fin);
    let card = ledger(
        &mut tx,
        "Card 3782",
        Some(&card_fin),
        AccountType::Liability,
        LedgerKind::Card,
    );
    let groceries = category(&mut tx, "Groceries", AccountType::Expense);
    let dining = category(&mut tx, "Dining", AccountType::Expense);
    let utilities = category(&mut tx, "Utilities", AccountType::Expense);
    let interest = category(&mut tx, "Interest", AccountType::Income);
    must(tx.commit());
    Books {
        feed,
        checking_fin,
        checking,
        savings_fin,
        savings,
        card_fin,
        card,
        groceries,
        dining,
        utilities,
        interest,
    }
}

fn account(
    tx: &mut accounting_kernel::v2::Transaction<'_>,
    name: &str,
    kind: FinancialKind,
    last4: Option<&str>,
) -> String {
    must(tx.create_financial_account(NewFinancialAccount {
        id: None,
        name: name.to_string(),
        kind,
        currency: "USD".to_string(),
        tracking_mode: TrackingMode::Transparent,
        institution: None,
        last4: last4.map(str::to_string),
    }))
}

fn cash(tx: &mut accounting_kernel::v2::Transaction<'_>, name: &str, financial: &str) -> String {
    ledger(
        tx,
        name,
        Some(financial),
        AccountType::Asset,
        LedgerKind::Cash,
    )
}

fn ledger(
    tx: &mut accounting_kernel::v2::Transaction<'_>,
    name: &str,
    financial: Option<&str>,
    account_type: AccountType,
    kind: LedgerKind,
) -> String {
    must(tx.create_ledger_account(NewLedgerAccount {
        id: None,
        financial_account_id: financial.map(str::to_string),
        account_type,
        kind,
        parent_id: None,
        name: name.to_string(),
    }))
}

fn category(
    tx: &mut accounting_kernel::v2::Transaction<'_>,
    name: &str,
    account_type: AccountType,
) -> String {
    ledger(tx, name, None, account_type, LedgerKind::Category)
}

fn row(
    account: &str,
    external: &str,
    direction: &str,
    amount: i64,
    date: &str,
    n: u8,
) -> ObservationInput {
    ObservationInput {
        id: None,
        external_id: external.to_string(),
        financial_account_id: account.to_string(),
        cross_check_account_id: None,
        occurred_date: date.to_string(),
        posted_date: None,
        direction: direction.to_string(),
        amount_minor: amount,
        currency: "USD".to_string(),
        description: "synthetic".to_string(),
        row_hash: format!("{n:02x}").repeat(32),
        payload_json: "{}".to_string(),
        corroborates_id: None,
    }
}

fn import(kernel: &mut Kernel, feed: &str, rows: Vec<ObservationInput>) -> Vec<String> {
    let rev = must(kernel.revision());
    let mut tx = must(kernel.begin_transaction(Some(rev)));
    let outcome = must(tx.import_observations(ImportBatch {
        feed_id: feed.to_string(),
        importer_id: "synthetic".to_string(),
        importer_version: "1".to_string(),
        document_id: None,
        rows,
    }));
    must(tx.commit());
    outcome.observation_ids
}

fn leg(
    observation_id: &str,
    financial: &str,
    ledger: &str,
    kind: &str,
    direction: &str,
    amount: i64,
    date: &str,
) -> Leg {
    Leg {
        observation_id: observation_id.to_string(),
        financial_account_id: financial.to_string(),
        ledger_account_id: ledger.to_string(),
        account_kind: kind.to_string(),
        tracking_mode: "transparent".to_string(),
        direction: direction.to_string(),
        amount_minor: amount,
        currency: "USD".to_string(),
        occurred_date: date.to_string(),
    }
}

fn expense(ledger: &str) -> CategoryAccount {
    CategoryAccount {
        ledger_account_id: ledger.to_string(),
        account_type: "expense".to_string(),
    }
}

fn income(ledger: &str) -> CategoryAccount {
    CategoryAccount {
        ledger_account_id: ledger.to_string(),
        account_type: "income".to_string(),
    }
}

fn apply(kernel: &mut Kernel, set: &ChangeSet) -> (String, String) {
    let rev = must(kernel.revision());
    let applied = must(commit_recipe(kernel, rev, set));
    let group = &applied.groups[0];
    (
        group.event_id.clone().expect("event"),
        group.group_id.clone(),
    )
}

fn db(dir: &Path) -> Connection {
    Connection::open(dir.join("entity.sqlite")).expect("read")
}

fn count_all(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).expect("query")
}

fn count_id(conn: &Connection, sql: &str, id: &str) -> i64 {
    conn.query_row(sql, [id], |row| row.get(0)).expect("query")
}

fn text(conn: &Connection, sql: &str, id: &str) -> String {
    conn.query_row(sql, [id], |row| row.get(0)).expect("query")
}

fn kind_at(conn: &Connection, seq: i64) -> String {
    conn.query_row("SELECT kind FROM commits WHERE seq = ?1", [seq], |row| {
        row.get(0)
    })
    .expect("kind")
}

fn optional_text(conn: &Connection, sql: &str, id: &str) -> Option<String> {
    match conn.query_row(sql, [id], |row| row.get(0)) {
        Ok(value) => value,
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(err) => panic!("query: {err}"),
    }
}

#[test]
fn at_022_joins_a_group_and_at_023_rejects_a_partial_change_set() {
    let dir = scratch("at022");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    let ids = import(
        &mut kernel,
        &books.feed,
        vec![
            row(
                &books.checking_fin,
                "chk-out",
                "outflow",
                5_000,
                "2025-10-02",
                1,
            ),
            row(
                &books.savings_fin,
                "sav-in",
                "inflow",
                5_000,
                "2025-10-03",
                2,
            ),
        ],
    );
    let checking = leg(
        &ids[0],
        &books.checking_fin,
        &books.checking,
        "checking",
        "outflow",
        5_000,
        "2025-10-02",
    );
    let savings = leg(
        &ids[1],
        &books.savings_fin,
        &books.savings,
        "savings",
        "inflow",
        5_000,
        "2025-10-03",
    );
    let (bill_event, bill_group) = apply(
        &mut kernel,
        &expand_recurring_bill(&checking, &expense(&books.utilities)).expect("bill"),
    );
    let (div_event, div_group) = apply(
        &mut kernel,
        &expand_dividend(&savings, &income(&books.interest)).expect("dividend"),
    );
    let replacement = expand_transfer(&[checking, savings]).expect("transfer");
    let full = CorrectionCommit {
        target_event_id: bill_event.clone(),
        also_reverse: vec![div_event.clone()],
        replacement: replacement.clone(),
    };
    let stale = correct::correct(&mut kernel, 0, &full).expect_err("stale");
    assert_eq!(stale.code, "StaleRevision");
    assert_eq!(stale.message, "code=StaleRevision");
    let rev = must(kernel.revision());
    let partial = CorrectionCommit {
        target_event_id: bill_event.clone(),
        also_reverse: Vec::new(),
        replacement,
    };
    let err = correct::correct(&mut kernel, rev, &partial).expect_err("partial");
    assert_eq!(err.code, "TransitiveInvalid");
    assert_eq!(err.message, "code=TransitiveInvalid");
    assert!(!err.message.contains("synthetic"));
    assert!(!err.message.contains("5000"));
    let conn = db(&dir);
    assert_eq!(
        text(
            &conn,
            "SELECT state FROM settlement_group_current WHERE group_id = ?1",
            &bill_group
        ),
        "reconciled"
    );
    assert_eq!(
        text(
            &conn,
            "SELECT state FROM settlement_group_current WHERE group_id = ?1",
            &div_group
        ),
        "reconciled"
    );
    assert!(optional_text(
        &conn,
        "SELECT superseded_by FROM accounting_events WHERE id = ?1",
        &bill_event
    )
    .is_none());
    drop(conn);
    assert_eq!(must(kernel.revision()), rev);

    let done = correct::correct(&mut kernel, rev, &full).expect("correct");
    assert_eq!(done.retired_event_ids, vec![div_event.clone()]);
    assert_eq!(done.dissolved_group_ids, {
        let mut ids = vec![bill_group.clone(), div_group.clone()];
        ids.sort();
        ids
    });
    let conn = db(&dir);
    assert_eq!(kind_at(&conn, done.seq), "correct");
    assert_eq!(
        text(
            &conn,
            "SELECT state FROM settlement_group_current WHERE group_id = ?1",
            &bill_group
        ),
        "dissolved"
    );
    assert_eq!(
        text(
            &conn,
            "SELECT state FROM settlement_group_current WHERE group_id = ?1",
            &div_group
        ),
        "dissolved"
    );
    assert_eq!(
        text(
            &conn,
            "SELECT state FROM settlement_group_current WHERE group_id = ?1",
            &done.group_id
        ),
        "reconciled"
    );
    let reversal = text(
        &conn,
        "SELECT superseded_by FROM accounting_events WHERE id = ?1",
        &bill_event,
    );
    assert_eq!(
        text(
            &conn,
            "SELECT reverses_id FROM accounting_events WHERE id = ?1",
            &reversal
        ),
        bill_event
    );
    assert_eq!(
        text(
            &conn,
            "SELECT effective_date FROM accounting_events WHERE id = ?1",
            &bill_event
        ),
        text(
            &conn,
            "SELECT effective_date FROM accounting_events WHERE id = ?1",
            &reversal
        )
    );
    assert_eq!(count_all(&conn, "SELECT count(*) FROM register_events"), 1);
    assert_eq!(
        count_all(&conn, "SELECT count(*) FROM accounting_events"),
        5
    );
    let nets: i64 = conn
        .query_row(
            "SELECT count(*) FROM (
                SELECT currency FROM journal_postings
                GROUP BY currency
                HAVING sum(CASE side WHEN 'debit' THEN amount_minor ELSE -amount_minor END) <> 0
             )",
            [],
            |row| row.get(0),
        )
        .expect("nets");
    assert_eq!(nets, 0);
    assert_eq!(
        text(
            &conn,
            "SELECT review_state FROM observation_review_state WHERE observation_id = ?1",
            &ids[0]
        ),
        "reconciled"
    );
    assert_eq!(
        text(
            &conn,
            "SELECT review_state FROM observation_review_state WHERE observation_id = ?1",
            &ids[1]
        ),
        "reconciled"
    );
    drop(conn);
    let report = worklist::load(&kernel, &[], Some("2025-10")).expect("strip");
    assert!(report.strip.holds(report.rows.len()));
    assert_eq!(report.strip.reconciled, 2);
    assert_eq!(report.strip.voided, 0);
    let rev = must(kernel.revision());
    let doctor = kernel.doctor(Some(rev)).expect("doctor");
    assert_eq!(
        doctor.exit_status,
        0,
        "{:?}",
        doctor
            .findings
            .iter()
            .map(|f| f.check_id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn correct_replaces_a_card_purchase_and_a_second_correct_targets_the_replacement() {
    let dir = scratch("recat");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    let ids = import(
        &mut kernel,
        &books.feed,
        vec![row(
            &books.card_fin,
            "card-buy",
            "outflow",
            4_200,
            "2025-10-04",
            3,
        )],
    );
    let card = leg(
        &ids[0],
        &books.card_fin,
        &books.card,
        "credit_card",
        "outflow",
        4_200,
        "2025-10-04",
    );
    let (event_id, group_id) = apply(
        &mut kernel,
        &expand_card_purchase(&card, &expense(&books.groceries)).expect("purchase"),
    );
    let dining = expand_card_purchase(&card, &expense(&books.dining)).expect("dining");
    let rev = must(kernel.revision());
    let done = correct::correct(
        &mut kernel,
        rev,
        &CorrectionCommit {
            target_event_id: event_id.clone(),
            also_reverse: Vec::new(),
            replacement: dining,
        },
    )
    .expect("recategorize");
    assert_eq!(done.dissolved_group_ids, vec![group_id.clone()]);
    let conn = db(&dir);
    let reversal = text(
        &conn,
        "SELECT superseded_by FROM accounting_events WHERE id = ?1",
        &event_id,
    );
    drop(conn);
    let rev = must(kernel.revision());
    let again = correct::correct(
        &mut kernel,
        rev,
        &CorrectionCommit {
            target_event_id: reversal.clone(),
            also_reverse: Vec::new(),
            replacement: expand_card_purchase(&card, &expense(&books.groceries)).expect("back"),
        },
    )
    .expect_err("reversal");
    assert_eq!(again.code, "ReversalTargetInvalid");
    assert_eq!(must(kernel.revision()), done.seq);
    let second = correct::correct(
        &mut kernel,
        done.seq,
        &CorrectionCommit {
            target_event_id: done.replacement_event_id.clone(),
            also_reverse: Vec::new(),
            replacement: expand_card_purchase(&card, &expense(&books.groceries)).expect("back"),
        },
    )
    .expect("second");
    let conn = db(&dir);
    assert_eq!(count_all(&conn, "SELECT count(*) FROM register_events"), 1);
    assert_eq!(
        count_id(
            &conn,
            "SELECT count(*) FROM register_events WHERE id = ?1",
            &second.replacement_event_id
        ),
        1
    );
    assert!(optional_text(
        &conn,
        "SELECT superseded_by FROM accounting_events WHERE id = ?1",
        &done.replacement_event_id
    )
    .is_some());
    assert_eq!(
        text(
            &conn,
            "SELECT review_state FROM observation_review_state WHERE observation_id = ?1",
            &ids[0]
        ),
        "reconciled"
    );
}

#[test]
fn void_writes_a_tombstone_and_restore_writes_nothing() {
    let dir = scratch("void");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    let ids = import(
        &mut kernel,
        &books.feed,
        vec![
            open_card(&books),
            row(
                &books.card_fin,
                "card-left",
                "outflow",
                1_200,
                "2025-10-06",
                5,
            ),
            row(
                &books.card_fin,
                "card-right",
                "outflow",
                1_300,
                "2025-10-07",
                6,
            ),
            row(
                &books.card_fin,
                "card-only",
                "outflow",
                1_400,
                "2025-10-08",
                7,
            ),
            row(
                &books.card_fin,
                "card-buy",
                "outflow",
                4_200,
                "2025-10-09",
                8,
            ),
        ],
    );
    let open_id = ids[0].clone();
    let left = ids[1].clone();
    let right = ids[2].clone();
    let only = ids[3].clone();
    let bought = ids[4].clone();
    let pair = draft_group(&mut kernel, &[(&left, "left"), (&right, "right")]);
    let alone = draft_group(&mut kernel, &[(&only, "only")]);
    let card = leg(
        &bought,
        &books.card_fin,
        &books.card,
        "credit_card",
        "outflow",
        4_200,
        "2025-10-09",
    );
    let (event_id, group_id) = apply(
        &mut kernel,
        &expand_card_purchase(&card, &expense(&books.groceries)).expect("purchase"),
    );
    let events_before = count_all(&db(&dir), "SELECT count(*) FROM accounting_events");

    let rev = must(kernel.revision());
    let refused = correct::void(&mut kernel, rev, &bought, "duplicate").expect_err("reconciled");
    assert_eq!(refused.code, "void_reconciled");
    assert_eq!(refused.message, "code=InvalidShape");
    assert_eq!(must(kernel.revision()), rev);
    let bad = correct::void(&mut kernel, rev, &open_id, "because").expect_err("reason");
    assert_eq!(bad.code, "void_reason");
    assert_eq!(must(kernel.revision()), rev);

    let tombstone = correct::void(&mut kernel, rev, &open_id, "duplicate").expect("void");
    assert_eq!(tombstone.reason, "duplicate");
    assert!(tombstone.dissolved_drafts.is_empty());
    let kept =
        correct::void(&mut kernel, tombstone.seq, &left, "extraction_error").expect("redraft");
    assert_eq!(kept.redrafted_drafts, vec![pair.clone()]);
    let gone = correct::void(&mut kernel, kept.seq, &only, "other").expect("dissolve");
    assert_eq!(gone.dissolved_drafts, vec![alone.clone()]);

    let conn = db(&dir);
    assert_eq!(
        count_all(&conn, "SELECT count(*) FROM accounting_events"),
        events_before
    );
    assert_eq!(
        count_id(
            &conn,
            "SELECT count(*) FROM observation_voids WHERE observation_id = ?1",
            &open_id
        ),
        1
    );
    assert_eq!(
        text(
            &conn,
            "SELECT reason FROM observation_voids WHERE observation_id = ?1",
            &open_id
        ),
        "duplicate"
    );
    assert!(optional_text(
        &conn,
        "SELECT review_state FROM observation_review_state WHERE observation_id = ?1",
        &open_id
    )
    .is_none());
    assert_eq!(
        text(
            &conn,
            "SELECT state FROM settlement_group_current WHERE group_id = ?1",
            &pair
        ),
        "draft"
    );
    let remaining: String = conn
        .query_row(
            "SELECT dp.observation_id
             FROM settlement_group_current g
             JOIN settlement_group_states s ON s.group_id = g.group_id AND s.seq = g.seq
             JOIN settlement_draft_participants dp ON dp.group_state_id = s.id
             WHERE g.group_id = ?1",
            [&pair],
            |row| row.get(0),
        )
        .expect("member");
    assert_eq!(remaining, right);
    assert_eq!(
        text(
            &conn,
            "SELECT state FROM settlement_group_current WHERE group_id = ?1",
            &alone
        ),
        "dissolved"
    );
    assert!(optional_text(
        &conn,
        "SELECT superseded_by FROM accounting_events WHERE id = ?1",
        &event_id
    )
    .is_none());
    assert_eq!(
        text(
            &conn,
            "SELECT state FROM settlement_group_current WHERE group_id = ?1",
            &group_id
        ),
        "reconciled"
    );
    drop(conn);

    let rev = must(kernel.revision());
    let again = correct::void(&mut kernel, rev, &open_id, "duplicate").expect_err("twice");
    assert_eq!(again.code, "ObservationAlreadyVoided");
    let before = must(kernel.revision());
    let restore = correct::restore(&kernel, &open_id).expect_err("restore");
    assert_eq!(restore.code, "restore_disabled");
    assert_eq!(restore.message, "code=InvalidShape");
    assert_eq!(must(kernel.revision()), before);
    let live = correct::restore(&kernel, &right).expect_err("live");
    assert_eq!(live.code, "restore_disabled");
    assert_eq!(must(kernel.revision()), before);

    let rev = must(kernel.revision());
    let mut tx = must(kernel.begin_transaction(Some(rev)));
    let outcome = must(tx.import_observations(ImportBatch {
        feed_id: books.feed.clone(),
        importer_id: "synthetic".to_string(),
        importer_version: "1".to_string(),
        document_id: None,
        rows: vec![open_card(&books)],
    }));
    let sealed = must(tx.commit());
    assert!(sealed.noop);
    assert_eq!(outcome.inserted, 0);
    assert_eq!(outcome.revised, 0);
    assert_eq!(
        count_id(
            &db(&dir),
            "SELECT count(*) FROM observation_voids WHERE observation_id = ?1",
            &open_id
        ),
        1
    );

    let report = worklist::load(&kernel, &[], Some("2025-10")).expect("strip");
    assert!(report.strip.holds(report.rows.len()));
    assert_eq!(report.strip.voided, 3);
    assert_eq!(lane(&report, &open_id), "voided");
    assert_eq!(lane(&report, &right), "interpreted");
    assert_eq!(lane(&report, &bought), "reconciled");
    let json = worklist::to_json(&report).to_string();
    assert!(!json.contains("synthetic"));
    assert!(!json.contains("4200"));
    let _kept: VoidOutcome = tombstone;
}

fn draft_group(kernel: &mut Kernel, members: &[(&str, &str)]) -> String {
    let rev = must(kernel.revision());
    let set = ChangeSet {
        recipe_id: CARD_PURCHASE,
        recipe_version: VERSION,
        settlement_instance_id: None,
        half: None,
        groups: vec![PlannedGroup {
            role: "card_purchase".to_string(),
            state: PlanState::Draft,
            effective_date: "2025-10-06".to_string(),
            description: "card_purchase".to_string(),
            postings: Vec::new(),
            links: Vec::new(),
            refund: None,
            members: members
                .iter()
                .map(|(id, role)| PlannedMember::Observation {
                    role: (*role).to_string(),
                    observation_id: (*id).to_string(),
                })
                .collect(),
        }],
    };
    let applied = must(commit_recipe(kernel, rev, &set));
    assert!(applied.groups[0].event_id.is_none());
    applied.groups[0].group_id.clone()
}

fn open_card(books: &Books) -> ObservationInput {
    row(
        &books.card_fin,
        "card-open",
        "outflow",
        1_100,
        "2025-10-05",
        4,
    )
}

fn lane<'a>(report: &'a worklist::WorklistReport, id: &str) -> &'a str {
    report
        .rows
        .iter()
        .find(|row| row.id == id)
        .expect("row")
        .lane
}
