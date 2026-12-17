//! Amazon order evidence and splits (slice 12), end to end on SQLite, HTTP
//! and the CLI. Synthetic fixtures only (fixtures/amazon, invented accounts).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::{ImportBatch, Kernel, NewFeed, ObservationInput};
use ya_app::accounts::{create_account, AccountForm};
use ya_app::amazon;
use ya_app::hints;
use ya_app::http::{Request, Response};
use ya_app::paycheck::ReviewInputs;
use ya_app::review::{self, GroupKind, Preview, ReviewBoard, ReviewGroup, Tier};
use ya_app::review_gate::{collect, SplitRecipe};
use ya_app::service::Books;
use ya_app::web::App;

const PORT: u16 = 5197;
const BOUNDARY: &str = "----yaAmazonBoundary7xq1";
const HEADER: &str = "# synthetic\nDate,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id\n";
const ORDERS: &str = "Your Amazon Orders/Order History.csv";
const DIGITAL: &str = "Your Amazon Orders/Digital Content Orders.csv";
const REFUNDS: &str = "Your Returns & Refunds/Refund Details.csv";

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ya-amazon-{name}-{}", std::process::id()));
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

fn export_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/amazon/Your Orders")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(export_dir().join(name)).expect("fixture")
}

fn kernel_of(dir: &Path, slug: &str) -> Kernel {
    Books::new(dir.to_path_buf())
        .entity_kernel(slug)
        .expect("kernel")
        .1
}

fn kernel(dir: &Path) -> Kernel {
    kernel_of(dir, "household")
}

fn category_in(dir: &Path, slug: &str, name: &str) -> String {
    let mut k = kernel_of(dir, slug);
    let rev = k.revision().expect("rev");
    review::add_category(&mut k, rev, name, "expense").expect("category")
}

struct Household {
    card: String,
    card_ledger: String,
    home: String,
    books: String,
    garden: String,
    office: String,
    appliances: String,
    digital: String,
    /// Card lines by name.
    lines: BTreeMap<&'static str, String>,
}

impl Household {
    fn line(&self, name: &str) -> &str {
        &self.lines[name]
    }
}

