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
