//! SQLite acceptance for slice 4. Domain rules are covered in the library tests.
//! These tests commit through `commit_recipe` and read the rows back.

use std::path::{Path, PathBuf};

use accounting_kernel::v2::{
    match_observations, AccountType, Code, FinancialKind, FixedClock, ImportBatch, Kernel,
    LedgerKind, MatchObservation, NewEntity, NewFeed, NewFinancialAccount, NewLedgerAccount,
    ObservationImport, ObservationInput, SequenceIds, TrackingMode, Transaction,
};
use accounting_recipes::v2::{
    cohort_net, commit_recipe, compile_paycheck, expand_card_payoff, expand_card_purchase,
    expand_dividend, expand_recurring_bill, expand_refund, expand_transfer, recipes_participant,
    register_recipe_checks, CategoryAccount, ChangeSet, DeferralAccount, DepositAccount, Leg,
    PaycheckAccounts, PlanState, PlannedGroup, PlannedLink, PlannedPosting, PlannedRefund,
    RecipeFault, RefundTarget, CARD_PURCHASE, REFUND, VERSION,
};
use paystub_adapter::check::{Amount, DepositLeg, PaycheckGrossToNet, YearToDate};
use rusqlite::{params, Connection};

const WHEN: &str = "2026-12-12T00:00:00Z";

struct Books {
    feed: String,
    chk_a_fin: String,
    chk_a: String,
    chk_b_fin: String,
    chk_b: String,
    chk_c_fin: String,
    chk_c: String,
    savings_fin: String,
    savings: String,
    card_fin: String,
    card: String,
    pretax_fin: String,
    pretax: String,
    roth_fin: String,
    roth: String,
    hsa_fin: String,
    hsa: String,
    brokerage_fin: String,
    brokerage: String,
    wages: String,
    fringe_in: String,
    fringe_out: String,
    tax: String,
    benefit: String,
    groceries: String,
    interest: String,
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ya-slice4-{name}-{}", std::process::id()));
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
        "u25",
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
        );
    })
}

fn built(result: Result<ChangeSet, RecipeFault>) -> ChangeSet {
    result.unwrap_or_else(|err| panic!("code={}", err.code))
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
    let chk_a_fin = account(
        &mut tx,
        "Checking 4242",
        FinancialKind::Checking,
        Some("4242"),
    );
    let chk_b_fin = account(
        &mut tx,
        "Checking 1111",
        FinancialKind::Checking,
        Some("1111"),
    );
    let chk_c_fin = account(
        &mut tx,
        "Checking 2222",
        FinancialKind::Checking,
        Some("2222"),
    );
    let savings_fin = account(
        &mut tx,
        "Savings 3333",
        FinancialKind::Savings,
        Some("3333"),
    );
    let card_fin = account(
        &mut tx,
        "Card 3782",
        FinancialKind::CreditCard,
        Some("3782"),
    );
    let pretax_fin = account(&mut tx, "Pretax", FinancialKind::Retirement, None);
    let roth_fin = account(&mut tx, "Roth", FinancialKind::Retirement, None);
    let hsa_fin = account(&mut tx, "HSA", FinancialKind::Hsa, None);
    let brokerage_fin = account(&mut tx, "Brokerage", FinancialKind::Brokerage, None);
    let chk_a = cash(&mut tx, "Checking 4242", &chk_a_fin);
    let chk_b = cash(&mut tx, "Checking 1111", &chk_b_fin);
    let chk_c = cash(&mut tx, "Checking 2222", &chk_c_fin);
    let savings = cash(&mut tx, "Savings 3333", &savings_fin);
    let card = ledger(
        &mut tx,
        "Card 3782",
        Some(&card_fin),
        AccountType::Liability,
        LedgerKind::Card,
    );
    let pretax = ledger(
        &mut tx,
        "Pretax",
        Some(&pretax_fin),
        AccountType::Asset,
        LedgerKind::Investment,
    );
    let roth = ledger(
        &mut tx,
        "Roth",
        Some(&roth_fin),
        AccountType::Asset,
        LedgerKind::Investment,
    );
    let hsa = ledger(
        &mut tx,
        "HSA",
        Some(&hsa_fin),
        AccountType::Asset,
        LedgerKind::Investment,
    );
    let brokerage = ledger(
        &mut tx,
        "Brokerage",
        Some(&brokerage_fin),
        AccountType::Asset,
        LedgerKind::Investment,
    );
    let wages = category(&mut tx, "Wages", AccountType::Income);
    let fringe_in = category(&mut tx, "Fringe income", AccountType::Income);
    let interest = category(&mut tx, "Interest", AccountType::Income);
    let fringe_out = category(&mut tx, "Fringe expense", AccountType::Expense);
    let tax = category(&mut tx, "Tax", AccountType::Expense);
    let benefit = category(&mut tx, "Benefit", AccountType::Expense);
    let groceries = category(&mut tx, "Groceries", AccountType::Expense);
    must(tx.commit());
    Books {
        feed,
        chk_a_fin,
        chk_a,
        chk_b_fin,
        chk_b,
        chk_c_fin,
        chk_c,
        savings_fin,
        savings,
        card_fin,
        card,
        pretax_fin,
        pretax,
        roth_fin,
        roth,
        hsa_fin,
        hsa,
        brokerage_fin,
        brokerage,
        wages,
        fringe_in,
        fringe_out,
        tax,
        benefit,
        groceries,
        interest,
    }
}

