//! Mortgage-statement split recipes (slice 11), end to end on SQLite and
//! HTTP. Synthetic fixtures only (fixtures/mortgage, invented accounts).

use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::{
    hint_join, ImportBatch, Kernel, NewFeed, ObservationInput, HINT_JOIN_WINDOW_DAYS,
};
use ya_app::accounts::{create_account, AccountForm};
use ya_app::hints;
use ya_app::http::{Request, Response};
use ya_app::mortgage;
use ya_app::paycheck::ReviewInputs;
use ya_app::review::{self, GroupKind, Preview, ReviewBoard, ReviewGroup};
use ya_app::review_gate::{collect, SplitRecipe};
use ya_app::service::Books;
use ya_app::web::App;

const PORT: u16 = 5196;
const BOUNDARY: &str = "----yaMortgageBoundary4kq2";
const HEADER: &str = "# synthetic\nDate,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id\n";

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ya-mortgage-{name}-{}", std::process::id()));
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

fn fixture(name: &str) -> Vec<u8> {
    fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../fixtures/mortgage")
            .join(name),
    )
    .expect("fixture")
}

fn kernel(dir: &Path) -> Kernel {
    Books::new(dir.to_path_buf())
        .entity_kernel("household")
        .expect("kernel")
        .1
}

fn account(dir: &Path, name: &str, kind: &str, last4: &str) -> String {
    let mut k = kernel(dir);
    create_account(
        &mut k,
        &AccountForm {
            name: name.to_string(),
            kind: kind.to_string(),
            tracking_mode: "transparent".to_string(),
            institution: String::new(),
            last4: last4.to_string(),
        },
    )
    .expect("account")
    .financial_account_id
}

fn category(dir: &Path, name: &str) -> String {
    let mut k = kernel(dir);
    let rev = k.revision().expect("rev");
    review::add_category(&mut k, rev, name, "expense").expect("category")
}

/// The ledger account id of a financial account (its lowest).
fn ledger_of(dir: &Path, financial: &str) -> String {
    kernel(dir)
        .ledger_accounts_for_financial_account(financial)
        .expect("ledger")
        .into_iter()
        .map(|row| row.id)
        .min()
        .expect("a ledger account")
}

struct Household {
    checking: String,
    loan: String,
    escrow: String,
    interest: String,
}

/// A household with a checking account, the Juniper loan (last 4 7310), an
/// escrow asset account and a Mortgage interest category.
fn household(dir: &Path) -> Household {
    let books = Books::new(dir.to_path_buf());
    let entity = books
        .registry()
        .expect("registry")
        .create_entity("Household")
        .expect("entity");
    assert_eq!(entity.slug, "household");
    books.ensure_config().expect("config");
    Household {
        checking: account(dir, "Pebble Checking", "checking", "2210"),
        loan: account(dir, "Juniper Mortgage", "loan", "7310"),
        escrow: account(dir, "Escrow", "other_asset", "7311"),
        interest: category(dir, "Mortgage interest"),
    }
}

fn row(account: &str, external: &str, amount: i64, date: &str, memo: &str) -> ObservationInput {
    ObservationInput {
        id: None,
        external_id: external.to_string(),
        financial_account_id: account.to_string(),
        cross_check_account_id: None,
        occurred_date: date.to_string(),
        posted_date: None,
        direction: "outflow".to_string(),
        amount_minor: amount,
        currency: "USD".to_string(),
        description: memo.to_string(),
        row_hash: format!(
            "{:0>64}",
            external
                .bytes()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ),
        payload_json: "{}".to_string(),
        corroborates_id: None,
    }
}

fn import_rows(dir: &Path, rows: Vec<ObservationInput>) -> Vec<String> {
    let mut k = kernel(dir);
    let rev = k.revision().expect("rev");
    let mut tx = k.begin_transaction(Some(rev)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: "pebble".to_string(),
        })
        .expect("feed");
    let outcome = tx
        .import_observations(ImportBatch {
            feed_id: feed,
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows,
        })
        .expect("import");
    tx.commit().expect("commit");
    outcome.observation_ids
}

fn hint_feed(dir: &Path) -> Vec<String> {
    Books::new(dir.to_path_buf())
        .config()
        .expect("config")
        .and_then(|config| config.hint_feed_id)
        .into_iter()
        .collect()
}

fn inputs(dir: &Path) -> ReviewInputs {
    let books = Books::new(dir.to_path_buf());
    let registry = books.registry().expect("registry");
    let entity = registry
        .list()
        .expect("list")
        .into_iter()
        .find(|e| e.slug == "household")
        .expect("household");
    ReviewInputs {
        mortgage_defaults: registry
            .recipe_defaults(&entity.entity_id, "mortgage_payment")
            .expect("defaults"),
        ..ReviewInputs::default()
    }
}

fn board(dir: &Path) -> ReviewBoard {
    review::load(&kernel(dir), &hint_feed(dir), &inputs(dir), None).expect("board")
}

fn group_for(board: &ReviewBoard, observation: &str) -> ReviewGroup {
    board
        .groups
        .iter()
        .find(|g| g.members.iter().any(|m| m.observation_id == observation))
        .cloned()
        .expect("a group for the debit")
}

fn import(dir: &Path, name: &str) -> mortgage::ImportReport {
    mortgage::import_into(&Books::new(dir.to_path_buf()), "household", &fixture(name))
        .expect("import statement")
}

fn request(method: &str, target: &str, content_type: &str, body: Vec<u8>) -> Request {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = vec![("Host".to_string(), format!("127.0.0.1:{PORT}"))];
    if method == "POST" {
        headers.push(("Content-Type".to_string(), content_type.to_string()));
        headers.push(("Origin".to_string(), format!("http://127.0.0.1:{PORT}")));
    }
    Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body,
    }
}

fn text(response: &Response) -> String {
    String::from_utf8(response.body.clone()).expect("utf8")
}

fn get(app: &App, target: &str) -> String {
    let response = app.handle(&request("GET", target, "", Vec::new()));
    assert_eq!(response.status, 200, "{}", text(&response));
    text(&response)
}

fn post(app: &App, target: &str, form: &[(&str, &str)]) -> Response {
    let body: Vec<String> = form.iter().map(|(k, v)| format!("{k}={v}")).collect();
    app.handle(&request(
        "POST",
        target,
        "application/x-www-form-urlencoded",
        body.join("&").into_bytes(),
    ))
}

fn upload(app: &App, name: &str) -> Response {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    )
    .into_bytes();
    body.extend(fixture(name));
    body.extend(format!("\r\n--{BOUNDARY}--\r\n").into_bytes());
    app.handle(&request(
        "POST",
        "/e/household/mortgage",
        &format!("multipart/form-data; boundary={BOUNDARY}"),
        body,
    ))
}

fn location(response: &Response) -> String {
    assert_eq!(response.status, 303, "{}", text(response));
    response.header("location").expect("location").to_string()
}

fn posted_debits(dir: &Path, observation: &str) -> Vec<(String, i64)> {
    let b = board(dir);
    let posted = b
        .groups
        .iter()
        .find(|g| {
            g.kind == GroupKind::Reconciled
                && g.members.iter().any(|m| m.observation_id == observation)
        })
        .expect("reconciled");
    match review::preview(
        &kernel(dir),
        &hint_feed(dir),
        &inputs(dir),
        posted,
        None,
        &[],
        &Default::default(),
    )
    .expect("preview")
    {
        Preview::Lines(lines) => lines
            .iter()
            .filter(|line| line.side == "debit")
            .map(|line| (line.account_name.clone(), line.amount_minor))
            .collect(),
        other => panic!("{other:?}"),
    }
}

fn rev(dir: &Path) -> String {
    kernel(dir).revision().expect("rev").to_string()
}

