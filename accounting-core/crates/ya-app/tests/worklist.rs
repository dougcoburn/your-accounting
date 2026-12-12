//! Slice 5 worklist. Synthetic rows only. The report has no descriptions or amounts.

use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::{
    AccountType, DraftGroup, FinancialKind, FixedClock, GroupMember, ImportBatch, Kernel,
    LedgerKind, NewEntity, NewFeed, NewFinancialAccount, NewLedgerAccount, ObservationImport,
    ObservationInput, SequenceIds, TrackingMode,
};
use accounting_recipes::v2::{
    commit_recipe, expand_card_purchase, recipes_participant, CategoryAccount, Leg, CARD_PURCHASE,
    TRANSFER, VERSION,
};
use ya_app::worklist::{self, WorklistReport};

const WHEN: &str = "2026-12-12T00:00:00Z";

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ya-worklist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("tmp");
        Self(dir)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open(dir: &Path) -> Kernel {
    let evidence = dir.join("evidence");
    fs::create_dir_all(&evidence).expect("evidence");
    let import = ObservationImport::new(&evidence);
    Kernel::open_with(
        dir.join("entity.sqlite"),
        Box::new(FixedClock {
            timestamp: WHEN.to_string(),
        }),
        Box::new(SequenceIds::new()),
        "u34",
        vec![import.participant(), recipes_participant()],
    )
    .expect("open")
}

fn account(
    tx: &mut accounting_kernel::v2::Transaction<'_>,
    name: &str,
    kind: FinancialKind,
) -> String {
    tx.create_financial_account(NewFinancialAccount {
        id: None,
        name: name.to_string(),
        kind,
        currency: "USD".to_string(),
        tracking_mode: TrackingMode::Transparent,
        institution: None,
        last4: Some("2210".to_string()),
    })
    .expect("account")
}

fn ledger(
    tx: &mut accounting_kernel::v2::Transaction<'_>,
    name: &str,
    financial: Option<&str>,
    account_type: AccountType,
    kind: LedgerKind,
) -> String {
    tx.create_ledger_account(NewLedgerAccount {
        id: None,
        financial_account_id: financial.map(str::to_string),
        account_type,
        kind,
        parent_id: None,
        name: name.to_string(),
    })
    .expect("ledger")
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
        description: String::new(),
        row_hash: format!("{n:02x}").repeat(32),
        payload_json: "{}".to_string(),
        corroborates_id: None,
    }
}

fn holds(kernel: &Kernel, hint: &str) -> WorklistReport {
    worklist::load(kernel, &[hint.to_string()], None).expect("strip sums")
}