fn account(
    tx: &mut Transaction<'_>,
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

fn cash(tx: &mut Transaction<'_>, name: &str, financial: &str) -> String {
    ledger(
        tx,
        name,
        Some(financial),
        AccountType::Asset,
        LedgerKind::Cash,
    )
}

fn ledger(
    tx: &mut Transaction<'_>,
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

fn category(tx: &mut Transaction<'_>, name: &str, account_type: AccountType) -> String {
    ledger(tx, name, None, account_type, LedgerKind::Category)
}

fn obs(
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

fn import(kernel: &mut Kernel, feed: &str, rows: Vec<ObservationInput>) {
    let rev = must(kernel.revision());
    let mut tx = must(kernel.begin_transaction(Some(rev)));
    must(tx.import_observations(ImportBatch {
        feed_id: feed.to_string(),
        importer_id: "synthetic".to_string(),
        importer_version: "1".to_string(),
        document_id: None,
        rows,
    }));
    must(tx.commit());
}

fn apply(kernel: &mut Kernel, set: &ChangeSet) {
    let rev = must(kernel.revision());
    must(commit_recipe(kernel, rev, set));
}

fn db(dir: &Path) -> Connection {
    let conn = Connection::open(dir.join("entity.sqlite")).expect("read");
    conn.busy_timeout(std::time::Duration::from_secs(2))
        .expect("timeout");
    conn
}

fn num(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |row| row.get(0)).expect("query")
}

fn text(conn: &Connection, sql: &str) -> String {
    conn.query_row(sql, [], |row| row.get(0)).expect("query")
}

fn leg(row: &MatchObservation, ledger: &str) -> Leg {
    Leg {
        observation_id: row.id.clone(),
        financial_account_id: row.financial_account_id.clone(),
        ledger_account_id: ledger.to_string(),
        account_kind: row.account_kind.clone(),
        tracking_mode: row.tracking_mode.clone(),
        direction: row.direction.clone(),
        amount_minor: row.amount_minor,
        currency: row.currency.clone(),
        occurred_date: row.occurred_date.clone(),
    }
}

fn by_external<'a>(rows: &'a [MatchObservation], external: &str) -> &'a MatchObservation {
    rows.iter()
        .find(|row| row.external_id == external)
        .expect("row")
}

fn expense(ledger: &str) -> CategoryAccount {
    CategoryAccount {
        ledger_account_id: ledger.to_string(),
        account_type: "expense".to_string(),
    }
}