#[test]
fn evidence_import_links_the_debit_and_review_commits_the_statement_legs() {
    let tmp = Tmp::new("evidence");
    let h = household(&tmp.0);
    let ids = import_rows(
        &tmp.0,
        vec![
            row(
                &h.checking,
                "oct-pmt",
                245_000,
                "2025-10-02",
                "JUNIPER HOME LOANS PMT",
            ),
            row(&h.checking, "oct-other", 12_000, "2025-10-02", "MOSS DEPOT"),
        ],
    );
    let debit = &ids[0];

    let report = import(&tmp.0, "layout-a-juniper-2025-10.txt");
    assert_eq!(report.outcome, "linked");
    assert_eq!(report.loan_last4, "7310");
    assert_eq!(report.loan_account_id, h.loan);
    assert!(report.new_document);
    // Importing the same file again links nothing new and stores nothing new.
    let again = import(&tmp.0, "layout-a-juniper-2025-10.txt");
    assert_eq!(again.outcome, "already_linked");
    assert_eq!(again.document_id, report.document_id);

    let group = group_for(&board(&tmp.0), debit);
    assert_eq!(group.recipe_id, "mortgage_payment");
    assert_eq!(group.key, format!("m.{debit}"));
    assert_eq!(group.tier, Some(review::Tier::T2));
    assert!(group.why.contains(&"mortgage_statement"));
    assert!(group.flags.is_empty(), "{:?}", group.flags);
    // A mortgage payment needs review: never in a Commit run.
    assert_eq!(review::run_exclusion(&group), Some("not_simple"));

    let app = App::new(&tmp.0, PORT);
    let url = format!("/e/household/review/group?key={}", group.key);
    let page = get(&app, &url);
    for needle in [
        "Mortgage payment legs",
        "servicer statement (evidence)",
        "612.40 USD",
        "1388.10 USD",
        "449.50 USD",
        "County Property Taxes",
        "The legs add up to the payment.",
        "Mortgage accounts (this loan)",
        "name=\"leg.2.amount\"",
        "/review/commit\"",
    ] {
        assert!(page.contains(needle), "{needle}");
    }
    assert!(!page.contains("<script"));

    let committed = post(
        &app,
        "/e/household/review/commit",
        &[("key", &group.key), ("rev", &rev(&tmp.0))],
    );
    assert!(location(&committed).contains("done=committed"));
    assert_eq!(
        posted_debits(&tmp.0, debit),
        vec![
            ("Juniper Mortgage".to_string(), 61_240),
            ("Mortgage interest".to_string(), 138_810),
            ("Escrow".to_string(), 44_950),
        ]
    );
    let _ = (&h.escrow, &h.interest);

    // The web upload shares the import: the November JSON waits for its
    // debit, then links once the bank row exists (PRG both times).
    let waiting = upload(&app, "juniper-2025-11.json");
    assert!(location(&waiting).contains("done=mortgage_unmatched"));
    let list = get(&app, "/e/household/mortgage?done=mortgage_unmatched");
    assert!(list.contains("waiting for the debit"));
    assert!(list.contains("\u{2026}7310"));
    import_rows(
        &tmp.0,
        vec![row(
            &h.checking,
            "nov-pmt",
            245_000,
            "2025-11-03",
            "JUNIPER HOME LOANS PMT",
        )],
    );
    let linked = upload(&app, "juniper-2025-11.json");
    assert!(location(&linked).contains("done=mortgage_linked"));
    let refused = upload(&app, "README.md");
    assert!(location(&refused).contains("done=mortgage_statement"));
}

#[test]
fn a_debit_tie_refuses_the_import_and_writes_nothing() {
    let tmp = Tmp::new("tie");
    let h = household(&tmp.0);
    let savings = account(&tmp.0, "Pebble Savings", "savings", "3340");
    import_rows(
        &tmp.0,
        vec![
            row(&h.checking, "a", 245_000, "2025-10-01", "PMT"),
            row(&savings, "b", 245_000, "2025-10-03", "PMT"),
        ],
    );
    let before = rev(&tmp.0);
    let err = mortgage::import_into(
        &Books::new(tmp.0.clone()),
        "household",
        &fixture("layout-a-juniper-2025-10.txt"),
    )
    .unwrap_err();
    assert_eq!(err.code, "debit_tie");
    assert!(!err.to_string().contains("2450"));
    assert_eq!(rev(&tmp.0), before);
    assert!(mortgage::stored(&kernel(&tmp.0)).unwrap().0.is_empty());
    // A statement for a loan the books do not have is refused too.
    let err = mortgage::import_into(
        &Books::new(tmp.0.clone()),
        "household",
        &fixture("layout-b-bramble-2025-10.txt"),
    )
    .unwrap_err();
    assert_eq!(err.code, "no_loan");
}

fn monarch_csv(rows: &[(&str, &str, &str)]) -> String {
    let mut csv = HEADER.to_string();
    for (index, (category, amount, date)) in rows.iter().enumerate() {
        csv.push_str(&format!(
            "{date},Juniper Home Loans (fictional),{category},Pebble Checking (...2210),PMT,,{amount},,Casey Sample,Reviewed,2025-11-01 09:00:00,Rowan Checker,false,m-mortgage-{index}\n"
        ));
    }
    csv
}

fn with_monarch(dir: &Path, h: &Household, rows: &[(&str, &str, &str)]) -> String {
    let books = Books::new(dir.to_path_buf());
    hints::save_mapping(&books, "household", "last4", &h.checking, "").expect("mapping");
    let debit = import_rows(
        dir,
        vec![row(
            &h.checking,
            "oct-pmt",
            245_000,
            "2025-10-02",
            "JUNIPER PMT",
        )],
    )
    .remove(0);
    hints::import_csv(&books, &monarch_csv(rows), false).expect("hints");
    debit
}

#[test]
fn evidence_outranks_a_monarch_split_and_the_gate_compares_them() {
    // Monarch split the payment the same way the statement does.
    let tmp = Tmp::new("agree");
    let h = household(&tmp.0);
    let debit = with_monarch(
        &tmp.0,
        &h,
        &[
            ("Mortgage Principal", "-612.40", "2025-10-02"),
            ("Mortgage Interest", "-1388.10", "2025-10-02"),
            ("Escrow", "-449.50", "2025-10-02"),
        ],
    );
    let join = hint_join(&kernel(&tmp.0), &hint_feed(&tmp.0), HINT_JOIN_WINDOW_DAYS).unwrap();
    assert_eq!(
        join.split.len(),
        1,
        "the three rows are a split of one line"
    );
    // Before the statement, the split is a recurring bill split (scaffolding).
    let before = group_for(&board(&tmp.0), &debit);
    assert!(before.flags.contains(&"split_hint"));
    let gate = collect(&Books::new(tmp.0.clone()), "2025-10").expect("collect");
    assert_eq!(
        gate.entities[0].split_recipe,
        vec![(debit.clone(), SplitRecipe::NoRecipe)]
    );

    import(&tmp.0, "layout-a-juniper-2025-10.txt");
    let b = board(&tmp.0);
    let groups: Vec<&ReviewGroup> = b
        .groups
        .iter()
        .filter(|g| g.members.iter().any(|m| m.observation_id == debit))
        .collect();
    assert_eq!(
        groups.len(),
        1,
        "the split group is gone: evidence claims the debit"
    );
    assert_eq!(groups[0].recipe_id, "mortgage_payment");
    assert!(groups[0].why.contains(&"monarch_hint"));
    assert!(groups[0].split_legs.is_empty());
    let gate = collect(&Books::new(tmp.0.clone()), "2025-10").expect("collect");
    assert_eq!(
        gate.entities[0].split_recipe,
        vec![(debit.clone(), SplitRecipe::Agrees)]
    );
    // Committed, the posted legs still agree.
    let app = App::new(&tmp.0, PORT);
    let done = post(
        &app,
        "/e/household/review/commit",
        &[("key", &groups[0].key), ("rev", &rev(&tmp.0))],
    );
    assert!(location(&done).contains("done=committed"));
    let gate = collect(&Books::new(tmp.0.clone()), "2025-10").expect("collect");
    assert_eq!(gate.entities[0].split_recipe[0].1, SplitRecipe::Agrees);

    // Monarch split it differently: the statement still wins, flagged.
    let tmp = Tmp::new("differ");
    let h = household(&tmp.0);
    let debit = with_monarch(
        &tmp.0,
        &h,
        &[
            ("Mortgage", "-2000.50", "2025-10-02"),
            ("Escrow", "-449.50", "2025-10-02"),
        ],
    );
    import(&tmp.0, "layout-a-juniper-2025-10.txt");
    let group = group_for(&board(&tmp.0), &debit);
    assert_eq!(group.recipe_id, "mortgage_payment");
    assert!(group.flags.contains(&"monarch_split_differs"));
    let app = App::new(&tmp.0, PORT);
    let page = get(
        &app,
        &format!("/e/household/review/group?key={}", group.key),
    );
    assert!(page.contains("The Monarch split differs from the statement legs."));
    assert!(page.contains("servicer statement (evidence)"));
    let gate = collect(&Books::new(tmp.0.clone()), "2025-10").expect("collect");
    assert_eq!(
        gate.entities[0].split_recipe,
        vec![(debit, SplitRecipe::Mismatch)]
    );
}

