//! Cross-entity charges and reimbursements (ADR 0013) end to end over the
//! web handlers: a card line booked to another entity commits a half in each
//! entity, reimbursements settle the claims in parts, the review gate sees
//! the halves, and a missing half is written from its stored spec.
//! Synthetic data only.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::{ImportBatch, Kernel, NewFeed, ObservationInput};
use ya_app::accounts::{create_account, AccountForm};
use ya_app::http::{Request, Response};
use ya_app::reimburse;
use ya_app::review::{self, GroupKind, ReviewGroup};
use ya_app::review_gate::collect;
use ya_app::service::Books;
use ya_app::web::App;

const PORT: u16 = 5185;

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ya-cross-{name}-{}", std::process::id()));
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

fn kernel(dir: &Path, slug: &str) -> Kernel {
    Books::new(dir.to_path_buf())
        .entity_kernel(slug)
        .expect("kernel")
        .1
}

fn account(dir: &Path, slug: &str, name: &str, kind: &str, last4: &str) -> String {
    let mut k = kernel(dir, slug);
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

fn category(dir: &Path, slug: &str, name: &str) -> String {
    let mut k = kernel(dir, slug);
    let rev = k.revision().expect("rev");
    review::add_category(&mut k, rev, name, "expense").expect("category")
}

fn row(
    account: &str,
    external: &str,
    direction: &str,
    amount: i64,
    date: &str,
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
        description: format!("SYNTHETIC {external}"),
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

fn import(dir: &Path, slug: &str, rows: Vec<ObservationInput>) -> Vec<String> {
    let mut k = kernel(dir, slug);
    let rev = k.revision().expect("rev");
    let mut tx = k.begin_transaction(Some(rev)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: "synthetic".to_string(),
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

struct Pair {
    books: Books,
    card: String,
    household_bank: String,
    sidecar_bank: String,
    supplies: String,
    /// The household card line booked to Sidecar.
    charge: String,
}

/// Household (a card and checking) and Sidecar (checking and a Supplies
/// category), with one household card line of 120.00.
fn pair(dir: &Path) -> Pair {
    let books = Books::new(dir.to_path_buf());
    let mut registry = books.registry().expect("registry");
    assert_eq!(
        registry.create_entity("Household").expect("entity").slug,
        "household"
    );
    assert_eq!(
        registry.create_entity("Sidecar").expect("entity").slug,
        "sidecar"
    );
    books.ensure_config().expect("config");
    let card = account(dir, "household", "Cinder Visa", "credit_card", "5582");
    let household_bank = account(dir, "household", "Ember Checking", "checking", "4410");
    let sidecar_bank = account(dir, "sidecar", "Sidecar Checking", "checking", "7731");
    let supplies = category(dir, "sidecar", "Supplies");
    let charge = import(
        dir,
        "household",
        vec![row(&card, "charge", "outflow", 12_000, "2025-10-03")],
    )
    .remove(0);
    Pair {
        books,
        card,
        household_bank,
        sidecar_bank,
        supplies,
        charge,
    }
}

fn group_for(dir: &Path, slug: &str, observation: &str) -> ReviewGroup {
    let board = review::load(&kernel(dir, slug), &[], &Default::default(), None).expect("board");
    board
        .groups
        .into_iter()
        .find(|g| {
            g.kind != GroupKind::Reconciled
                && g.members.iter().any(|m| m.observation_id == observation)
        })
        .expect("a group for the line")
}

fn request(method: &str, target: &str, body: Vec<u8>, host: &str, origin: Option<&str>) -> Request {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = vec![("Host".to_string(), host.to_string())];
    if method == "POST" {
        headers.push((
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ));
    }
    if let Some(origin) = origin {
        headers.push(("Origin".to_string(), origin.to_string()));
    }
    Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body,
    }
}

fn host() -> String {
    format!("127.0.0.1:{PORT}")
}

fn origin() -> String {
    format!("http://127.0.0.1:{PORT}")
}

fn text(response: &Response) -> String {
    String::from_utf8(response.body.clone()).expect("utf8")
}

fn get(app: &App, target: &str) -> String {
    let response = app.handle(&request("GET", target, Vec::new(), &host(), None));
    assert_eq!(response.status, 200, "{}", text(&response));
    let page = text(&response);
    assert!(!page.contains("<script"), "no JavaScript");
    page
}

fn form(fields: &[(&str, &str)]) -> Vec<u8> {
    fields
        .iter()
        .map(|(k, v)| format!("{k}={}", v.replace('&', "%26").replace(' ', "+")))
        .collect::<Vec<_>>()
        .join("&")
        .into_bytes()
}

fn post(app: &App, target: &str, fields: &[(&str, &str)]) -> String {
    let response = app.handle(&request(
        "POST",
        target,
        form(fields),
        &host(),
        Some(&origin()),
    ));
    assert_eq!(response.status, 303, "{}", text(&response));
    response.header("location").expect("location").to_string()
}

fn rev(dir: &Path, slug: &str) -> i64 {
    kernel(dir, slug).revision().expect("rev")
}

fn set_up_pair_accounts(app: &App) {
    for (slug, other) in [("household", "sidecar"), ("sidecar", "household")] {
        let done = post(
            app,
            &format!("/e/{slug}/inter-entity/create"),
            &[("counterpart", other)],
        );
        assert!(done.contains("done=pair_created"), "{done}");
    }
}

/// Book the household card line to Sidecar's Supplies through the review page.
fn book_to_sidecar(app: &App, dir: &Path, p: &Pair) {
    let group = group_for(dir, "household", &p.charge);
    assert!(review::cross_eligible(&group), "{:?}", group.recipe_id);
    let page = get(
        app,
        &format!(
            "/e/household/review/group?key={}&xe=sidecar&xc={}",
            group.key, p.supplies
        ),
    );
    assert!(page.contains("Belongs to another entity"));
    assert!(page.contains("Household (this entity)") && page.contains("Due from Sidecar"));
    assert!(page.contains("Due to Household") && page.contains("Supplies"));
    let rev = rev(dir, "household").to_string();
    let done = post(
        app,
        "/e/household/review/commit",
        &[
            ("key", &group.key),
            ("rev", &rev),
            ("xe", "sidecar"),
            ("xc", &p.supplies),
        ],
    );
    assert!(done.contains("done=committed"), "{done}");
}

fn remaining(books: &Books, slug: &str) -> Vec<(String, i64)> {
    reimburse::reimbursements(books, slug)
        .expect("view")
        .claims
        .into_iter()
        .map(|c| (c.direction, c.remaining_minor))
        .collect()
}

/// Settle the one candidate through the page; returns the redirect.
fn settle(app: &App, books: &Books) -> String {
    let view = reimburse::reimbursements(books, "household").expect("view");
    assert_eq!(view.candidates.len(), 1, "{:?}", view.candidates);
    let key = view.candidates[0].key.clone();
    let page = get(
        app,
        &format!("/e/household/reimbursements/settle?key={key}"),
    );
    assert!(
        page.contains("Due to Household") && page.contains("Due from Sidecar"),
        "{page}"
    );
    let plan = reimburse::settlement(books, &key).expect("plan");
    post(
        app,
        "/e/household/reimbursements/settle",
        &[
            ("key", &key),
            ("drev", &plan.debtor_revision.to_string()),
            ("crev", &plan.creditor_revision.to_string()),
        ],
    )
}

#[test]
fn a_card_line_of_another_entity_commits_both_halves_and_settles_in_parts() {
    let tmp = Tmp::new("settle");
    let p = pair(&tmp.0);
    let app = App::new(&tmp.0, PORT);
    // Unresolved pair accounts refuse clearly and write nothing.
    let group = group_for(&tmp.0, "household", &p.charge);
    let (h0, s0) = (rev(&tmp.0, "household"), rev(&tmp.0, "sidecar"));
    let refused = post(
        &app,
        "/e/household/review/commit",
        &[
            ("key", &group.key),
            ("rev", &h0.to_string()),
            ("xe", "sidecar"),
            ("xc", &p.supplies),
        ],
    );
    assert!(
        refused.contains("done=inter_entity_unresolved"),
        "{refused}"
    );
    assert_eq!((rev(&tmp.0, "household"), rev(&tmp.0, "sidecar")), (h0, s0));
    // Booking to this entity itself is not a cross-entity charge.
    let own = post(
        &app,
        "/e/household/review/commit",
        &[
            ("key", &group.key),
            ("rev", &h0.to_string()),
            ("xe", "household"),
            ("xc", &p.supplies),
        ],
    );
    assert!(own.contains("done=cross_entity_self"), "{own}");

    set_up_pair_accounts(&app);
    book_to_sidecar(&app, &tmp.0, &p);
    assert_eq!(
        remaining(&p.books, "household"),
        vec![("receivable".to_string(), 12_000)]
    );
    assert_eq!(
        remaining(&p.books, "sidecar"),
        vec![("payable".to_string(), 12_000)]
    );
    let page = get(&app, "/e/household/reimbursements");
    assert!(
        page.contains("Sidecar") && page.contains("120.00"),
        "{page}"
    );

    // Sidecar pays back 70.00 now: the claim goes partial on both sides.
    import(
        &tmp.0,
        "sidecar",
        vec![row(&p.sidecar_bank, "pay1", "outflow", 7_000, "2025-10-20")],
    );
    import(
        &tmp.0,
        "household",
        vec![row(
            &p.household_bank,
            "got1",
            "inflow",
            7_000,
            "2025-10-21",
        )],
    );
    let done = settle(&app, &p.books);
    assert!(done.contains("done=settled"), "{done}");
    assert_eq!(
        remaining(&p.books, "household"),
        vec![("receivable".to_string(), 5_000)]
    );
    assert_eq!(
        remaining(&p.books, "sidecar"),
        vec![("payable".to_string(), 5_000)]
    );

    // 80.00 more than the 50.00 still owed is not a candidate, and its key
    // is refused with nothing written.
    let over_s = import(
        &tmp.0,
        "sidecar",
        vec![row(&p.sidecar_bank, "pay2", "outflow", 8_000, "2025-10-25")],
    );
    let over_h = import(
        &tmp.0,
        "household",
        vec![row(
            &p.household_bank,
            "got2",
            "inflow",
            8_000,
            "2025-10-25",
        )],
    );
    assert!(reimburse::reimbursements(&p.books, "household")
        .expect("view")
        .candidates
        .is_empty());
    let key = ya_app::cross_entity::settlement_key("sidecar", &over_s[0], "household", &over_h[0]);
    let (h1, s1) = (rev(&tmp.0, "household"), rev(&tmp.0, "sidecar"));
    assert!(reimburse::commit_settlement(&p.books, &key, s1, h1).is_err());
    assert_eq!((rev(&tmp.0, "household"), rev(&tmp.0, "sidecar")), (h1, s1));

    // The last 50.00 nets the claim to zero: Completed on both sides.
    import(
        &tmp.0,
        "sidecar",
        vec![row(&p.sidecar_bank, "pay3", "outflow", 5_000, "2025-10-28")],
    );
    import(
        &tmp.0,
        "household",
        vec![row(
            &p.household_bank,
            "got3",
            "inflow",
            5_000,
            "2025-10-29",
        )],
    );
    let done = settle(&app, &p.books);
    assert!(done.contains("done=settled"), "{done}");
    assert_eq!(
        remaining(&p.books, "household"),
        vec![("receivable".to_string(), 0)]
    );
    assert_eq!(
        remaining(&p.books, "sidecar"),
        vec![("payable".to_string(), 0)]
    );
    let counts = reimburse::reimbursement_counts(&p.books, "household").expect("counts");
    assert_eq!((counts.open_receivable, counts.completed), (0, 1));
    assert_eq!(
        counts.pairs,
        vec![("sidecar".to_string(), "saved", "saved")]
    );

    // The review gate sees three paired halves per entity and no findings.
    let gate = collect(&p.books, "2025-10").expect("collect");
    for facts in &gate.entities {
        assert_eq!(facts.cross_halves, 3, "{}", facts.slug);
        assert_eq!(facts.open_claims, 0);
        assert!(
            facts.cross_findings.is_empty(),
            "{:?}",
            facts.cross_findings
        );
    }
    let _ = &p.card;
}

#[test]
fn reimbursement_routes_keep_the_host_and_origin_guards_and_escape() {
    let tmp = Tmp::new("guards");
    let p = pair(&tmp.0);
    let app = App::new(&tmp.0, PORT);
    for target in [
        "/e/household/reimbursements/settle",
        "/e/household/reimbursements/halves",
        "/e/household/inter-entity",
        "/e/household/inter-entity/create",
    ] {
        let body = form(&[("counterpart", "sidecar")]);
        let bad_origin = app.handle(&request(
            "POST",
            target,
            body.clone(),
            &host(),
            Some("http://evil.test"),
        ));
        assert_eq!(bad_origin.status, 403, "{target}");
        let bad_host = app.handle(&request("POST", target, body, "evil.test", Some(&origin())));
        assert_eq!(bad_host.status, 403, "{target}");
    }
    for target in ["/e/household/reimbursements", "/e/household/inter-entity"] {
        let bad_host = app.handle(&request("GET", target, Vec::new(), "evil.test", None));
        assert_eq!(bad_host.status, 403, "{target}");
    }
    let junk = get(&app, "/e/household/reimbursements?done=%3Cscript%3E");
    assert!(!junk.contains("<script"));
    // A key that names neither end, or markup, goes back with "gone".
    let response = app.handle(&request(
        "GET",
        "/e/household/reimbursements/settle?key=%3Cb%3E",
        Vec::new(),
        &host(),
        None,
    ));
    assert_eq!(response.status, 303);
    // Entity names are escaped on the inter-entity page.
    p.books
        .registry()
        .expect("registry")
        .create_entity("Tom & Co <Synthetic>")
        .expect("entity");
    let page = get(&app, "/e/household/inter-entity");
    assert!(page.contains("Tom &amp; Co &lt;Synthetic&gt;"), "{page}");
    assert!(!page.contains("<Synthetic>"));
}

/// The db files of one entity, to put a book back as it was.
fn snapshot(dir: &Path, slug: &str) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    ["sqlite", "sqlite-wal", "sqlite-shm"]
        .iter()
        .map(|ext| {
            let path = dir.join("db").join(format!("{slug}.{ext}"));
            let bytes = fs::read(&path).ok();
            (path, bytes)
        })
        .collect()
}

fn restore(files: &BTreeMap<PathBuf, Option<Vec<u8>>>) {
    for (path, bytes) in files {
        match bytes {
            Some(bytes) => fs::write(path, bytes).expect("restore"),
            None => {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[test]
fn a_missing_counterpart_half_is_found_by_the_gate_and_written_from_its_spec() {
    let tmp = Tmp::new("repair");
    let p = pair(&tmp.0);
    let app = App::new(&tmp.0, PORT);
    set_up_pair_accounts(&app);
    // As if the second write had failed: Sidecar's books lose its half.
    let before = snapshot(&tmp.0, "sidecar");
    book_to_sidecar(&app, &tmp.0, &p);
    restore(&before);
    let view = reimburse::reimbursements(&p.books, "household").expect("view");
    assert_eq!(view.findings.len(), 1, "{:?}", view.findings);
    assert_eq!(view.findings[0].code, "missing_half");
    assert!(view.findings[0].writable);
    let gate = collect(&p.books, "2025-10").expect("collect");
    let household = gate
        .entities
        .iter()
        .find(|e| e.slug == "household")
        .expect("household");
    assert_eq!(household.cross_findings.len(), 1);
    assert_eq!(household.cross_findings[0].1, "missing_half");
    let page = get(&app, "/e/household/reimbursements");
    assert!(page.contains("half is missing") && page.contains("Write the missing halves"));
    // Writing it from the stored spec pairs the halves.
    let done = post(&app, "/e/household/reimbursements/halves", &[]);
    assert!(done.contains("done=halves_written"), "{done}");
    assert!(reimburse::reimbursements(&p.books, "household")
        .expect("view")
        .findings
        .is_empty());
    assert_eq!(
        remaining(&p.books, "sidecar"),
        vec![("payable".to_string(), 12_000)]
    );
    let gate = collect(&p.books, "2025-10").expect("collect");
    assert!(gate.entities.iter().all(|e| e.cross_findings.is_empty()));
    // A second run writes nothing more.
    assert_eq!(
        reimburse::write_missing_halves(&p.books, "household").expect("write"),
        0
    );
}

#[test]
fn the_cli_sets_pair_accounts_and_prints_counts_only() {
    let tmp = Tmp::new("cli");
    let _p = pair(&tmp.0);
    let ya = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_ya"))
            .args(args)
            .env("YA_DATA_DIR", &tmp.0)
            .output()
            .expect("ya")
    };
    let made = ya(&[
        "inter-entity",
        "--entity",
        "household",
        "--counterpart",
        "sidecar",
        "--create",
    ]);
    assert!(made.status.success());
    assert_eq!(
        String::from_utf8_lossy(&made.stdout).trim(),
        "saved created_accounts=2"
    );
    let bad = ya(&[
        "inter-entity",
        "--entity",
        "household",
        "--counterpart",
        "nobody",
        "--create",
    ]);
    assert!(!bad.status.success());
    let usage = ya(&["inter-entity", "--entity", "household"]);
    assert!(!usage.status.success());
    let out = ya(&["reimbursements", "--entity", "household"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("open_receivable=0")
            && text.contains("pair=sidecar due_from=saved due_to=saved"),
        "{text}"
    );
    assert!(!text.contains("120.00") && !text.contains("SYNTHETIC"));
}