#[test]
fn at_003_card_payoff_is_one_reconciled_group_without_income_or_expense() {
    let dir = scratch("payoff");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    import(
        &mut kernel,
        &books.feed,
        vec![
            obs(&books.chk_a_fin, "out", "outflow", 50_000, "2025-09-01", 1),
            obs(&books.card_fin, "in", "inflow", 50_000, "2025-09-02", 2),
        ],
    );
    let rows = must(match_observations(&kernel, &[]));
    let set = built(expand_card_payoff(&[
        leg(by_external(&rows, "out"), &books.chk_a),
        leg(by_external(&rows, "in"), &books.card),
    ]));
    apply(&mut kernel, &set);
    let conn = db(&dir);
    assert_eq!(num(&conn, "SELECT count(*) FROM accounting_events"), 1);
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM journal_postings p
             JOIN ledger_accounts a ON a.id = p.ledger_account_id
             WHERE a.account_type IN ('income','expense')"
        ),
        0
    );
    assert_eq!(num(&conn, "SELECT count(*) FROM posting_observations"), 2);
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM settlement_group_current WHERE state = 'reconciled'"
        ),
        1
    );
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM accounting_events WHERE recipe_instance_id IS NOT NULL"
        ),
        0
    );
    assert_eq!(
        text(&conn, "SELECT recipe_id FROM accounting_events"),
        "card_payoff"
    );
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM journal_postings p
             JOIN ledger_accounts a ON a.id = p.ledger_account_id
             WHERE a.kind = 'clearing'"
        ),
        0
    );
}

#[test]
fn own_account_transfer_bill_and_dividend_commit_without_clearing() {
    let dir = scratch("shapes");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    import(
        &mut kernel,
        &books.feed,
        vec![
            obs(
                &books.chk_a_fin,
                "move-out",
                "outflow",
                40_000,
                "2025-09-03",
                1,
            ),
            obs(
                &books.savings_fin,
                "move-in",
                "inflow",
                40_000,
                "2025-09-04",
                2,
            ),
            obs(&books.chk_b_fin, "bill", "outflow", 4_000, "2025-09-05", 3),
            obs(
                &books.brokerage_fin,
                "div",
                "inflow",
                2_500,
                "2025-09-06",
                4,
            ),
        ],
    );
    let rows = must(match_observations(&kernel, &[]));
    apply(
        &mut kernel,
        &built(expand_transfer(&[
            leg(by_external(&rows, "move-out"), &books.chk_a),
            leg(by_external(&rows, "move-in"), &books.savings),
        ])),
    );
    let rows = must(match_observations(&kernel, &[]));
    apply(
        &mut kernel,
        &built(expand_recurring_bill(
            &leg(by_external(&rows, "bill"), &books.chk_b),
            &expense(&books.groceries),
        )),
    );
    let rows = must(match_observations(&kernel, &[]));
    apply(
        &mut kernel,
        &built(expand_dividend(
            &leg(by_external(&rows, "div"), &books.brokerage),
            &CategoryAccount {
                ledger_account_id: books.interest.clone(),
                account_type: "income".to_string(),
            },
        )),
    );
    let conn = db(&dir);
    assert_eq!(num(&conn, "SELECT count(*) FROM accounting_events"), 3);
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM settlement_group_current WHERE state = 'reconciled'"
        ),
        3
    );
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM journal_postings p
             JOIN ledger_accounts a ON a.id = p.ledger_account_id WHERE a.kind = 'clearing'"
        ),
        0
    );
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM accounting_events WHERE instr(description, ' ') > 0"
        ),
        0
    );
}

#[test]
fn at_012_a_later_recipe_version_does_not_rewrite_the_stored_event() {
    let dir = scratch("version");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    import(
        &mut kernel,
        &books.feed,
        vec![obs(
            &books.card_fin,
            "buy",
            "outflow",
            10_000,
            "2025-09-15",
            1,
        )],
    );
    let rows = must(match_observations(&kernel, &[]));
    let set = built(expand_card_purchase(
        &leg(by_external(&rows, "buy"), &books.card),
        &expense(&books.groceries),
    ));
    assert_eq!(set.recipe_version, VERSION);
    apply(&mut kernel, &set);
    let rev = must(kernel.revision());
    let mut tx = must(kernel.begin_transaction(Some(rev)));
    must(tx.register_recipe(CARD_PURCHASE, "2"));
    must(tx.commit());
    let conn = db(&dir);
    assert_eq!(
        text(&conn, "SELECT recipe_version FROM accounting_events"),
        VERSION
    );
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM recipes WHERE id = 'card_purchase' AND version = '2'"
        ),
        1
    );
}