#[test]
fn no_evidence_anticipates_unresolved_legs_that_never_auto_commit() {
    let tmp = Tmp::new("anticipated");
    let h = household(&tmp.0);
    let ids = import_rows(
        &tmp.0,
        vec![
            row(&h.checking, "oct-pmt", 245_000, "2025-10-02", "JUNIPER PMT"),
            row(&h.checking, "nov-pmt", 247_500, "2025-11-03", "JUNIPER PMT"),
        ],
    );
    import(&tmp.0, "layout-a-juniper-2025-10.txt");
    let nov = group_for(&board(&tmp.0), &ids[1]);
    assert_eq!(nov.recipe_id, "mortgage_payment");
    assert_eq!(nov.tier, Some(review::Tier::T3));
    assert_eq!(nov.why, vec!["anticipated"]);
    assert!(nov.flags.contains(&"legs_unresolved"));
    let b = board(&tmp.0);
    let (eligible, _) = review::run_plan(&b);
    assert!(eligible.iter().all(|g| g.recipe_id != "mortgage_payment"));

    // A Commit run naming it refuses; a direct Commit refuses; nothing writes.
    let before = kernel(&tmp.0).revision().unwrap();
    let outcome = review::commit_run(
        &mut kernel(&tmp.0),
        &hint_feed(&tmp.0),
        &inputs(&tmp.0),
        std::slice::from_ref(&nov.key),
        None,
        before,
    )
    .expect("run");
    assert_eq!(outcome.committed, 0);
    assert_eq!(outcome.refused, Some("not_t1_t2"));
    let app = App::new(&tmp.0, PORT);
    let refused = post(
        &app,
        "/e/household/review/commit",
        &[("key", &nov.key), ("rev", &before.to_string())],
    );
    assert!(location(&refused).contains("done=legs_unresolved"));
    assert_eq!(kernel(&tmp.0).revision().unwrap(), before);

    // The page shows the anticipated legs: the remainder is on principal.
    let url = format!("/e/household/review/group?key={}", nov.key);
    let page = get(&app, &url);
    assert!(page.contains("anticipated from the last statement"));
    assert!(page.contains("637.40 USD"), "principal is the remainder");
    assert!(page.contains("No preview yet"));

    // Accepting the legs as edits (the reviewer's own) lets Commit write.
    let loan_ledger = ledger_of(&tmp.0, &h.loan);
    let escrow_ledger = ledger_of(&tmp.0, &h.escrow);
    let legs = [
        ("leg.0.role", "principal"),
        ("leg.0.account", loan_ledger.as_str()),
        ("leg.0.amount", "637.40"),
        ("leg.1.role", "interest"),
        ("leg.1.account", h.interest.as_str()),
        ("leg.1.amount", "1388.10"),
        ("leg.2.role", "escrow"),
        ("leg.2.account", escrow_ledger.as_str()),
        ("leg.2.amount", "449.50"),
    ];
    let query: Vec<String> = legs.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let accepted = get(&app, &format!("{url}&{}", query.join("&")));
    assert!(accepted.contains("your edits (override)"));
    assert!(accepted.contains("/review/commit\""));
    let mut form = vec![("key", nov.key.as_str())];
    let now = rev(&tmp.0);
    form.push(("rev", &now));
    form.extend(legs.iter().copied());
    assert!(location(&post(&app, "/e/household/review/commit", &form)).contains("done=committed"));
    assert_eq!(
        posted_debits(&tmp.0, &ids[1])
            .iter()
            .map(|(_, a)| *a)
            .sum::<i64>(),
        247_500
    );
}

#[test]
fn a_per_loan_escrow_override_is_saved_and_late_fees_are_flagged() {
    let tmp = Tmp::new("override");
    let h = household(&tmp.0);
    let bramble = account(&tmp.0, "Bramble Mortgage", "loan", "5562");
    let taxes = category(&tmp.0, "Property taxes and insurance");
    let ids = import_rows(
        &tmp.0,
        vec![
            row(&h.checking, "j-oct", 245_000, "2025-10-02", "JUNIPER PMT"),
            row(&h.checking, "b-oct", 194_500, "2025-10-03", "BRAMBLE PMT"),
            row(&h.checking, "j-nov", 245_000, "2025-11-02", "JUNIPER PMT"),
        ],
    );
    import(&tmp.0, "layout-a-juniper-2025-10.txt");
    import(&tmp.0, "layout-b-bramble-2025-10.txt");
    import(&tmp.0, "juniper-2025-11.json");
    let app = App::new(&tmp.0, PORT);

    // Juniper: escrow is an expense for this loan; save it as its default.
    let j_oct = group_for(&board(&tmp.0), &ids[0]);
    let committed = post(
        &app,
        "/e/household/review/commit",
        &[
            ("key", &j_oct.key),
            ("rev", &rev(&tmp.0)),
            ("o.escrow", &taxes),
            ("save_default", "1"),
        ],
    );
    assert!(location(&committed).contains("done=committed"));
    assert!(posted_debits(&tmp.0, &ids[0])
        .contains(&("Property taxes and insurance".to_string(), 44_950)));
    let saved = inputs(&tmp.0).mortgage_defaults;
    assert_eq!(
        saved.get(&format!("escrow.{}", h.loan)).map(String::as_str),
        Some(taxes.as_str())
    );

    // Juniper's next payment uses the saved default.
    let url = format!("/e/household/review/group?key=m.{}", ids[2]);
    let page = get(&app, &url);
    assert!(page.contains("Property taxes and insurance"));
    assert!(page.contains("<td>default</td>"));

    // Bramble keeps its own escrow (the asset) and has a late charge with no
    // late-fee expense yet: flagged, and Commit refuses.
    let b_oct = group_for(&board(&tmp.0), &ids[1]);
    assert!(
        b_oct.flags.contains(&"late_fee_unresolved"),
        "{:?}",
        b_oct.flags
    );
    let page = get(
        &app,
        &format!("/e/household/review/group?key={}", b_oct.key),
    );
    assert!(page.contains("Late fee (expense)"));
    let refused = post(
        &app,
        "/e/household/review/commit",
        &[("key", &b_oct.key), ("rev", &rev(&tmp.0))],
    );
    assert!(location(&refused).contains("done=leg_account"));
    let late = category(&tmp.0, "Late fees");
    let b_oct = group_for(&board(&tmp.0), &ids[1]);
    assert!(b_oct.flags.is_empty(), "{:?}", b_oct.flags);
    let done = post(
        &app,
        "/e/household/review/commit",
        &[("key", &b_oct.key), ("rev", &rev(&tmp.0))],
    );
    assert!(location(&done).contains("done=committed"));
    let debits = posted_debits(&tmp.0, &ids[1]);
    assert!(debits.contains(&("Escrow".to_string(), 38_900)));
    assert!(debits.contains(&("Late fees".to_string(), 4_500)));
    assert!(debits.contains(&("Bramble Mortgage".to_string(), 40_117)));
    let _ = (bramble, late);
}