#[test]
fn strip_sums_hold_after_each_review_change() {
    let tmp = Tmp::new();
    let mut kernel = open(tmp.0.as_path());
    let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
    tx.create_entity(NewEntity {
        id: None,
        party_id: None,
        name: "Acme Corp".to_string(),
    })
    .expect("entity");
    let hint = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "monarch_csv".to_string(),
            name: "Hints".to_string(),
        })
        .expect("hint feed");
    let feed = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: "Statements".to_string(),
        })
        .expect("statement feed");
    let checking = account(&mut tx, "Pebble Checking", FinancialKind::Checking);
    let savings = account(&mut tx, "Pebble Savings", FinancialKind::Savings);
    let card = account(&mut tx, "Pebble Card", FinancialKind::CreditCard);
    let brokerage = account(&mut tx, "Northwind Brokerage", FinancialKind::Brokerage);
    let loan = account(&mut tx, "Northwind Loan", FinancialKind::Loan);
    let card_ledger = ledger(
        &mut tx,
        "Pebble Card",
        Some(&card),
        AccountType::Liability,
        LedgerKind::Card,
    );
    let groceries = ledger(
        &mut tx,
        "Groceries",
        None,
        AccountType::Expense,
        LedgerKind::Category,
    );
    tx.register_recipe(TRANSFER, VERSION).expect("transfer");
    tx.register_recipe(CARD_PURCHASE, VERSION)
        .expect("purchase");
    tx.commit().expect("setup");

    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    let imported = tx
        .import_observations(ImportBatch {
            feed_id: feed,
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![
                row(&brokerage, "row-a", "outflow", 5_000, "2025-10-02", 1),
                row(&checking, "row-b", "outflow", 4_200, "2025-10-04", 2),
                row(&card, "row-c", "inflow", 4_200, "2025-10-04", 3),
                row(&card, "row-d", "outflow", 1_800, "2025-10-05", 4),
                row(&checking, "row-e", "inflow", 900, "2025-10-08", 5),
                row(&loan, "row-g", "outflow", 2_500, "2025-10-11", 6),
                row(&checking, "row-j", "outflow", 3_000, "2025-10-12", 7),
                row(&savings, "row-k", "inflow", 3_000, "2025-10-12", 8),
                row(&card, "row-m", "outflow", 700, "2025-10-13", 9),
                row(&card, "row-l", "outflow", 2_200, "2025-10-14", 10),
                row(&brokerage, "row-n", "outflow", 1_100, "2025-11-02", 11),
            ],
        })
        .expect("import");
    let hinted = tx
        .import_observations(ImportBatch {
            feed_id: hint.clone(),
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![row(&checking, "row-f", "outflow", 4_200, "2025-10-04", 12)],
        })
        .expect("hint");
    tx.commit().expect("import commit");
    let ids = imported.observation_ids;
    let hint_id = hinted.observation_ids[0].clone();
    let (a, b, c, d, e, g, j, k, m, l, n) = (
        ids[0].clone(),
        ids[1].clone(),
        ids[2].clone(),
        ids[3].clone(),
        ids[4].clone(),
        ids[5].clone(),
        ids[6].clone(),
        ids[7].clone(),
        ids[8].clone(),
        ids[9].clone(),
        ids[10].clone(),
    );
    holds(&kernel, &hint);

    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    tx.void_observation(&e, "duplicate").expect("void");
    tx.commit().expect("void commit");
    holds(&kernel, &hint);

    let rev = kernel.revision().expect("rev");
    let mut tx = kernel.begin_transaction(Some(rev)).expect("begin");
    tx.draft_group(DraftGroup {
        id: None,
        recipe_id: TRANSFER.to_string(),
        recipe_version: VERSION.to_string(),
        recipe_instance_id: None,
        members: vec![
            GroupMember::Observation {
                role: "outflow".to_string(),
                observation_id: g.clone(),
            },
            GroupMember::Expected {
                role: "inflow".to_string(),
                expected_json: r#"{"slot":"inflow"}"#.to_string(),
            },
        ],
    })
    .expect("blocked");
    tx.draft_group(DraftGroup {
        id: None,
        recipe_id: TRANSFER.to_string(),
        recipe_version: VERSION.to_string(),
        recipe_instance_id: None,
        members: vec![
            GroupMember::Observation {
                role: "outflow".to_string(),
                observation_id: j.clone(),
            },
            GroupMember::Observation {
                role: "inflow".to_string(),
                observation_id: k.clone(),
            },
        ],
    })
    .expect("ready");
    tx.draft_group(DraftGroup {
        id: None,
        recipe_id: CARD_PURCHASE.to_string(),
        recipe_version: VERSION.to_string(),
        recipe_instance_id: None,
        members: vec![GroupMember::Observation {
            role: "outflow".to_string(),
            observation_id: m.clone(),
        }],
    })
    .expect("draft");
    tx.commit().expect("drafts");
    holds(&kernel, &hint);

    let rev = kernel.revision().expect("rev");
    let set = expand_card_purchase(
        &Leg {
            observation_id: l.clone(),
            financial_account_id: card,
            ledger_account_id: card_ledger,
            account_kind: "credit_card".to_string(),
            tracking_mode: "transparent".to_string(),
            direction: "outflow".to_string(),
            amount_minor: 2_200,
            currency: "USD".to_string(),
            occurred_date: "2025-10-14".to_string(),
        },
        &CategoryAccount {
            ledger_account_id: groceries,
            account_type: "expense".to_string(),
        },
    )
    .expect("expand");
    commit_recipe(&mut kernel, rev, &set).expect("reconcile");
    let report = holds(&kernel, &hint);

    assert!(report.strip.holds(report.rows.len()));
    assert!(report.groups.holds());
    assert_eq!(report.strip.unassigned, 2);
    assert_eq!(report.strip.suggested, 3);
    assert_eq!(report.strip.interpreted, 4);
    assert_eq!(report.strip.draft, 1);
    assert_eq!(report.strip.needs_answer, 0);
    assert_eq!(report.strip.blocked, 1);
    assert_eq!(report.strip.ready, 2);
    assert_eq!(report.strip.reconciled, 1);
    assert_eq!(report.strip.voided, 1);
    assert_eq!(report.strip.observation_total(), 11);
    assert_eq!(report.groups.suggested, 2);
    assert_eq!(report.groups.interpreted, 3);
    assert_eq!(report.groups.draft, 1);
    assert_eq!(report.groups.blocked, 1);
    assert_eq!(report.groups.ready, 1);
    assert_eq!(report.groups.reconciled, 1);
    assert_eq!(report.groups.open_partial_groups, 1);
    assert_eq!(report.groups.expected_slots, 1);
    assert_eq!(report.as_of.rules_version, VERSION);
    assert_eq!(report.as_of.recorded_at.as_deref(), Some(WHEN));
    assert!(report.rows.iter().all(|row| row.id != hint_id));

    let lane = |id: &str| {
        report
            .rows
            .iter()
            .find(|row| row.id == id)
            .unwrap_or_else(|| panic!("missing row"))
    };
    assert_eq!(lane(&a).lane, "unassigned");
    assert_eq!(lane(&n).lane, "unassigned");
    assert_eq!(lane(&b).lane, "suggested");
    assert_eq!(lane(&b).recipe_id.as_deref(), Some("card_payoff"));
    assert_eq!(lane(&c).recipe_id.as_deref(), Some("card_payoff"));
    assert_eq!(lane(&d).recipe_id.as_deref(), Some("card_purchase"));
    assert_eq!(lane(&g).substate, Some("blocked"));
    assert_eq!(lane(&j).substate, Some("ready"));
    assert_eq!(lane(&k).substate, Some("ready"));
    assert_eq!(lane(&j).group_id, lane(&k).group_id);
    assert_eq!(lane(&m).substate, Some("draft"));
    assert_eq!(lane(&l).lane, "reconciled");
    assert!(lane(&l).group_id.is_some());
    assert_eq!(lane(&e).lane, "voided");

    let october =
        worklist::load(&kernel, std::slice::from_ref(&hint), Some("2025-10")).expect("october");
    assert!(october.strip.holds(october.rows.len()));
    assert_eq!(october.strip.observation_total(), 10);
    assert_eq!(october.strip.unassigned, 1);
    assert_eq!(october.groups.open_partial_groups, 1);
    let november = worklist::load(&kernel, &[hint], Some("2025-11")).expect("november");
    assert!(november.strip.holds(november.rows.len()));
    assert_eq!(november.strip.unassigned, 1);
    assert_eq!(november.strip.observation_total(), 1);
    assert_eq!(november.groups.open_partial_groups, 0);
    assert_eq!(november.groups.suggested, 0);

    let json = worklist::to_json(&report).to_string();
    for secret in [
        "Pebble",
        "Northwind",
        "row-",
        "5000",
        "4200",
        "1800",
        "2200",
        "2500",
    ] {
        assert!(!json.contains(secret), "{secret} leaked");
    }
}