#[test]
fn at_017_a_linked_refund_stays_in_its_own_month_and_doctor_stays_quiet() {
    let dir = scratch("refund");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    import(
        &mut kernel,
        &books.feed,
        vec![obs(
            &books.card_fin,
            "buy",
            "outflow",
            10_000,
            "2025-09-15",
            1,
        )],
    );
    let rows = must(match_observations(&kernel, &[]));
    apply(
        &mut kernel,
        &built(expand_card_purchase(
            &leg(by_external(&rows, "buy"), &books.card),
            &expense(&books.groceries),
        )),
    );
    import(
        &mut kernel,
        &books.feed,
        vec![obs(
            &books.card_fin,
            "back",
            "inflow",
            10_000,
            "2025-10-02",
            2,
        )],
    );
    let purchase = text(
        &db(&dir),
        "SELECT p.id FROM journal_postings p
         JOIN accounting_events e ON e.id = p.event_id
         JOIN ledger_accounts a ON a.id = p.ledger_account_id
         WHERE e.recipe_id = 'card_purchase' AND a.account_type = 'expense' AND p.side = 'debit'",
    );
    let rows = must(match_observations(&kernel, &[]));
    let set = built(expand_refund(
        &leg(by_external(&rows, "back"), &books.card),
        &expense(&books.groceries),
        Some(&RefundTarget {
            purchase_posting_id: purchase,
            purchase_amount_minor: 10_000,
            already_linked_minor: 0,
        }),
    ));
    apply(&mut kernel, &set);
    let conn = db(&dir);
    let mut months = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT substr(e.effective_date, 1, 7),
                        sum(CASE WHEN p.side = 'debit' THEN p.amount_minor ELSE -p.amount_minor END)
                 FROM journal_postings p
                 JOIN accounting_events e ON e.id = p.event_id
                 JOIN ledger_accounts a ON a.id = p.ledger_account_id
                 WHERE a.account_type = 'expense'
                 GROUP BY 1 ORDER BY 1",
            )
            .expect("months");
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .expect("map");
        for row in rows {
            months.push(row.expect("month"));
        }
    }
    assert_eq!(
        months,
        vec![
            ("2025-09".to_string(), 10_000),
            ("2025-10".to_string(), -10_000)
        ]
    );
    assert_eq!(
        text(
            &conn,
            "SELECT effective_date FROM accounting_events WHERE recipe_id = 'card_purchase'"
        ),
        "2025-09-15"
    );
    let linked = num(
        &conn,
        "SELECT coalesce(sum(amount_minor), 0) FROM refund_links",
    );
    assert_eq!(cohort_net(10_000, linked), Some(0));
    let rev = must(kernel.revision());
    let report = must(kernel.doctor(Some(rev)));
    assert_eq!(report.exit_status, 0);
    assert!(report
        .findings
        .iter()
        .all(|finding| finding.check_id != "recipes.refund_cap"));
}