#[test]
fn leg_edits_add_and_remove_and_a_sum_mismatch_is_refused() {
    let tmp = Tmp::new("edits");
    let h = household(&tmp.0);
    let taxes = category(&tmp.0, "Property taxes");
    let debit = import_rows(
        &tmp.0,
        vec![row(
            &h.checking,
            "oct-pmt",
            245_000,
            "2025-10-02",
            "JUNIPER PMT",
        )],
    )
    .remove(0);
    import(&tmp.0, "layout-a-juniper-2025-10.txt");
    let app = App::new(&tmp.0, PORT);
    let key = format!("m.{debit}");
    let loan_ledger = ledger_of(&tmp.0, &h.loan);
    let escrow_ledger = ledger_of(&tmp.0, &h.escrow);
    let base = format!(
        "/e/household/review/group?key={key}&leg.0.role=principal&leg.0.account={loan_ledger}&leg.0.amount=612.40&leg.1.role=interest&leg.1.account={}&leg.1.amount=1388.10&leg.2.role=escrow&leg.2.account={escrow_ledger}&leg.2.amount=449.50",
        h.interest
    );
    // Add a leg: four rows, the new one empty and refused until filled.
    let added = get(&app, &format!("{base}&add=1"));
    assert!(added.contains("name=\"leg.3.amount\""));
    assert!(added.contains("Every leg needs a positive amount"));
    // Remove a leg: the sum is short and the page says so with both totals.
    let removed = get(&app, &format!("{base}&remove=2"));
    assert!(!removed.contains("name=\"leg.2.amount\""));
    assert!(removed.contains("The legs add up to 2000.50 USD but the payment is 2450.00 USD"));
    assert!(!removed.contains("/review/commit\""));

    // A Commit whose legs do not sum is refused, writes nothing, and comes
    // back to the editor with the rows as typed.
    let before = rev(&tmp.0);
    let wrong = post(
        &app,
        "/e/household/review/commit",
        &[
            ("key", &key),
            ("rev", &before),
            ("leg.0.role", "principal"),
            ("leg.0.account", &loan_ledger),
            ("leg.0.amount", "612.40"),
            ("leg.1.role", "interest"),
            ("leg.1.account", &h.interest),
            ("leg.1.amount", "1388.10"),
            ("leg.2.role", "escrow"),
            ("leg.2.account", &escrow_ledger),
            ("leg.2.amount", "449.00"),
        ],
    );
    let back = location(&wrong);
    assert!(back.contains("done=leg_sum"), "{back}");
    assert!(back.contains("leg.2.amount=449.00"), "{back}");
    assert_eq!(rev(&tmp.0), before);
    let again = get(&app, &back);
    assert!(again.contains("The legs do not add up to the payment."));

    // Escrow split into taxes and the escrow asset: four legs, exact sum.
    let ok = post(
        &app,
        "/e/household/review/commit",
        &[
            ("key", &key),
            ("rev", &before),
            ("leg.0.role", "principal"),
            ("leg.0.account", &loan_ledger),
            ("leg.0.amount", "612.40"),
            ("leg.1.role", "interest"),
            ("leg.1.account", &h.interest),
            ("leg.1.amount", "1,388.10"),
            ("leg.2.role", "escrow"),
            ("leg.2.account", &escrow_ledger),
            ("leg.2.amount", "148.25"),
            ("leg.3.role", "other"),
            ("leg.3.account", &taxes),
            ("leg.3.amount", "301.25"),
        ],
    );
    assert!(location(&ok).contains("done=committed"));
    assert_eq!(
        posted_debits(&tmp.0, &debit),
        vec![
            ("Juniper Mortgage".to_string(), 61_240),
            ("Mortgage interest".to_string(), 138_810),
            ("Escrow".to_string(), 14_825),
            ("Property taxes".to_string(), 30_125),
        ]
    );
}

#[test]
fn same_day_separate_lines_never_become_a_split() {
    // Two lines from one store on one day (fuel and groceries), each with its
    // own Monarch row: two 1:1 joins, no split, two separate groups.
    let tmp = Tmp::new("same-day");
    let h = household(&tmp.0);
    let books = Books::new(tmp.0.clone());
    hints::save_mapping(&books, "household", "last4", &h.checking, "").expect("mapping");
    let ids = import_rows(
        &tmp.0,
        vec![
            row(
                &h.checking,
                "fuel",
                4_500,
                "2025-10-04",
                "LARCH WAREHOUSE FUEL",
            ),
            row(
                &h.checking,
                "grocery",
                12_000,
                "2025-10-04",
                "LARCH WAREHOUSE",
            ),
        ],
    );
    let csv = format!(
        "{HEADER}2025-10-04,Larch Warehouse (fictional),Gas,Pebble Checking (...2210),FUEL,,-45.00,,Casey Sample,Reviewed,2025-10-05 09:00:00,Rowan Checker,false,m-fuel\n2025-10-04,Larch Warehouse (fictional),Groceries,Pebble Checking (...2210),STORE,,-120.00,,Casey Sample,Reviewed,2025-10-05 09:00:00,Rowan Checker,false,m-grocery\n"
    );
    hints::import_csv(&books, &csv, false).expect("hints");
    let join = hint_join(&kernel(&tmp.0), &hint_feed(&tmp.0), HINT_JOIN_WINDOW_DAYS).unwrap();
    assert_eq!(join.joined.len(), 2);
    assert!(join.split.is_empty());
    let b = board(&tmp.0);
    let first = group_for(&b, &ids[0]);
    let second = group_for(&b, &ids[1]);
    assert_ne!(first.key, second.key);
    for group in [&first, &second] {
        assert_eq!(group.members.len(), 1);
        assert!(!group.flags.contains(&"split_hint"));
        assert!(group.split_legs.is_empty());
    }

    // One combined Monarch row for both lines is not a split either: the
    // join never merges statement lines, so the row stays unjoined.
    let tmp = Tmp::new("same-day-combined");
    let h = household(&tmp.0);
    let books = Books::new(tmp.0.clone());
    hints::save_mapping(&books, "household", "last4", &h.checking, "").expect("mapping");
    let ids = import_rows(
        &tmp.0,
        vec![
            row(
                &h.checking,
                "fuel",
                4_500,
                "2025-10-04",
                "LARCH WAREHOUSE FUEL",
            ),
            row(
                &h.checking,
                "grocery",
                12_000,
                "2025-10-04",
                "LARCH WAREHOUSE",
            ),
        ],
    );
    let csv = format!(
        "{HEADER}2025-10-04,Larch Warehouse (fictional),Shopping,Pebble Checking (...2210),STORE,,-165.00,,Casey Sample,Reviewed,2025-10-05 09:00:00,Rowan Checker,false,m-both\n"
    );
    hints::import_csv(&books, &csv, false).expect("hints");
    let join = hint_join(&kernel(&tmp.0), &hint_feed(&tmp.0), HINT_JOIN_WINDOW_DAYS).unwrap();
    assert!(join.split.is_empty());
    assert!(join.joined.is_empty());
    assert_eq!(join.unjoined_hint_ids.len(), 1);
    assert_eq!(join.unhinted_statement_ids.len(), 2);
    let b = board(&tmp.0);
    assert!(b
        .groups
        .iter()
        .all(|g| g.members.len() == 1 && g.split_legs.is_empty()));
    assert_ne!(group_for(&b, &ids[0]).key, group_for(&b, &ids[1]).key);
}

#[test]
fn the_cli_imports_a_statement_and_prints_no_amounts() {
    let tmp = Tmp::new("cli");
    let h = household(&tmp.0);
    import_rows(
        &tmp.0,
        vec![row(
            &h.checking,
            "oct-pmt",
            245_000,
            "2025-10-02",
            "JUNIPER PMT",
        )],
    );
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../fixtures/mortgage/layout-a-juniper-2025-10.txt");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ya"))
        .args(["import-mortgage-statement", "--entity", "household"])
        .arg(&file)
        .env("YA_DATA_DIR", &tmp.0)
        .output()
        .expect("ya");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout.trim(),
        "file=1 loan_last4=7310 payment_date=2025-10-01 outcome=linked"
    );
    let bad = std::process::Command::new(env!("CARGO_BIN_EXE_ya"))
        .args(["import-mortgage-statement", "--entity", "household"])
        .arg(file.with_file_name("README.md"))
        .env("YA_DATA_DIR", &tmp.0)
        .output()
        .expect("ya");
    assert!(!bad.status.success());
    let stderr = String::from_utf8(bad.stderr).unwrap();
    assert!(
        stderr.contains("file=1") && stderr.contains("column="),
        "{stderr}"
    );
}