fn row(
    account: &str,
    external: &str,
    direction: &str,
    amount: i64,
    date: &str,
    memo: &str,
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
            name: "cinder".to_string(),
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

/// (name, direction, amount, date, description) of each synthetic card line.
const CARD_LINES: [(&str, &str, i64, &str, &str); 10] = [
    ("a", "outflow", 3_239, "2025-10-04", "AMAZON MKTPL*SYNTH01"),
    ("b", "outflow", 3_240, "2025-10-06", "AMZN Mktp US*SYNTH02"),
    ("c", "outflow", 3_888, "2025-10-10", "AMAZON.COM*SYNTH03"),
    ("d1", "outflow", 4_000, "2025-10-13", "AMAZON.COM*SYNTH04"),
    ("d2", "outflow", 2_480, "2025-10-14", "AMAZON.COM*SYNTH05"),
    (
        "ebook",
        "outflow",
        999,
        "2025-10-15",
        "AMAZON DIGITAL*SYNTH06",
    ),
    ("e1", "outflow", 1_500, "2025-10-21", "AMAZON MKTPL*SYNTH07"),
    ("e2", "outflow", 1_500, "2025-10-21", "AMAZON MKTPL*SYNTH08"),
    (
        "refund",
        "inflow",
        1_944,
        "2025-10-27",
        "AMAZON MKTPL REFUND*SYNTH09",
    ),
    // Same amount and week as line a, but not Amazon: never matched.
    (
        "cafe",
        "outflow",
        3_239,
        "2025-10-05",
        "CORNER CAFE (SYNTH)",
    ),
];

/// A household with the Cinder Visa card (last 4 5582), six expense
/// categories and the synthetic card lines.
fn household(dir: &Path) -> Household {
    household_with(dir, &[])
}

/// The household without some of the card lines.
fn household_with(dir: &Path, skip: &[&str]) -> Household {
    let books = Books::new(dir.to_path_buf());
    let entity = books
        .registry()
        .expect("registry")
        .create_entity("Household")
        .expect("entity");
    assert_eq!(entity.slug, "household");
    books.ensure_config().expect("config");
    let card = {
        let mut k = kernel(dir);
        create_account(
            &mut k,
            &AccountForm {
                name: "Cinder Visa".to_string(),
                kind: "credit_card".to_string(),
                tracking_mode: "transparent".to_string(),
                institution: String::new(),
                last4: "5582".to_string(),
            },
        )
        .expect("account")
        .financial_account_id
    };
    let card_ledger = kernel(dir)
        .ledger_accounts_for_financial_account(&card)
        .expect("ledger")
        .into_iter()
        .map(|row| row.id)
        .min()
        .expect("ledger");
    let kept: Vec<_> = CARD_LINES
        .iter()
        .filter(|(name, ..)| !skip.contains(name))
        .collect();
    let rows = kept
        .iter()
        .map(|(name, dir, amount, date, memo)| row(&card, name, dir, *amount, date, memo))
        .collect();
    let ids = import_rows(dir, rows);
    let lines = kept.iter().map(|(name, ..)| *name).zip(ids).collect();
    Household {
        card,
        card_ledger,
        home: category_in(dir, "household", "Home goods"),
        books: category_in(dir, "household", "Books"),
        garden: category_in(dir, "household", "Garden"),
        office: category_in(dir, "household", "Office"),
        appliances: category_in(dir, "household", "Appliances"),
        digital: category_in(dir, "household", "Digital media"),
        lines,
    }
}

fn save_rule(dir: &Path, kind: &str, pattern: &str, target: &str, category: Option<&str>) {
    amazon::save_rule(
        &Books::new(dir.to_path_buf()),
        "household",
        kind,
        pattern,
        target,
        category,
    )
    .expect("rule");
}

/// A department rule for every department in the fixture.
fn department_rules(dir: &Path, h: &Household) {
    for (department, category) in [
        ("Home & Kitchen", &h.home),
        ("Books", &h.books),
        ("Garden", &h.garden),
        ("Office Products", &h.office),
        ("Appliances", &h.appliances),
        ("digital", &h.digital),
    ] {
        save_rule(dir, "department", department, "household", Some(category));
    }
}

fn import_export(dir: &Path) -> amazon::Summary {
    let files = vec![fixture(ORDERS), fixture(DIGITAL), fixture(REFUNDS)];
    amazon::import_into(&Books::new(dir.to_path_buf()), "household", &files)
        .expect("import")
        .1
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
    let entity = registry.get("household").expect("get").expect("household");
    ReviewInputs {
        amazon: amazon::inputs(&registry, &entity).expect("inputs"),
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
        .find(|g| {
            g.kind != GroupKind::Reconciled
                && g.members.iter().any(|m| m.observation_id == observation)
        })
        .cloned()
        .expect("a group for the line")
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
    let page = text(&response);
    assert!(!page.contains("<script"), "no JavaScript");
    page
}

fn post(app: &App, target: &str, form: &[(&str, &str)]) -> Response {
    let body: Vec<String> = form
        .iter()
        .map(|(k, v)| format!("{k}={}", v.replace('&', "%26").replace(' ', "+")))
        .collect();
    app.handle(&request(
        "POST",
        target,
        "application/x-www-form-urlencoded",
        body.join("&").into_bytes(),
    ))
}

fn upload(app: &App, files: &[(&str, Vec<u8>)]) -> Response {
    let mut body = Vec::new();
    for (name, bytes) in files {
        body.extend(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/csv\r\n\r\n"
            )
            .into_bytes(),
        );
        body.extend(bytes);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{BOUNDARY}--\r\n").into_bytes());
    app.handle(&request(
        "POST",
        "/e/household/amazon",
        &format!("multipart/form-data; boundary={BOUNDARY}"),
        body,
    ))
}

fn location(response: &Response) -> String {
    assert_eq!(response.status, 303, "{}", text(response));
    response.header("location").expect("location").to_string()
}

fn rev(dir: &Path) -> String {
    kernel(dir).revision().expect("rev").to_string()
}

/// (ledger account id, side) to the sum of its postings, read directly.
fn sums(dir: &Path) -> BTreeMap<(String, String), i64> {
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

fn side(map: &BTreeMap<(String, String), i64>, account: &str, side: &str) -> i64 {
    map.get(&(account.to_string(), side.to_string()))
        .copied()
        .unwrap_or(0)
}

fn commit(app: &App, dir: &Path, key: &str, extra: &[(&str, &str)]) -> String {
    let rev = rev(dir);
    let mut form = vec![("key", key), ("rev", rev.as_str())];
    form.extend_from_slice(extra);
    location(&post(app, "/e/household/review/commit", &form))
}

fn preview_lines(dir: &Path, group: &ReviewGroup, picks: &amazon::Picks) -> Preview {
    review::amazon_view(&kernel(dir), &hint_feed(dir), &inputs(dir), group, picks)
        .expect("view")
        .expect("an Amazon group")
        .1
}

#[test]
fn the_export_is_stored_once_and_charges_match_card_lines() {
    let tmp = Tmp::new("import");
    let h = household(&tmp.0);
    department_rules(&tmp.0, &h);
    let summary = import_export(&tmp.0);
    assert_eq!(
        summary,
        amazon::Summary {
            items: 11,
            charges: 8,
            matched_charges: 6,
            tied_charges: 2,
            refunds: 1,
            matched_refunds: 1,
            bounded: 0,
            unreadable: 0,
        }
    );
    // The same files again: no new evidence, the same matching.
    let (reports, again) = amazon::import_into(
        &Books::new(tmp.0.clone()),
        "household",
        &[fixture(ORDERS), fixture(DIGITAL), fixture(REFUNDS)],
    )
    .expect("again");
    assert!(reports.iter().all(|r| !r.new_document));
    assert_eq!(again, summary);
    // A file that is not an export is refused and nothing is stored.
    let err = amazon::import_into(
        &Books::new(tmp.0.clone()),
        "household",
        &[fixture(ORDERS), b"Date,Merchant,Amount\n".to_vec()],
    )
    .unwrap_err();
    assert_eq!(err.code, "amazon_file");
    assert!(!err.to_string().contains("32.39"));

    let b = board(&tmp.0);
    let order = |name: &str| group_for(&b, h.line(name));
    let a = order("a");
    assert_eq!(a.recipe_id, "amazon_order");
    assert_eq!(a.key, format!("a.{}", h.line("a")));
    assert_eq!(a.tier, Some(Tier::T2));
    assert!(a.why.contains(&"amazon_order") && a.why.contains(&"window"));
    // n:1: one card line for two shipments; 1:n: one shipment, two lines.
    assert_eq!(order("c").members.len(), 1);
    let d = order("d1");
    assert_eq!(d.recipe_id, "amazon_order");
    assert_eq!(d.members.len(), 2);
    assert_eq!(d.key, order("d2").key);
    assert_eq!(order("ebook").recipe_id, "amazon_order");
    assert_eq!(order("refund").recipe_id, "amazon_refund");
    assert_eq!(order("refund").key, format!("ar.{}", h.line("refund")));
    // The tie is refused: the lines stay card purchases, flagged.
    for name in ["e1", "e2"] {
        let g = order(name);
        assert_ne!(g.recipe_id, "amazon_order");
        assert!(g.flags.contains(&"amazon_tie"), "{:?}", g.flags);
    }
    // Not an Amazon line: never matched, even with the same amount.
    assert_ne!(order("cafe").recipe_id, "amazon_order");
    // Never in the bulk Commit run: every Amazon group has a category.
    let (eligible, _) = review::run_plan(&b);
    assert!(eligible.iter().all(|g| !g.recipe_id.starts_with("amazon")));
}

#[test]
fn items_that_share_a_category_stay_one_leg_and_differing_ones_split() {
    let tmp = Tmp::new("legs");
    let h = household(&tmp.0);
    department_rules(&tmp.0, &h);
    import_export(&tmp.0);
    let app = App::new(&tmp.0, PORT);
    let a = group_for(&board(&tmp.0), h.line("a"));
    let page = get(&app, &format!("/e/household/review/group?key={}", a.key));
    assert!(page.contains("One leg: every item shares category and entity"));
    assert!(page.contains("Lumen Desk Lamp (synthetic)"));
    assert!(page.contains("rule:department"));
    assert!(commit(&app, &tmp.0, &a.key, &[]).contains("done=committed"));
    let s = sums(&tmp.0);
    assert_eq!(side(&s, &h.home, "debit"), 3_239, "one leg for both items");
    assert_eq!(side(&s, &h.card_ledger, "credit"), 3_239);

    let b = group_for(&board(&tmp.0), h.line("b"));
    let page = get(&app, &format!("/e/household/review/group?key={}", b.key));
    assert!(page.contains("Split: the items differ in category or entity"));
    assert!(page.contains("Ceramic Mug Set, &quot;Pair&quot; (synthetic)"));
    assert!(commit(&app, &tmp.0, &b.key, &[]).contains("done=committed"));
    let s = sums(&tmp.0);
    assert_eq!(side(&s, &h.books, "debit"), 1_296);
    assert_eq!(side(&s, &h.home, "debit"), 3_239 + 1_944);
    assert_eq!(side(&s, &h.card_ledger, "credit"), 3_239 + 3_240);
    // Committed groups are reconciled and the lines are not offered again.
    let after = board(&tmp.0);
    assert!(after.groups.iter().all(|g| g.kind == GroupKind::Reconciled
        || !g
            .members
            .iter()
            .any(|m| m.observation_id == h.line("a") || m.observation_id == h.line("b"))));
}

#[test]
fn n_to_one_and_one_to_n_commit_to_the_cent() {
    let tmp = Tmp::new("shapes");
    let h = household(&tmp.0);
    department_rules(&tmp.0, &h);
    import_export(&tmp.0);
    let app = App::new(&tmp.0, PORT);
    let c = group_for(&board(&tmp.0), h.line("c"));
    assert!(commit(&app, &tmp.0, &c.key, &[]).contains("done=committed"));
    let d = group_for(&board(&tmp.0), h.line("d1"));
    assert!(commit(&app, &tmp.0, &d.key, &[]).contains("done=committed"));
    let ebook = group_for(&board(&tmp.0), h.line("ebook"));
    assert!(commit(&app, &tmp.0, &ebook.key, &[]).contains("done=committed"));
    let s = sums(&tmp.0);
    assert_eq!(side(&s, &h.garden, "debit"), 1_188 + 2_700);
    assert_eq!(side(&s, &h.office, "debit"), 6_480);
    assert_eq!(side(&s, &h.digital, "debit"), 999);
    assert_eq!(side(&s, &h.card_ledger, "credit"), 3_888 + 6_480 + 999);
}

#[test]
fn unruled_items_need_a_pick_and_remember_saves_asin_rules() {
    let tmp = Tmp::new("picks");
    let h = household(&tmp.0);
    import_export(&tmp.0);
    let a = group_for(&board(&tmp.0), h.line("a"));
    assert_eq!(a.tier, Some(Tier::T3));
    assert!(a.flags.contains(&"item_unresolved"));
    assert_eq!(
        preview_lines(&tmp.0, &a, &amazon::Picks::new()),
        Preview::Missing("item_unresolved")
    );
    let app = App::new(&tmp.0, PORT);
    let page = get(
        &app,
        &format!(
            "/e/household/review/group?key={}&ai.0.category={}&ai.1.category={}",
            a.key, h.home, h.office
        ),
    );
    assert!(page.contains("(your pick)"));
    assert!(page.contains("Split: the items differ"));
    assert!(page.contains("Remember my picks as ASIN rules"));
    // A pick that is not an id is refused before anything is read.
    let bad = commit(&app, &tmp.0, &a.key, &[("ai.0.category", "not-an-id")]);
    assert!(bad.contains("done=bad_pick"), "{bad}");
    // A category of the wrong type is refused.
    let refused = commit(
        &app,
        &tmp.0,
        &a.key,
        &[
            ("ai.0.category", &h.card_ledger),
            ("ai.1.category", &h.home),
        ],
    );
    assert!(refused.contains("done=bad_category"), "{refused}");
    let done = commit(
        &app,
        &tmp.0,
        &a.key,
        &[
            ("ai.0.category", &h.home),
            ("ai.1.category", &h.home),
            ("save_default", "1"),
        ],
    );
    assert!(done.contains("done=committed"), "{done}");
    let s = sums(&tmp.0);
    assert_eq!(side(&s, &h.home, "debit"), 3_239);
    let rules = inputs(&tmp.0).amazon.rules;
    let mut asins: Vec<&str> = rules.iter().map(|r| r.pattern.as_str()).collect();
    asins.sort();
    assert_eq!(asins, ["B0SYNTH0A1", "B0SYNTH0A2"]);
    assert!(rules
        .iter()
        .all(|r| r.kind == amazon::RuleKind::Asin
            && r.category_id.as_deref() == Some(h.home.as_str())));
}

#[test]
fn the_narrowest_rule_wins_and_another_entitys_item_commits_both_halves() {
    let tmp = Tmp::new("entity");
    let h = household(&tmp.0);
    let books = Books::new(tmp.0.clone());
    let side_entity = books
        .registry()
        .expect("registry")
        .create_entity("Sidecar")
        .expect("entity");
    let side_category = category_in(&tmp.0, &side_entity.slug, "Supplies");
    department_rules(&tmp.0, &h);
    // A product regex beats the department rule for the journal.
    save_rule(
        &tmp.0,
        "product_regex",
        "^field notes",
        "household",
        Some(&h.office),
    );
    // An ASIN rule sends the mug to the other entity.
    save_rule(
        &tmp.0,
        "asin",
        "B0SYNTH0B2",
        &side_entity.slug,
        Some(&side_category),
    );
    import_export(&tmp.0);
    let b = group_for(&board(&tmp.0), h.line("b"));
    assert!(b.flags.contains(&"cross_entity_leg"), "{:?}", b.flags);
    // Every item resolved: an item of another entity no longer blocks.
    assert_eq!(b.tier, Some(Tier::T2));
    let app = App::new(&tmp.0, PORT);
    let page = get(&app, &format!("/e/household/review/group?key={}", b.key));
    assert!(page.contains("rule:asin") && page.contains("rule:product_regex"));
    // No due-to/due-from accounts yet: a clear refusal, nothing written.
    assert!(page.contains("due-to/due-from accounts between these two entities are not set up"));
    let before = rev(&tmp.0);
    let side_before = kernel_of(&tmp.0, "sidecar").revision().expect("rev");
    let refused = commit(&app, &tmp.0, &b.key, &[]);
    assert!(
        refused.contains("done=inter_entity_unresolved"),
        "{refused}"
    );
    assert_eq!(rev(&tmp.0), before, "a refusal writes nothing");
    assert_eq!(
        kernel_of(&tmp.0, "sidecar").revision().expect("rev"),
        side_before
    );
    // An unknown entity pick is refused.
    let unknown = commit(&app, &tmp.0, &b.key, &[("ai.1.entity", "nobody")]);
    assert!(unknown.contains("done=bad_entity"), "{unknown}");
    // Set up both sides, then Commit writes a half in each entity.
    for (slug, other) in [("household", "sidecar"), ("sidecar", "household")] {
        let made = post(
            &app,
            &format!("/e/{slug}/inter-entity/create"),
            &[("counterpart", other)],
        );
        assert!(location(&made).contains("done=pair_created"));
    }
    let page = get(&app, &format!("/e/household/review/group?key={}", b.key));
    assert!(page.contains("Household (this entity)") && page.contains("Due from Sidecar"));
    assert!(page.contains("Due to Household") && page.contains("Supplies"));
    let done = commit(&app, &tmp.0, &b.key, &[]);
    assert!(done.contains("done=committed"), "{done}");
    let s = sums(&tmp.0);
    assert_eq!(side(&s, &h.office, "debit"), 1_296);
    let view = ya_app::reimburse::reimbursements(&books, "household").expect("view");
    assert_eq!(view.claims.len(), 1);
    assert_eq!(view.claims[0].direction, "receivable");
    assert_eq!(view.claims[0].remaining_minor, 1_944);
    assert!(view.findings.is_empty(), "{:?}", view.findings);
    let theirs = ya_app::reimburse::reimbursements(&books, "sidecar").expect("view");
    assert_eq!(theirs.claims[0].direction, "payable");
    assert_eq!(theirs.claims[0].instance, view.claims[0].instance);
}

#[test]
fn a_refund_maps_back_to_the_category_its_item_was_booked_to() {
    let tmp = Tmp::new("refund");
    let h = household(&tmp.0);
    department_rules(&tmp.0, &h);
    import_export(&tmp.0);
    // Before the order is committed, the refund follows the rules.
    let refund = group_for(&board(&tmp.0), h.line("refund"));
    let Preview::Lines(lines) = preview_lines(&tmp.0, &refund, &amazon::Picks::new()) else {
        panic!("a preview");
    };
    assert!(lines
        .iter()
        .any(|l| l.side == "credit" && l.account_name == "Home goods"));
    // The order books the mug to Appliances by a pick; the refund follows it.
    let app = App::new(&tmp.0, PORT);
    let b = group_for(&board(&tmp.0), h.line("b"));
    assert!(
        commit(&app, &tmp.0, &b.key, &[("ai.1.category", &h.appliances)])
            .contains("done=committed")
    );
    let refund = group_for(&board(&tmp.0), h.line("refund"));
    let page = get(
        &app,
        &format!("/e/household/review/group?key={}", refund.key),
    );
    assert!(page.contains("Amazon refund") && page.contains("committed"));
    assert!(commit(&app, &tmp.0, &refund.key, &[]).contains("done=committed"));
    let s = sums(&tmp.0);
    assert_eq!(side(&s, &h.appliances, "debit"), 1_944);
    assert_eq!(
        side(&s, &h.appliances, "credit"),
        1_944,
        "the refund credits the booked category"
    );
    assert_eq!(side(&s, &h.card_ledger, "debit"), 1_944);
}

fn monarch_csv(rows: &[(&str, &str, &str, &str)]) -> String {
    let mut csv = HEADER.to_string();
    for (index, (merchant, category, amount, date)) in rows.iter().enumerate() {
        csv.push_str(&format!(
            "{date},{merchant},{category},Cinder Visa (...5582),SYNTH,,{amount},,Casey Sample,Reviewed,2025-11-01 09:00:00,Rowan Checker,false,m-amazon-{index}\n"
        ));
    }
    csv
}

#[test]
fn amazon_evidence_outranks_monarch_splits_and_uniform_splits_need_no_declaration() {
    let tmp = Tmp::new("monarch");
    // The cafe line would tie with line a for Monarch; use a grocer instead.
    let mut h = household_with(&tmp.0, &["cafe"]);
    // The watering can is office kit, so line c is a real split.
    save_rule(&tmp.0, "asin", "B0SYNTH0C2", "household", Some(&h.office));
    let grocer = import_rows(
        &tmp.0,
        vec![row(
            &h.card,
            "grocer",
            "outflow",
            4_521,
            "2025-10-08",
            "GREEN GROCER (SYNTH)",
        )],
    )
    .remove(0);
    h.lines.insert("grocer", grocer);
    department_rules(&tmp.0, &h);
    let books = Books::new(tmp.0.clone());
    hints::save_mapping(&books, "household", "last4", &h.card, "").expect("mapping");
    hints::import_csv(
        &books,
        &monarch_csv(&[
            // Line a: Monarch split two ways; Amazon says one leg.
            ("Amazon (fictional)", "Shopping", "-26.99", "2025-10-04"),
            ("Amazon (fictional)", "Garden", "-5.40", "2025-10-04"),
            // Line b: Monarch split by item, as Amazon does.
            ("Amazon (fictional)", "Books", "-12.96", "2025-10-06"),
            ("Amazon (fictional)", "Shopping", "-19.44", "2025-10-06"),
            // Line c: Monarch split differently from the items.
            ("Amazon (fictional)", "Garden", "-20.00", "2025-10-10"),
            ("Amazon (fictional)", "Shopping", "-18.88", "2025-10-10"),
            // The grocer: one category twice, no Amazon evidence.
            (
                "Green Grocer (fictional)",
                "Groceries",
                "-40.00",
                "2025-10-08",
            ),
            (
                "Green Grocer (fictional)",
                "Groceries",
                "-5.21",
                "2025-10-08",
            ),
        ]),
        false,
    )
    .expect("hints");
    // Before the export, line a is a split card purchase.
    let before = group_for(&board(&tmp.0), h.line("a"));
    assert!(before.flags.contains(&"split_hint"));
    let gate = collect(&books, "2025-10").expect("collect");
    let mut uniform = gate.entities[0].split_uniform.clone();
    uniform.sort();
    assert_eq!(uniform, vec![h.line("grocer").to_string()]);

    import_export(&tmp.0);
    let b = board(&tmp.0);
    let a = group_for(&b, h.line("a"));
    assert_eq!(a.recipe_id, "amazon_order", "evidence claims the line");
    assert!(a.split_legs.is_empty());
    assert!(a.why.contains(&"monarch_hint"));
    assert!(group_for(&b, h.line("b")).why.contains(&"monarch_hint"));
    let c = group_for(&b, h.line("c"));
    assert!(c.flags.contains(&"monarch_split_differs"), "{:?}", c.flags);
    let gate = collect(&books, "2025-10").expect("collect");
    let facts = &gate.entities[0];
    let verdict = |name: &str| {
        facts
            .split_recipe
            .iter()
            .find(|(id, _)| id == h.line(name))
            .map(|(_, v)| *v)
    };
    assert_eq!(verdict("a"), Some(SplitRecipe::Agrees));
    assert_eq!(verdict("b"), Some(SplitRecipe::Agrees));
    // c: a real split whose amounts differ from Monarch's: flagged.
    assert_eq!(verdict("c"), Some(SplitRecipe::Mismatch));
    let mut uniform = facts.split_uniform.clone();
    uniform.sort();
    let mut want = vec![h.line("a").to_string(), h.line("grocer").to_string()];
    want.sort();
    assert_eq!(
        uniform, want,
        "b is a real split; b and c are real splits; a and the grocer are uniform"
    );
    // Committed, the verdicts stand.
    let app = App::new(&tmp.0, PORT);
    assert!(commit(&app, &tmp.0, &a.key, &[]).contains("done=committed"));
    let gate = collect(&books, "2025-10").expect("collect");
    assert!(gate.entities[0]
        .split_recipe
        .iter()
        .any(|(id, v)| id == h.line("a") && *v == SplitRecipe::Agrees));
}

#[test]
fn the_upload_page_imports_files_and_saves_rules_with_prg() {
    let tmp = Tmp::new("http");
    let h = household(&tmp.0);
    let app = App::new(&tmp.0, PORT);
    let page = get(&app, "/e/household/amazon");
    assert!(page.contains("Amazon orders") && page.contains("No item rules yet."));
    let empty = upload(&app, &[]);
    assert!(location(&empty).contains("done=amazon_choose"));
    let bad = upload(&app, &[("x.csv", b"Date,Merchant,Amount\n".to_vec())]);
    assert!(location(&bad).contains("done=amazon_file"));
    let done = upload(
        &app,
        &[
            ("Order History.csv", fixture(ORDERS)),
            ("Digital Content Orders.csv", fixture(DIGITAL)),
            ("Refund Details.csv", fixture(REFUNDS)),
        ],
    );
    assert!(location(&done).contains("done=amazon_imported"));
    let page = get(&app, "/e/household/amazon?done=amazon_imported");
    assert!(page.contains("Amazon export stored as evidence."));
    assert!(page.contains("<td>Inferred charges</td><td class=\"num\">8</td>"));
    assert!(
        !page.contains("B0SYNTH") && !page.contains("32.39"),
        "counts only"
    );
    let saved = location(&post(
        &app,
        "/e/household/amazon/rules",
        &[
            ("kind", "department"),
            ("pattern", "Home & Kitchen"),
            ("entity", "household"),
            ("category", &h.home),
        ],
    ));
    assert!(saved.contains("done=amazon_rule_saved"), "{saved}");
    let refused = location(&post(
        &app,
        "/e/household/amazon/rules",
        &[
            ("kind", "product_regex"),
            ("pattern", "("),
            ("entity", "household"),
        ],
    ));
    assert!(refused.contains("done=rule_regex_invalid"), "{refused}");
    let page = get(&app, "/e/household/amazon");
    assert!(page.contains("Home &amp; Kitchen") && page.contains("Home goods"));
    // Host and Origin guards hold for these routes too.
    let mut forged = request(
        "POST",
        "/e/household/amazon/rules",
        "application/x-www-form-urlencoded",
        b"kind=asin".to_vec(),
    );
    forged.headers.retain(|(k, _)| k != "Origin");
    forged
        .headers
        .push(("Origin".to_string(), "http://evil.example".to_string()));
    assert_eq!(app.handle(&forged).status, 403);
}

#[test]
fn the_cli_imports_the_export_folder_and_prints_counts_only() {
    let tmp = Tmp::new("cli");
    household(&tmp.0);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ya"))
        .args(["import-amazon-orders", "--entity", "household"])
        .arg(export_dir())
        .env("YA_DATA_DIR", &tmp.0)
        .output()
        .expect("ya");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("kind=order_history rows=10"), "{stdout}");
    assert!(stdout.contains("items=11 charges=8 matched_charges=6 tied_charges=2 refunds=1 matched_refunds=1 bounded=0"), "{stdout}");
    for secret in ["B0SYNTH", "900-SYNTH00", "32.39", "Lamp", "Casey"] {
        assert!(!stdout.contains(secret), "{stdout}");
    }
    let bad = std::process::Command::new(env!("CARGO_BIN_EXE_ya"))
        .args(["import-amazon-orders", "--entity", "household"])
        .arg(export_dir().join("../README.md"))
        .env("YA_DATA_DIR", &tmp.0)
        .output()
        .expect("ya");
    assert!(!bad.status.success());
    let stderr = String::from_utf8(bad.stderr).unwrap();
    assert!(
        stderr.contains("code=not_amazon") || stderr.contains("amazon_file"),
        "{stderr}"
    );
}

/// Digital Content Orders.csv used to fail the whole file (`code=amount
/// column=transaction amount`) when a row said "Not Applicable". Those rows
/// are a missing amount, the same as empty and "Not Available", and the paid
/// rows are stored.
#[test]
fn digital_content_orders_with_not_applicable_amounts_import_and_store() {
    let tmp = Tmp::new("digital-na");
    Books::new(tmp.0.clone())
        .registry()
        .expect("registry")
        .create_entity("Household")
        .expect("entity");
    let csv = "\
# synthetic
Order ID,Order Date,Product Name,ASIN,Seller Of Record,Base Currency Code,Transaction Amount
D01-SYNTH00-0092,2025-11-03T10:00:00Z,Synthetic Preview Clip,B0SYNTHDG2,Example Digital Seller (synthetic),USD,Not Applicable
D01-SYNTH00-0091,2025-11-02T10:00:00Z,Synthetic Audio Guide,B0SYNTHDG1,Example Digital Seller (synthetic),USD,4.50
D01-SYNTH00-0093,2025-11-04T10:00:00Z,Synthetic Bonus Track,B0SYNTHDG3,Example Digital Seller (synthetic),USD,not applicable
D01-SYNTH00-0094,2025-11-05T10:00:00Z,Synthetic Liner Notes,B0SYNTHDG4,Example Digital Seller (synthetic),USD,\"  NOT APPLICABLE  \"
";
    let (reports, summary) = amazon::import_into(
        &Books::new(tmp.0.clone()),
        "household",
        &[csv.as_bytes().to_vec()],
    )
    .expect("Not Applicable rows must not fail the import");
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].kind, amazon::FileKind::DigitalOrders);
    assert!(reports[0].new_document);
    assert_eq!(reports[0].rows, 1);
    assert_eq!(summary.items, 1);
    assert_eq!(summary.charges, 1);
    assert_eq!(summary.unreadable, 0);

    let (files, unreadable) = amazon::stored(&kernel(&tmp.0)).expect("stored");
    assert_eq!(unreadable, 0);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].kind, amazon::FileKind::DigitalOrders);
    let items = &files[0].export.items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].order_id, "D01-SYNTH00-0091");
    assert_eq!(items[0].asin, "B0SYNTHDG1");
    assert_eq!(items[0].product, "Synthetic Audio Guide");
    assert_eq!(items[0].amount_minor, 450);
    assert_eq!(items[0].order_date, "2025-11-02");
    assert_eq!(items[0].ship_date.as_deref(), Some("2025-11-02"));
    assert!(items[0].digital);
    assert_eq!(items[0].currency, "USD");
    let stored_ids: Vec<&str> = items.iter().map(|item| item.order_id.as_str()).collect();
    assert_eq!(stored_ids, ["D01-SYNTH00-0091"]);
}