#[test]
fn at_018_an_over_cap_refund_writes_nothing_and_a_lie_rolls_back() {
    let dir = scratch("cap");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    import(
        &mut kernel,
        &books.feed,
        vec![obs(
            &books.card_fin,
            "buy",
            "outflow",
            10_000,
            "2025-09-15",
            1,
        )],
    );
    let rows = must(match_observations(&kernel, &[]));
    apply(
        &mut kernel,
        &built(expand_card_purchase(
            &leg(by_external(&rows, "buy"), &books.card),
            &expense(&books.groceries),
        )),
    );
    let before = must(kernel.revision());
    let err = expand_refund(
        &Leg {
            observation_id: "not-written".to_string(),
            financial_account_id: books.card_fin.clone(),
            ledger_account_id: books.card.clone(),
            account_kind: "credit_card".to_string(),
            tracking_mode: "transparent".to_string(),
            direction: "inflow".to_string(),
            amount_minor: 11_000,
            currency: "USD".to_string(),
            occurred_date: "2025-10-02".to_string(),
        },
        &expense(&books.groceries),
        Some(&RefundTarget {
            purchase_posting_id: "01ARZ3NDEKTSV4RRFFQ69G0001".to_string(),
            purchase_amount_minor: 10_000,
            already_linked_minor: 0,
        }),
    )
    .expect_err("cap");
    assert_eq!(err.code, "refund_cap");
    assert_eq!(must(kernel.revision()), before);
    assert_eq!(num(&db(&dir), "SELECT count(*) FROM accounting_events"), 1);

    import(
        &mut kernel,
        &books.feed,
        vec![obs(
            &books.card_fin,
            "back",
            "inflow",
            15_000,
            "2025-10-02",
            2,
        )],
    );
    let purchase = text(
        &db(&dir),
        "SELECT p.id FROM journal_postings p
         JOIN accounting_events e ON e.id = p.event_id
         WHERE e.recipe_id = 'card_purchase' AND p.side = 'debit'",
    );
    let rows = must(match_observations(&kernel, &[]));
    let back = by_external(&rows, "back");
    let lying = ChangeSet {
        recipe_id: REFUND,
        recipe_version: VERSION,
        settlement_instance_id: None,
        half: None,
        groups: vec![PlannedGroup {
            role: "refund".to_string(),
            state: PlanState::Reconcile,
            effective_date: "2025-10-02".to_string(),
            description: "refund".to_string(),
            postings: vec![
                PlannedPosting {
                    ledger_account_id: books.card.clone(),
                    currency: "USD".to_string(),
                    side: accounting_kernel::v2::Side::Debit,
                    amount_minor: 15_000,
                    party_id: None,
                },
                PlannedPosting {
                    ledger_account_id: books.groceries.clone(),
                    currency: "USD".to_string(),
                    side: accounting_kernel::v2::Side::Credit,
                    amount_minor: 15_000,
                    party_id: None,
                },
            ],
            links: vec![PlannedLink {
                line_index: 0,
                observation_id: back.id.clone(),
            }],
            refund: Some(PlannedRefund {
                line_index: 1,
                purchase_posting_id: purchase,
                amount_minor: 15_000,
                purchase_amount_minor: 20_000,
                already_linked_minor: 0,
            }),
            members: Vec::new(),
        }],
    };
    let rev = must(kernel.revision());
    let err = commit_recipe(&mut kernel, rev, &lying).expect_err("trigger");
    assert_eq!(err.code, Code::RefundCapExceeded);
    assert_eq!(must(kernel.revision()), rev);
    assert_eq!(num(&db(&dir), "SELECT count(*) FROM accounting_events"), 1);
    assert_eq!(num(&db(&dir), "SELECT count(*) FROM refund_links"), 0);
    assert_eq!(
        text(&db(&dir), "SELECT effective_date FROM accounting_events"),
        "2025-09-15"
    );
}

#[test]
fn at_019_a_mapped_paycheck_commits_every_line_on_the_pay_date() {
    let dir = scratch("pay");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    import_paycheck(&mut kernel, &books, true);
    let rows = must(match_observations(&kernel, &[]));
    let set = built(compile_paycheck(
        &paycheck_input(),
        &paycheck_accounts(&books),
        &rows,
    ));
    assert!(set
        .groups
        .iter()
        .all(|group| group.state == PlanState::Reconcile));
    apply(&mut kernel, &set);
    let conn = db(&dir);
    assert_eq!(wage_credits(&conn, &books.wages), 200_000);
    assert_eq!(wage_credits(&conn, &books.fringe_in), 5_000);
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM settlement_group_current WHERE state = 'reconciled'"
        ),
        7
    );
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM settlement_group_current WHERE state = 'draft'"
        ),
        0
    );
    assert_eq!(
        num(&conn, "SELECT count(DISTINCT recipe_instance_id) FROM settlement_groups WHERE recipe_id = 'paycheck'"),
        1
    );
    assert_eq!(
        num(&conn, "SELECT count(*) FROM accounting_events WHERE recipe_id = 'paycheck' AND recipe_instance_id IS NOT NULL"),
        0
    );
    assert_eq!(
        text(
            &conn,
            "SELECT effective_date FROM accounting_events WHERE description = 'net_pay'"
        ),
        "2025-10-15"
    );
    assert_eq!(
        text(
            &conn,
            "SELECT effective_date FROM accounting_events WHERE description = 'tax_federal'"
        ),
        "2025-10-15"
    );
    let pretax_posted = conn
        .query_row(
            "SELECT count(*) FROM journal_postings WHERE ledger_account_id = ?1",
            params![books.pretax],
            |row| row.get::<_, i64>(0),
        )
        .expect("pretax");
    let roth_posted = conn
        .query_row(
            "SELECT count(*) FROM journal_postings WHERE ledger_account_id = ?1",
            params![books.roth],
            |row| row.get::<_, i64>(0),
        )
        .expect("roth");
    assert_eq!(pretax_posted, 1);
    assert_eq!(roth_posted, 1);
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM journal_postings p JOIN ledger_accounts a ON a.id = p.ledger_account_id WHERE a.kind = 'clearing'"
        ),
        0
    );
    assert_eq!(num(&conn, "SELECT count(*) FROM posting_observations"), 7);
}