// ----- escrow default and disbursements (slice 11b) ------------------------

/// (ledger account id, side) to the sum of its postings, read directly.
fn sums(dir: &Path) -> std::collections::BTreeMap<(String, String), i64> {
    let conn = rusqlite::Connection::open(dir.join("db").join("household.sqlite")).expect("open");
    let mut stmt = conn
        .prepare(
            "SELECT ledger_account_id, side, SUM(amount_minor) FROM journal_postings GROUP BY 1, 2",
        )
        .expect("prepare");
    let rows = stmt
        .query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))
        .expect("query");
    rows.map(|r| r.expect("row")).collect()
}

fn count(dir: &Path, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(dir.join("db").join("household.sqlite")).expect("open");
    conn.query_row(sql, [], |r| r.get(0)).expect("count")
}

fn side(map: &std::collections::BTreeMap<(String, String), i64>, account: &str, side: &str) -> i64 {
    map.get(&(account.to_string(), side.to_string()))
        .copied()
        .unwrap_or(0)
}

fn markers(dir: &Path) -> usize {
    mortgage::posted_markers(&kernel(dir))
        .expect("markers")
        .len()
}

#[test]
fn escrow_defaults_to_the_asset_and_disbursements_post_as_their_own_entries() {
    let tmp = Tmp::new("escrow-post");
    let h = household(&tmp.0);
    // An expense that is also called Escrow must not win over the asset.
    let expense_escrow = category(&tmp.0, "Escrow");
    let tax = category(&tmp.0, "Property tax");
    let hazard = category(&tmp.0, "Hazard insurance");
    let escrow_ledger = ledger_of(&tmp.0, &h.escrow);
    let loan_ledger = ledger_of(&tmp.0, &h.loan);
    let interest_ledger = h.interest.clone();
    let ids = import_rows(
        &tmp.0,
        vec![row(
            &h.checking,
            "dec",
            245_000,
            "2025-12-02",
            "JUNIPER PMT",
        )],
    );
    assert_eq!(
        import(&tmp.0, "layout-a-juniper-2025-12-escrow.txt").outcome,
        "linked"
    );
    let group = group_for(&board(&tmp.0), &ids[0]);
    assert!(group.flags.is_empty(), "{:?}", group.flags);

    let app = App::new(&tmp.0, PORT);
    let page = get(
        &app,
        &format!("/e/household/review/group?key={}", group.key),
    );
    for needle in [
        "Paid out of escrow",
        "will post with the payment",
        "1205.00 USD",
        "842.00 USD",
        "Property tax paid from escrow (expense)",
        "Hazard insurance paid from escrow (expense)",
        "The legs add up to the payment.",
    ] {
        assert!(page.contains(needle), "{needle}");
    }
    assert!(!page.contains("<script"));

    let before = count(&tmp.0, "SELECT count(*) FROM journal_postings");
    let committed = post(
        &app,
        "/e/household/review/commit",
        &[("key", &group.key), ("rev", &rev(&tmp.0))],
    );
    assert!(location(&committed).contains("done=committed"));
    let after = sums(&tmp.0);
    // The payment: principal, interest, and escrow to the ASSET, not the expense.
    assert_eq!(side(&after, &loan_ledger, "debit"), 61_899);
    assert_eq!(side(&after, &interest_ledger, "debit"), 138_151);
    assert_eq!(side(&after, &expense_escrow, "debit"), 0);
    assert_eq!(side(&after, &escrow_ledger, "debit"), 44_950);
    // The disbursements: their own expenses, credited to the escrow asset.
    assert_eq!(side(&after, &tax, "debit"), 120_500);
    assert_eq!(side(&after, &hazard, "debit"), 84_200);
    assert_eq!(side(&after, &escrow_ledger, "credit"), 204_700);
    // 4 payment postings plus 2 per disbursement.
    assert_eq!(
        count(&tmp.0, "SELECT count(*) FROM journal_postings"),
        before + 8
    );
    assert_eq!(
        count(
            &tmp.0,
            "SELECT count(*) FROM accounting_events WHERE description = 'escrow_disbursement'"
        ),
        2
    );
    assert_eq!(markers(&tmp.0), 2);
    // The payment's own legs are unchanged: debits sum to the bank debit.
    assert_eq!(
        posted_debits(&tmp.0, &ids[0])
            .iter()
            .map(|(_, amount)| *amount)
            .take(3)
            .sum::<i64>(),
        245_000
    );

    // Committing again changes nothing: the group is gone, nothing doubles.
    let again = post(
        &app,
        "/e/household/review/commit",
        &[("key", &group.key), ("rev", &rev(&tmp.0))],
    );
    assert!(!location(&again).contains("done=committed"));
    assert_eq!(sums(&tmp.0), after);
    assert_eq!(markers(&tmp.0), 2);
    // The books stay healthy and the board still loads.
    let report = kernel(&tmp.0).doctor(None).expect("doctor");
    assert_eq!(report.exit_status, 0, "{:?}", report.findings.len());
    let _ = board(&tmp.0);
    let _ = (&tax, &hazard);
}

#[test]
fn a_later_statement_listing_the_same_disbursement_posts_it_once() {
    let tmp = Tmp::new("escrow-twice");
    let h = household(&tmp.0);
    let tax = category(&tmp.0, "Property tax");
    let hazard = category(&tmp.0, "Hazard insurance");
    let escrow_ledger = ledger_of(&tmp.0, &h.escrow);
    let ids = import_rows(
        &tmp.0,
        vec![
            row(&h.checking, "dec", 245_000, "2025-12-02", "JUNIPER PMT"),
            row(&h.checking, "jan", 245_000, "2026-01-02", "JUNIPER PMT"),
        ],
    );
    import(&tmp.0, "layout-a-juniper-2025-12-escrow.txt");
    import(&tmp.0, "juniper-2026-01-escrow.json");
    let app = App::new(&tmp.0, PORT);
    // Before December is committed, January would post all three.
    let jan_url = format!("/e/household/review/group?key=m.{}", ids[1]);
    let page = get(&app, &jan_url);
    assert_eq!(page.matches("will post with the payment").count(), 3);

    let dec = group_for(&board(&tmp.0), &ids[0]);
    assert!(location(&post(
        &app,
        "/e/household/review/commit",
        &[("key", &dec.key), ("rev", &rev(&tmp.0))],
    ))
    .contains("done=committed"));
    let page = get(&app, &jan_url);
    assert_eq!(
        page.matches("already posted (an earlier statement); skipped")
            .count(),
        2
    );
    assert_eq!(page.matches("will post with the payment").count(), 1);
    let jan = group_for(&board(&tmp.0), &ids[1]);
    assert!(jan.flags.is_empty(), "{:?}", jan.flags);
    assert!(location(&post(
        &app,
        "/e/household/review/commit",
        &[("key", &jan.key), ("rev", &rev(&tmp.0))],
    ))
    .contains("done=committed"));
    let books = sums(&tmp.0);
    // The December tax and policy are posted once; only the rider is new.
    assert_eq!(side(&books, &tax, "debit"), 120_500);
    assert_eq!(side(&books, &hazard, "debit"), 84_200 + 9_000);
    assert_eq!(side(&books, &escrow_ledger, "credit"), 204_700 + 9_000);
    assert_eq!(markers(&tmp.0), 3);
}