#[test]
fn at_020_a_missing_employer_hsa_stays_draft_and_october_tax_still_commits() {
    let dir = scratch("hsa");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    import_paycheck(&mut kernel, &books, false);
    let rows = must(match_observations(&kernel, &[]));
    let set = built(compile_paycheck(
        &paycheck_input(),
        &paycheck_accounts(&books),
        &rows,
    ));
    assert_eq!(
        set.groups
            .iter()
            .find(|group| group.role == "hsa_employer")
            .expect("slot")
            .state,
        PlanState::Draft
    );
    apply(&mut kernel, &set);
    let conn = db(&dir);
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM settlement_group_current WHERE state = 'reconciled'"
        ),
        6
    );
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM settlement_group_current WHERE state = 'draft'"
        ),
        1
    );
    assert_eq!(
        text(
            &conn,
            "SELECT expected_json FROM settlement_draft_participants WHERE role = 'hsa_employer'"
        ),
        r#"{"slot":"hsa_employer"}"#
    );
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM settlement_postings sp
             JOIN settlement_group_current c ON c.group_id = sp.group_id
             WHERE c.state = 'draft'"
        ),
        0
    );
    assert_eq!(
        text(
            &conn,
            "SELECT effective_date FROM accounting_events WHERE description = 'tax_federal'"
        ),
        "2025-10-15"
    );
    assert_eq!(wage_credits(&conn, &books.wages), 200_000);
    assert_eq!(wage_credits(&conn, &books.fringe_in), 1_000);
    assert_eq!(
        num(
            &conn,
            "SELECT count(*) FROM journal_postings p JOIN ledger_accounts a ON a.id = p.ledger_account_id WHERE a.kind = 'clearing'"
        ),
        0
    );
}

#[test]
fn match_observations_skip_hint_feeds_and_payroll_cross_check_rows() {
    let dir = scratch("match");
    let mut kernel = open(&dir);
    let books = chart(&mut kernel);
    let rev = must(kernel.revision());
    let mut tx = must(kernel.begin_transaction(Some(rev)));
    let hint = must(tx.ensure_feed(NewFeed {
        id: None,
        kind: "bankstmt_json".to_string(),
        name: "hint".to_string(),
    }));
    let cross = must(tx.ensure_cross_check_account("payroll"));
    must(tx.commit());
    import(
        &mut kernel,
        &books.feed,
        vec![obs(
            &books.chk_a_fin,
            "bank",
            "outflow",
            1_000,
            "2025-10-01",
            1,
        )],
    );
    import(
        &mut kernel,
        &hint,
        vec![obs(
            &books.chk_a_fin,
            "hint",
            "outflow",
            1_000,
            "2025-10-01",
            2,
        )],
    );
    let rev = must(kernel.revision());
    let mut tx = must(kernel.begin_transaction(Some(rev)));
    must(tx.import_observations(ImportBatch {
        feed_id: books.feed.clone(),
        importer_id: "synthetic".to_string(),
        importer_version: "1".to_string(),
        document_id: None,
        rows: vec![ObservationInput {
            id: None,
            external_id: "payroll".to_string(),
            financial_account_id: String::new(),
            cross_check_account_id: Some(cross),
            occurred_date: "2025-10-01".to_string(),
            posted_date: None,
            direction: "inflow".to_string(),
            amount_minor: 1_000,
            currency: "USD".to_string(),
            description: "synthetic".to_string(),
            row_hash: format!("{:02x}", 3u8).repeat(32),
            payload_json: "{}".to_string(),
            corroborates_id: None,
        }],
    }));
    must(tx.commit());
    let hinted = must(match_observations(&kernel, &[hint]));
    assert_eq!(hinted.len(), 1);
    assert_eq!(hinted[0].external_id, "bank");
    let all = must(match_observations(&kernel, &["not-a-ulid".to_string()]));
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|row| row.external_id != "payroll"));
}