#[test]
fn missing_accounts_refuse_disbursements_and_per_loan_overrides_save() {
    let tmp = Tmp::new("escrow-missing");
    let h = household(&tmp.0);
    let loan = h.loan.clone();
    let ids = import_rows(
        &tmp.0,
        vec![row(
            &h.checking,
            "dec",
            245_000,
            "2025-12-02",
            "JUNIPER PMT",
        )],
    );
    import(&tmp.0, "layout-a-juniper-2025-12-escrow.txt");
    let app = App::new(&tmp.0, PORT);
    // No property tax or hazard insurance expense exists: flagged and refused.
    let group = group_for(&board(&tmp.0), &ids[0]);
    assert!(
        group.flags.contains(&"disbursement_account"),
        "{:?}",
        group.flags
    );
    let page = get(
        &app,
        &format!("/e/household/review/group?key={}", group.key),
    );
    assert!(page.contains("an expense account for it is not set"));
    let before = rev(&tmp.0);
    let refused = post(
        &app,
        "/e/household/review/commit",
        &[("key", &group.key), ("rev", &before)],
    );
    assert!(location(&refused).contains("done=disbursement_account"));
    assert_eq!(rev(&tmp.0), before, "nothing was written");

    // Names that do not match the defaults: pick them, save for this loan.
    let levy = category(&tmp.0, "Levies");
    let cover = category(&tmp.0, "Cover");
    let before = rev(&tmp.0);
    let group = group_for(&board(&tmp.0), &ids[0]);
    // An escrow override to an expense leaves no escrow asset to credit.
    let refused = post(
        &app,
        "/e/household/review/commit",
        &[
            ("key", &group.key),
            ("rev", &rev(&tmp.0)),
            ("o.escrow", &levy),
            ("o.property_tax", &levy),
            ("o.hazard_insurance", &cover),
        ],
    );
    assert!(location(&refused).contains("done=disbursement_no_escrow_asset"));
    assert_eq!(rev(&tmp.0), before);

    let done = post(
        &app,
        "/e/household/review/commit",
        &[
            ("key", &group.key),
            ("rev", &rev(&tmp.0)),
            ("o.property_tax", &levy),
            ("o.hazard_insurance", &cover),
            ("save_default", "1"),
        ],
    );
    assert!(location(&done).contains("done=committed"));
    let books = sums(&tmp.0);
    assert_eq!(side(&books, &levy, "debit"), 120_500);
    assert_eq!(side(&books, &cover, "debit"), 84_200);
    let saved = inputs(&tmp.0).mortgage_defaults;
    assert_eq!(
        saved
            .get(&format!("property_tax.{loan}"))
            .map(String::as_str),
        Some(levy.as_str())
    );
    assert_eq!(
        saved
            .get(&format!("hazard_insurance.{loan}"))
            .map(String::as_str),
        Some(cover.as_str())
    );
    assert_eq!(
        saved.get(&format!("escrow.{loan}")).map(String::as_str),
        Some(ledger_of(&tmp.0, &h.escrow).as_str())
    );
}

#[test]
fn the_gate_still_compares_the_payment_legs_when_disbursements_posted_with_it() {
    let tmp = Tmp::new("escrow-gate");
    let h = household(&tmp.0);
    category(&tmp.0, "Property tax");
    category(&tmp.0, "Hazard insurance");
    let books = Books::new(tmp.0.clone());
    hints::save_mapping(&books, "household", "last4", &h.checking, "").expect("mapping");
    let debit = import_rows(
        &tmp.0,
        vec![row(
            &h.checking,
            "dec",
            245_000,
            "2025-12-02",
            "JUNIPER PMT",
        )],
    )
    .remove(0);
    let csv = monarch_csv(&[
        ("Mortgage Principal", "-618.99", "2025-12-02"),
        ("Mortgage Interest", "-1381.51", "2025-12-02"),
        ("Escrow", "-449.50", "2025-12-02"),
    ]);
    hints::import_csv(&books, &csv, false).expect("hints");
    import(&tmp.0, "layout-a-juniper-2025-12-escrow.txt");
    let group = group_for(&board(&tmp.0), &debit);
    assert_eq!(group.recipe_id, "mortgage_payment");
    let app = App::new(&tmp.0, PORT);
    let done = post(
        &app,
        "/e/household/review/commit",
        &[("key", &group.key), ("rev", &rev(&tmp.0))],
    );
    assert!(location(&done).contains("done=committed"));
    assert_eq!(markers(&tmp.0), 2);
    let gate = collect(&Books::new(tmp.0.clone()), "2025-12").expect("collect");
    assert_eq!(
        gate.entities[0].split_recipe,
        vec![(debit, SplitRecipe::Agrees)]
    );
}

fn payment_event(dir: &Path, observation: &str) -> String {
    let conn = rusqlite::Connection::open(dir.join("db").join("household.sqlite")).expect("open");
    conn.query_row(
        "SELECT DISTINCT e.id FROM accounting_events e
         JOIN journal_postings p ON p.event_id = e.id
         JOIN posting_observations po ON po.posting_id = p.id
         WHERE po.observation_id = ?1 AND e.recipe_id = 'mortgage_payment'
           AND e.superseded_by IS NULL AND e.reverses_id IS NULL",
        [observation],
        |r| r.get(0),
    )
    .expect("payment event")
}

/// Net posted (debits minus credits) on one ledger account, current events only.
fn net_current(dir: &Path, ledger: &str) -> i64 {
    let conn = rusqlite::Connection::open(dir.join("db").join("household.sqlite")).expect("open");
    conn.query_row(
        "SELECT coalesce(sum(CASE p.side WHEN 'debit' THEN p.amount_minor ELSE -p.amount_minor END), 0)
         FROM journal_postings p JOIN accounting_events e ON e.id = p.event_id
         WHERE p.ledger_account_id = ?1 AND e.superseded_by IS NULL AND e.reverses_id IS NULL",
        [ledger],
        |r| r.get(0),
    )
    .expect("net")
}

fn replacement(
    dir: &Path,
    h: &Household,
    debit: &str,
    category: &str,
) -> accounting_recipes::v2::ChangeSet {
    use accounting_recipes::v2::{expand_mortgage_payment, Leg, MortgagePart};
    let leg = Leg {
        observation_id: debit.to_string(),
        financial_account_id: h.checking.clone(),
        ledger_account_id: ledger_of(dir, &h.checking),
        account_kind: "checking".to_string(),
        tracking_mode: "transparent".to_string(),
        direction: "outflow".to_string(),
        amount_minor: 245_000,
        currency: "USD".to_string(),
        occurred_date: "2025-12-02".to_string(),
    };
    let parts = vec![
        MortgagePart {
            ledger_account_id: ledger_of(dir, &h.loan),
            amount_minor: 61_899,
        },
        MortgagePart {
            ledger_account_id: h.interest.clone(),
            amount_minor: 138_151,
        },
        MortgagePart {
            ledger_account_id: category.to_string(),
            amount_minor: 44_950,
        },
    ];
    expand_mortgage_payment(&leg, &parts).expect("replacement")
}

fn correct_to(
    dir: &Path,
    target: &str,
    set: accounting_recipes::v2::ChangeSet,
) -> Result<String, String> {
    let mut k = kernel(dir);
    let rev = k.revision().expect("rev");
    ya_app::correct::correct(&mut k, rev, &ya_app_correction(target, set))
        .map(|done| done.replacement_event_id)
        .map_err(|e| e.code.to_string())
}

fn ya_app_correction(
    target: &str,
    set: accounting_recipes::v2::ChangeSet,
) -> accounting_recipes::v2::CorrectionCommit {
    accounting_recipes::v2::CorrectionCommit {
        target_event_id: target.to_string(),
        also_reverse: Vec::new(),
        replacement: set,
    }
}

fn orphans(dir: &Path) -> usize {
    let (events, _) = mortgage::mortgage_facts(&kernel(dir)).expect("facts");
    mortgage::orphan_disbursements(&events).len()
}

#[test]
fn correcting_a_mortgage_payment_reverses_and_reposts_its_escrow_disbursements() {
    let tmp = Tmp::new("escrow-correct");
    let h = household(&tmp.0);
    let tax = category(&tmp.0, "Property tax");
    let hazard = category(&tmp.0, "Hazard insurance");
    let other = category(&tmp.0, "Home reserve");
    let ids = import_rows(
        &tmp.0,
        vec![row(
            &h.checking,
            "dec",
            245_000,
            "2025-12-02",
            "JUNIPER PMT",
        )],
    );
    import(&tmp.0, "layout-a-juniper-2025-12-escrow.txt");
    let app = App::new(&tmp.0, PORT);
    let group = group_for(&board(&tmp.0), &ids[0]);
    assert!(location(&post(
        &app,
        "/e/household/review/commit",
        &[("key", &group.key), ("rev", &rev(&tmp.0))]
    ))
    .contains("done=committed"));
    assert_eq!(markers(&tmp.0), 2);
    assert_eq!(net_current(&tmp.0, &tax), 120_500);

    // Correct the escrow leg to another account: disbursements are reversed
    // and posted again with the replacement, once.
    let target = payment_event(&tmp.0, &ids[0]);
    let replacement_id =
        correct_to(&tmp.0, &target, replacement(&tmp.0, &h, &ids[0], &other)).expect("correct");
    assert_eq!(net_current(&tmp.0, &tax), 120_500, "tax posted once");
    assert_eq!(
        net_current(&tmp.0, &hazard),
        84_200,
        "insurance posted once"
    );
    assert_eq!(net_current(&tmp.0, &other), 44_950);
    assert_eq!(
        markers(&tmp.0),
        2,
        "markers count again for the reposted entries"
    );
    assert_eq!(orphans(&tmp.0), 0);
    // Correcting the superseded payment again writes nothing.
    let before = rev(&tmp.0);
    assert!(correct_to(&tmp.0, &target, replacement(&tmp.0, &h, &ids[0], &other)).is_err());
    assert_eq!(rev(&tmp.0), before);

    // A second correction, and a correction that leaves the mortgage recipe.
    let second = correct_to(
        &tmp.0,
        &replacement_id,
        replacement(&tmp.0, &h, &ids[0], &ledger_of(&tmp.0, &h.escrow)),
    )
    .expect("second");
    assert_eq!(net_current(&tmp.0, &tax), 120_500);
    assert_eq!(net_current(&tmp.0, &hazard), 84_200);
    assert_eq!(net_current(&tmp.0, &other), 0);
    assert_eq!(orphans(&tmp.0), 0);
    let _ = second;

    let books = Books::new(tmp.0.clone());
    let gate = collect(&books, "2025-12").expect("collect");
    assert_eq!(gate.entities[0].orphan_escrow_disbursements, 0);
    let doctor = kernel(&tmp.0).doctor(None).expect("doctor");
    assert_eq!(doctor.exit_status, 0, "{:?}", doctor.findings.len());

    // Review void refuses a committed line, and writes nothing.
    let voided = post(
        &app,
        "/e/household/review/void",
        &[
            ("observation", &ids[0]),
            ("reason", "other"),
            ("rev", &rev(&tmp.0)),
        ],
    );
    assert!(
        location(&voided).contains("done=void_reconciled"),
        "{}",
        location(&voided)
    );
    assert_eq!(net_current(&tmp.0, &tax), 120_500);
}

#[test]
fn correcting_a_mortgage_payment_to_another_recipe_leaves_no_disbursement_posted() {
    let tmp = Tmp::new("escrow-away");
    let h = household(&tmp.0);
    let tax = category(&tmp.0, "Property tax");
    let hazard = category(&tmp.0, "Hazard insurance");
    let escrow_ledger = ledger_of(&tmp.0, &h.escrow);
    let ids = import_rows(
        &tmp.0,
        vec![row(
            &h.checking,
            "dec",
            245_000,
            "2025-12-02",
            "JUNIPER PMT",
        )],
    );
    import(&tmp.0, "layout-a-juniper-2025-12-escrow.txt");
    let app = App::new(&tmp.0, PORT);
    let group = group_for(&board(&tmp.0), &ids[0]);
    assert!(location(&post(
        &app,
        "/e/household/review/commit",
        &[("key", &group.key), ("rev", &rev(&tmp.0))]
    ))
    .contains("done=committed"));
    let target = payment_event(&tmp.0, &ids[0]);
    use accounting_recipes::v2::{expand_recurring_bill, CategoryAccount, Leg};
    let leg = Leg {
        observation_id: ids[0].clone(),
        financial_account_id: h.checking.clone(),
        ledger_account_id: ledger_of(&tmp.0, &h.checking),
        account_kind: "checking".to_string(),
        tracking_mode: "transparent".to_string(),
        direction: "outflow".to_string(),
        amount_minor: 245_000,
        currency: "USD".to_string(),
        occurred_date: "2025-12-02".to_string(),
    };
    let set = expand_recurring_bill(
        &leg,
        &CategoryAccount {
            ledger_account_id: tax.clone(),
            account_type: "expense".to_string(),
        },
    )
    .expect("purchase");
    correct_to(&tmp.0, &target, set).expect("correct away");
    assert_eq!(net_current(&tmp.0, &hazard), 0, "insurance reversed");
    assert_eq!(
        net_current(&tmp.0, &escrow_ledger),
        0,
        "escrow asset back to zero"
    );
    assert_eq!(net_current(&tmp.0, &tax), 245_000);
    assert_eq!(markers(&tmp.0), 0, "markers cleared");
    assert_eq!(orphans(&tmp.0), 0);
    let books = Books::new(tmp.0.clone());
    let gate = collect(&books, "2025-12").expect("collect");
    assert_eq!(gate.entities[0].orphan_escrow_disbursements, 0);
    assert_eq!(kernel(&tmp.0).doctor(None).expect("doctor").exit_status, 0);
}

/// Build a minimal valid PDF 1.4 containing monospaced Courier text lines so
/// pdftotext -layout extracts exact columnar text. Synthetic test helper.
fn render_synthetic_pdf(lines: &[&str]) -> Vec<u8> {
    let mut stream = String::from("BT\n/F1 8 Tf\n");
    let mut y = 760i32;
    for line in lines {
        let escaped = line
            .replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)");
        stream.push_str(&format!("1 0 0 1 24 {y} Tm ({escaped}) Tj\n"));
        y -= 12;
    }
    stream.push_str("ET\n");

    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n");
    let mut offsets = Vec::new();

    let push_obj = |pdf: &mut Vec<u8>, offsets: &mut Vec<usize>, num: usize, body: &str| {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{num} 0 obj\n{body}\nendobj\n").as_bytes());
    };

    push_obj(
        &mut pdf,
        &mut offsets,
        1,
        "<< /Type /Catalog /Pages 2 0 R >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        2,
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        3,
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 900 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        4,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
    );
    push_obj(
        &mut pdf,
        &mut offsets,
        5,
        &format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
    );

    let xref = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    pdf
}

/// Return "pdftotext" when poppler-utils is installed on PATH, or write a tiny
/// local executable shim that asserts -layout and extracts (...) Tj lines
/// from our minimal synthetic PDF 1.4 stream (for CI runners without poppler).
fn pdftotext_cmd_for_test(dir: &Path) -> String {
    if std::process::Command::new("pdftotext")
        .arg("-v")
        .output()
        .is_ok()
    {
        return "pdftotext".to_string();
    }
    let script = dir.join("test-pdftotext.sh");
    let body = r#"#!/bin/sh
set -eu
has_layout=0
pdf=""
for arg in "$@"; do
  case "$arg" in
    -layout) has_layout=1 ;;
    *.pdf|*.PDF) pdf="$arg" ;;
  esac
done
[ "$has_layout" = "1" ] || { echo "missing -layout" >&2; exit 2; }
python3 - "$pdf" <<'PY'
import sys
data = open(sys.argv[1], "rb").read().decode("latin1")
for line in data.splitlines():
    if line.endswith(") Tj") and "(" in line:
        s = line[line.index("(") + 1 : -4]
        print(s.replace(chr(92) + "(", "(").replace(chr(92) + ")", ")").replace(chr(92) * 2, chr(92)))
PY
"#;
    fs::write(&script, body).expect("write test pdftotext");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    script.to_str().unwrap().to_string()
}

fn upload_bytes(app: &App, name: &str, bytes: &[u8]) -> Response {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/pdf\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    app.handle(&request(
        "POST",
        "/e/household/mortgage",
        &format!("multipart/form-data; boundary={BOUNDARY}"),
        body,
    ))
}