fn import_paycheck(kernel: &mut Kernel, books: &Books, employer_hsa: bool) {
    let mut rows = vec![
        obs(&books.chk_a_fin, "dep-a", "inflow", 80_000, "2025-10-16", 1),
        obs(&books.chk_b_fin, "dep-b", "inflow", 50_000, "2025-10-16", 2),
        obs(&books.chk_c_fin, "dep-c", "inflow", 35_000, "2025-10-17", 3),
        obs(
            &books.pretax_fin,
            "pretax",
            "inflow",
            10_000,
            "2025-10-16",
            4,
        ),
        obs(&books.roth_fin, "roth", "inflow", 5_000, "2025-10-16", 5),
        obs(&books.hsa_fin, "hsa-ee", "inflow", 5_000, "2025-10-16", 6),
    ];
    if employer_hsa {
        rows.push(obs(
            &books.hsa_fin,
            "hsa-er",
            "inflow",
            4_000,
            "2025-10-20",
            7,
        ));
    }
    import(kernel, &books.feed, rows);
}

fn paycheck_accounts(books: &Books) -> PaycheckAccounts {
    PaycheckAccounts {
        wages_income_id: books.wages.clone(),
        fringe_income_id: books.fringe_in.clone(),
        fringe_expense_id: books.fringe_out.clone(),
        tax_expense_id: books.tax.clone(),
        benefit_expense_id: books.benefit.clone(),
        deposits: vec![
            DepositAccount {
                last4: "4242".to_string(),
                financial_account_id: books.chk_a_fin.clone(),
                ledger_account_id: books.chk_a.clone(),
            },
            DepositAccount {
                last4: "1111".to_string(),
                financial_account_id: books.chk_b_fin.clone(),
                ledger_account_id: books.chk_b.clone(),
            },
            DepositAccount {
                last4: "2222".to_string(),
                financial_account_id: books.chk_c_fin.clone(),
                ledger_account_id: books.chk_c.clone(),
            },
        ],
        pre_tax_401k: Some(DeferralAccount {
            financial_account_id: books.pretax_fin.clone(),
            ledger_account_id: books.pretax.clone(),
        }),
        roth_401k: Some(DeferralAccount {
            financial_account_id: books.roth_fin.clone(),
            ledger_account_id: books.roth.clone(),
        }),
        hsa: Some(DeferralAccount {
            financial_account_id: books.hsa_fin.clone(),
            ledger_account_id: books.hsa.clone(),
        }),
    }
}

fn paycheck_input() -> PaycheckGrossToNet {
    PaycheckGrossToNet {
        recipe: "paycheck_gross_to_net",
        effective_date: "2025-10-15".to_string(),
        period_start: "2025-10-01".to_string(),
        period_end: "2025-10-15".to_string(),
        currency: "USD",
        gross_minor: 200_000,
        earnings: vec![money("earnings_regular", 200_000)],
        taxes: vec![money("tax_federal", 15_000)],
        pre_tax_401k_minor: 10_000,
        roth_401k_minor: 5_000,
        hsa_employee_minor: 5_000,
        hsa_employer_minor: 4_000,
        benefit_deductions: Vec::new(),
        employer_paid: vec![money("employer_paid", 1_000)],
        net_pay_minor: 165_000,
        deposits: vec![
            leg_deposit("4242", 80_000),
            leg_deposit("1111", 50_000),
            leg_deposit("2222", 35_000),
        ],
        ytd: YearToDate {
            gross_minor: None,
            taxes_minor: None,
            deductions_minor: None,
            net_pay_minor: None,
            pre_tax_401k_minor: 0,
            roth_401k_minor: 0,
            hsa_employee_minor: 0,
            hsa_employer_minor: 0,
        },
    }
}

fn money(role: &str, amount_minor: i64) -> Amount {
    Amount {
        label: String::new(),
        role: Some(role.to_string()),
        filing_status: None,
        amount_minor,
        ytd_minor: None,
    }
}

fn leg_deposit(last4: &str, amount_minor: i64) -> DepositLeg {
    DepositLeg {
        label: String::new(),
        account_last4: Some(last4.to_string()),
        amount_minor,
        ytd_minor: None,
    }
}

fn wage_credits(conn: &Connection, ledger: &str) -> i64 {
    conn.query_row(
        "SELECT coalesce(sum(amount_minor), 0) FROM journal_postings
         WHERE ledger_account_id = ?1 AND side = 'credit'",
        params![ledger],
        |row| row.get(0),
    )
    .expect("credits")
}