#[test]
fn phh_pdf_multi_payment_and_zero_payment_import_end_to_end() {
    let tmp = Tmp::new("phh-pdf");
    let h = household(&tmp.0);
    // Two checking debits matching the October and November PHH payments ($1,444.44 each).
    let ids = import_rows(
        &tmp.0,
        vec![
            row(
                &h.checking,
                "phh-oct",
                144_444,
                "2025-10-02",
                "PHH MORTGAGE",
            ),
            row(
                &h.checking,
                "phh-nov",
                144_444,
                "2025-11-02",
                "PHH MORTGAGE",
            ),
        ],
    );

    let phh_multi = render_synthetic_pdf(&[
        "PHH Mortgage Services                                     www.PHHMortgage.com",
        "Account Number:   9900117310",
        "Monthly mortgage statement dated: November 12, 2025",
        "",
        "Explanation of Amount Due",
        "Principal                                                            $1,200.00",
        "Total Amount Due                                                     $1,500.00",
        "",
        "Transaction Activity",
        "Posted   Received/   Description        Principal ($)  Interest ($)  Escrow ($)  Late Charges, Suspense &  Optional     Total ($)",
        " 10/01   10/01       Payment              $1,111.11      $222.22      $111.11       $0.00       $0.00       $0.00      $1,444.44",
        " 11/01   11/01       Payment              $1,111.11      $222.22      $111.11       $0.00       $0.00       $0.00      $1,444.44",
        " 11/05               County Tax COUNTY NAME   $0.00        $0.00    -$2,222.22       $0.00       $0.00       $0.00      $2,222.22",
    ]);

    let books = Books::new(tmp.0.clone());
    let pdftotext = pdftotext_cmd_for_test(&tmp.0);
    let first = mortgage::import_file_into(&books, "household", &phh_multi, Some(&pdftotext))
        .expect("import phh");
    assert_eq!(first.servicer, Some("phh"));
    assert_eq!(first.loan_last4, "7310");
    assert_eq!(first.statements.len(), 2);
    assert_eq!(first.statements[0].payment_date, "2025-10-01");
    assert_eq!(first.statements[0].outcome, "linked");
    assert_eq!(first.statements[1].payment_date, "2025-11-01");
    assert_eq!(first.statements[1].outcome, "linked");

    // Both bank debits are now mortgage_payment groups on the review board.
    let b = board(&tmp.0);
    assert_eq!(group_for(&b, &ids[0]).recipe_id, "mortgage_payment");
    assert_eq!(group_for(&b, &ids[1]).recipe_id, "mortgage_payment");

    // Escrow disbursement stored on the November statement; full loan number never stored.
    let (stored, _) = mortgage::stored(&kernel(&tmp.0)).expect("stored");
    assert_eq!(stored.len(), 2);
    let nov = stored
        .iter()
        .find(|s| s.statement.payment_date == "2025-11-01")
        .unwrap();
    assert_eq!(nov.statement.escrow_disbursements.len(), 1);
    assert_eq!(nov.statement.escrow_disbursements[0].amount_minor, 222_222);

    // Re-importing the exact same PDF is idempotent.
    let again = mortgage::import_file_into(&books, "household", &phh_multi, Some(&pdftotext))
        .expect("reimport");
    assert_eq!(again.summary_outcome(), "already_linked");
    assert!(again.statements.iter().all(|r| !r.new_document));

    // Full loan number must not appear anywhere in the SQLite file.
    let db_bytes = fs::read(tmp.0.join("db/household.sqlite")).expect("sqlite");
    assert!(
        !db_bytes.windows(10).any(|w| w == b"9900117310"),
        "full loan number must never be persisted"
    );

    // Zero-payment welcome statement succeeds cleanly via HTTP upload with mortgage_no_payments notice.
    let phh_zero = render_synthetic_pdf(&[
        "PHH Mortgage Services                                     www.PHHMortgage.com",
        "Account Number:   9900117310",
        "Monthly mortgage statement dated: October 15, 2025",
        "",
        "Transaction Activity",
        "Posted   Received/   Description        Principal ($)  Interest ($)  Escrow ($)  Late Charges, Suspense &  Optional     Total ($)",
        " 10/01               Escrow Deposit       $0.00          $0.00      $500.00         $0.00       $0.00       $0.00       $500.00",
    ]);
    let mut app = App::new(tmp.0.clone(), PORT);
    app.pdftotext_cmd = Some(pdftotext.clone());
    let resp = upload_bytes(&app, "phh-welcome.pdf", &phh_zero);
    assert_eq!(
        location(&resp),
        "/e/household/mortgage?done=mortgage_no_payments"
    );
    assert_eq!(
        mortgage::stored(&kernel(&tmp.0)).expect("stored").0.len(),
        2
    );
}

#[test]
fn mr_cooper_pdf_uploads_over_http_and_cli_handles_pdfs() {
    let tmp = Tmp::new("cooper-pdf");
    let h = household(&tmp.0);
    let ids = import_rows(
        &tmp.0,
        vec![row(
            &h.checking,
            "coop-oct",
            123_456,
            "2025-10-02",
            "MR COOPER",
        )],
    );

    let cooper_pdf = render_synthetic_pdf(&[
        "MORTGAGE LOAN STATEMENT                                   www.mrcooper.com",
        "STATEMENT DATE         LOAN NUMBER",
        "10/18/2025             4400997310",
        "",
        "EXPLANATION OF AMOUNT DUE",
        "Principal                                                $999.99",
        "Total Amount Due                                       $1,999.98",
        "",
        "TRANSACTION ACTIVITY (09/19/2025 to 10/18/2025)",
        "DATE         DESCRIPTION        TOTAL        PRINCIPAL      INTEREST       ESCROW      OTHER",
        "10/01/2025   Payment         $1,234.56        $111.11     $1,111.11       $12.34",
        "10/03/2025   Principal Payment  $200.00        $200.00",
        "10/05/2025   County Tax Disbursed   -$1,205.00                               -$1,205.00",
        "10/06/2025   Disbursement-Insurance   -$842.00                                 -$842.00",
        "10/07/2025   Reversal-Payment  -$1,234.56    -$111.11    -$1,111.11      -$12.34",
        "",
        "Mr. Cooper is a brand name for Nationstar Mortgage LLC",
    ]);

    let pdftotext = pdftotext_cmd_for_test(&tmp.0);
    let mut app = App::new(tmp.0.clone(), PORT);
    app.pdftotext_cmd = Some(pdftotext.clone());
    let resp = upload_bytes(&app, "cooper-2025-10.pdf", &cooper_pdf);
    assert_eq!(
        location(&resp),
        "/e/household/mortgage?done=mortgage_linked"
    );

    let b = board(&tmp.0);
    assert_eq!(group_for(&b, &ids[0]).recipe_id, "mortgage_payment");

    let (stored, _) = mortgage::stored(&kernel(&tmp.0)).expect("stored");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].statement.total_minor, 123_456);
    assert_eq!(stored[0].statement.escrow_disbursements.len(), 2);

    // CLI ya import-mortgage-statement works on PDFs and prints no amounts or full loan numbers.
    let pdf_path = tmp.0.join("cooper.pdf");
    let zero_path = tmp.0.join("phh-zero.pdf");
    fs::write(&pdf_path, &cooper_pdf).unwrap();
    let zero_pdf = render_synthetic_pdf(&[
        "PHH Mortgage Services                                     www.PHHMortgage.com",
        "Account Number:   9900117310",
        "Monthly mortgage statement dated: October 15, 2025",
        "",
        "Transaction Activity",
        "Posted   Received/   Description        Principal ($)  Interest ($)  Escrow ($)  Late Charges, Suspense &  Optional     Total ($)",
        " 10/01               Initial Principal    $0.00          $0.00        $0.00         $0.00       $0.00       $0.00         $0.00",
    ]);
    fs::write(&zero_path, &zero_pdf).unwrap();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ya"))
        .args([
            "import-mortgage-statement",
            "--entity",
            "household",
            pdf_path.to_str().unwrap(),
            zero_path.to_str().unwrap(),
        ])
        .env("YA_DATA_DIR", &tmp.0)
        .env("YA_PDFTOTEXT", &pdftotext)
        .output()
        .expect("run ya");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("file=1 loan_last4=7310 payment_date=2025-10-01 outcome=already_linked"),
        "{stdout}"
    );
    assert!(
        stdout.contains("file=2 loan_last4=7310 payments=0 outcome=no_payments"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("1234")
            && !stdout.contains("4400997310")
            && !stdout.contains("9900117310"),
        "{stdout}"
    );
}
