//! Slice 7b: a synthetic October paycheck with a three-leg direct-deposit
//! split, from stored paystub to review group, journal preview, Commit and
//! Reconciled. Synthetic fixtures only; no socket.

use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::{recipe_instance_ids, ImportBatch, Kernel, NewFeed, ObservationInput};
use paystub_adapter::{parse_document, LabelMap};
use ya_app::accounts::{create_account, AccountForm};
use ya_app::http::{Request, Response};
use ya_app::paycheck::instance_id;
use ya_app::paystubs::Evidence;
use ya_app::service::Books;
use ya_app::web::App;

const PORT: u16 = 5192;

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ya-paycheck-{name}-{}", std::process::id()));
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

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../fixtures/review/aligned/paystubs")
        .join(name);
    fs::read_to_string(path).expect("fixture")
}

fn request(method: &str, target: &str, body: &str) -> Request {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = vec![("Host".to_string(), format!("127.0.0.1:{PORT}"))];
    if method == "POST" {
        headers.push((
            "Content-Type".into(),
            "application/x-www-form-urlencoded".into(),
        ));
        headers.push(("Origin".into(), format!("http://127.0.0.1:{PORT}")));
    }
    Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body: body.as_bytes().to_vec(),
    }
}

fn get(app: &App, target: &str) -> String {
    let response = app.handle(&request("GET", target, ""));
    assert_eq!(response.status, 200, "{target}");
    String::from_utf8(response.body).expect("utf8")
}

fn post(app: &App, target: &str, form: &[(&str, &str)]) -> Response {
    let body = form
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    app.handle(&request("POST", target, &body))
}

fn location(response: &Response) -> String {
    assert_eq!(response.status, 303);
    response.header("location").expect("location").to_string()
}

fn kernel(dir: &Path, slug: &str) -> Kernel {
    Books::new(dir.to_path_buf())
        .entity_kernel(slug)
        .expect("kernel")
        .1
}

fn account(kernel: &mut Kernel, name: &str, kind: &str, last4: &str) -> String {
    create_account(
        kernel,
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

fn deposit(account: &str, external: &str, amount: i64, n: u8) -> ObservationInput {
    ObservationInput {
        id: None,
        external_id: external.to_string(),
        financial_account_id: account.to_string(),
        cross_check_account_id: None,
        occurred_date: "2025-10-15".to_string(),
        posted_date: None,
        direction: "inflow".to_string(),
        amount_minor: amount,
        currency: "USD".to_string(),
        description: "ACME PAYROLL DEPOSIT".to_string(),
        row_hash: format!("{n:02x}").repeat(32),
        payload_json: "{}".to_string(),
        corroborates_id: None,
    }
}

/// Entity, three deposit accounts (last 4 1111/2222/3333), the October 15
/// deposit legs, and the stored stub. Returns (slug, paycheck key, identity).
fn setup(dir: &Path, stub_file: &str) -> (String, String) {
    let entity = Books::new(dir.to_path_buf())
        .registry()
        .expect("registry")
        .create_entity("Acme Corp")
        .expect("entity");
    let mut k = kernel(dir, &entity.slug);
    let a = account(&mut k, "Pebble Checking", "checking", "1111");
    let b = account(&mut k, "Pebble Savings", "savings", "2222");
    let c = account(&mut k, "Pebble Reserve", "savings", "3333");
    let rev = k.revision().expect("rev");
    let mut tx = k.begin_transaction(Some(rev)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: "Statements".to_string(),
        })
        .expect("feed");
    tx.import_observations(ImportBatch {
        feed_id: feed,
        importer_id: "synthetic".to_string(),
        importer_version: "1".to_string(),
        document_id: None,
        rows: vec![
            deposit(&a, "dep-1", 135_500, 1),
            deposit(&b, "dep-2", 240_000, 2),
            deposit(&c, "dep-3", 180_000, 3),
        ],
    })
    .expect("import");
    tx.commit().expect("commit");
    drop(k);
    let parsed = parse_document(&fixture(stub_file), &LabelMap::defaults()).expect("parse");
    let stub = parsed.stubs.into_iter().next().expect("one stub");
    let mut store = Evidence::open(dir).expect("store");
    store
        .record(&stub.printed, &"ab".repeat(32))
        .expect("record");
    let key = format!("p.{}", instance_id(&stub.printed.identity));
    (entity.slug, key)
}

fn rev(dir: &Path, slug: &str) -> String {
    kernel(dir, slug).revision().expect("rev").to_string()
}

#[test]
fn october_paycheck_split_commits_end_to_end() {
    let tmp = Tmp::new("flow");
    let dir = tmp.0.as_path();
    let (slug, key) = setup(dir, "mapped.txt");
    let app = App::new(dir, PORT);

    let board = get(&app, &format!("/e/{slug}/review?month=2025-10"));
    assert!(
        board.contains("paycheck \u{b7} Acme Corp"),
        "paycheck group on the board"
    );
    assert!(
        !board.contains("ACME PAYROLL"),
        "no descriptions on the page"
    );
    assert!(
        !board.contains("dividend_interest"),
        "deposits are claimed by the paycheck"
    );

    let detail_url = format!("/e/{slug}/review/group?key={key}&month=2025-10");
    let detail = get(&app, &detail_url);
    assert!(detail.contains("Why: paystub, amount, account_last4, window"));
    assert!(detail.contains("Create paycheck categories"));
    assert!(!detail.contains("/review/commit"));
    assert_eq!(
        detail.matches("<td>Suggested</td>").count(),
        3,
        "three deposit legs"
    );
    assert!(detail.contains("Missing: pre_tax_401k (Expected movement)"));

    let now = rev(dir, &slug);
    let setup = post(
        &app,
        &format!("/e/{slug}/review/paycheck-setup"),
        &[("key", &key), ("rev", &now), ("month", "2025-10")],
    );
    assert!(location(&setup).contains("done=paycheck_ready"));

    let preview = get(&app, &detail_url);
    assert!(preview.contains("Settlement group"));
    assert!(preview.contains("<td>net_pay</td>"));
    assert!(preview.contains("Payroll taxes"));
    assert!(preview.contains("Wages"));
    assert!(
        preview.contains("1355.00 USD")
            && preview.contains("2400.00 USD")
            && preview.contains("1800.00 USD")
    );
    assert!(preview.contains("5555.00 USD"), "net pay credit");
    assert!(preview.contains("/review/commit"));

    let stale = post(
        &app,
        &format!("/e/{slug}/review/commit"),
        &[("key", &key), ("rev", "0"), ("month", "2025-10")],
    );
    assert!(location(&stale).contains("done=stale_revision"));

    let now = rev(dir, &slug);
    let committed = post(
        &app,
        &format!("/e/{slug}/review/commit"),
        &[("key", &key), ("rev", &now), ("month", "2025-10")],
    );
    assert_eq!(
        location(&committed),
        format!("/e/{slug}/review?month=2025-10&done=committed")
    );
    let k = kernel(dir, &slug);
    assert_eq!(
        recipe_instance_ids(&k, "paycheck").expect("instances"),
        vec![key[2..].to_string()]
    );
    let doctor_rev = k.revision().expect("rev");
    drop(k);

    let after = get(&app, &format!("/e/{slug}/review?month=2025-10"));
    assert!(
        after.contains("Reconciled 3 \u{b7} Voided 0"),
        "three deposits reconciled"
    );
    assert!(
        !after.contains(&key),
        "a committed paycheck is not suggested again"
    );

    // A second Commit of the same paycheck writes nothing.
    let again = post(
        &app,
        &format!("/e/{slug}/review/commit"),
        &[
            ("key", &key),
            ("rev", &doctor_rev.to_string()),
            ("month", "2025-10"),
        ],
    );
    assert!(location(&again).contains("done=gone"));
    assert_eq!(rev(dir, &slug), doctor_rev.to_string());
}

#[test]
fn an_unmapped_label_blocks_the_paycheck_visibly() {
    let tmp = Tmp::new("unmapped");
    let dir = tmp.0.as_path();
    let (slug, key) = setup(dir, "unmapped.txt");
    let app = App::new(dir, PORT);
    let detail = get(
        &app,
        &format!("/e/{slug}/review/group?key={key}&month=2025-10"),
    );
    assert!(detail.contains("unmapped_label"));
    assert!(detail.contains("A paystub label has no recipe role yet."));
    assert!(!detail.contains("/review/commit"));
}

struct Plan {
    slug: String,
    key: String,
    entity_id: String,
    checking: String,
    k1: String,
    k2: String,
    hsa: String,
}

/// The October stub plus Demo 401k (pre-tax), Demo 401k Roth and one HSA, with
/// the matching plan inflows on the pay date: 800.00, 200.00, 100.00, 350.00.
fn setup_plan(dir: &Path) -> Plan {
    let (slug, key) = setup(dir, "mapped.txt");
    let entity_id = Books::new(dir.to_path_buf())
        .registry()
        .expect("registry")
        .get(&slug)
        .expect("get")
        .expect("entity")
        .entity_id;
    let mut k = kernel(dir, &slug);
    let checking = k
        .list_financial_accounts()
        .expect("accounts")
        .into_iter()
        .find(|row| row.kind == "checking")
        .expect("checking")
        .id;
    let k1 = account(&mut k, "Demo 401k", "retirement", "4444");
    let k2 = account(&mut k, "Demo 401k Roth", "retirement", "5555");
    let hsa = account(&mut k, "Demo <HSA> & Co", "hsa", "6666");
    let rev = k.revision().expect("rev");
    let mut tx = k.begin_transaction(Some(rev)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: "Plan statements".to_string(),
        })
        .expect("feed");
    tx.import_observations(ImportBatch {
        feed_id: feed,
        importer_id: "synthetic".to_string(),
        importer_version: "1".to_string(),
        document_id: None,
        rows: vec![
            deposit(&k1, "plan-1", 80_000, 4),
            deposit(&k2, "plan-2", 20_000, 5),
            deposit(&hsa, "plan-3", 10_000, 6),
            deposit(&hsa, "plan-4", 35_000, 7),
        ],
    })
    .expect("import");
    tx.commit().expect("commit");
    Plan {
        slug,
        key,
        entity_id,
        checking,
        k1,
        k2,
        hsa,
    }
}

fn saved_defaults(dir: &Path, entity_id: &str) -> std::collections::BTreeMap<String, String> {
    Books::new(dir.to_path_buf())
        .registry()
        .expect("registry")
        .recipe_defaults(entity_id, "paycheck")
        .expect("defaults")
}

fn post_from(app: &App, target: &str, body: &str, origin: Option<&str>) -> Response {
    let mut req = request("POST", target, body);
    req.headers.retain(|(name, _)| name != "Origin");
    if let Some(origin) = origin {
        req.headers.push(("Origin".into(), origin.to_string()));
    }
    app.handle(&req)
}

#[test]
fn overrides_and_saved_defaults_complete_401k_and_hsa_before_commit() {
    let tmp = Tmp::new("defaults");
    let dir = tmp.0.as_path();
    let plan = setup_plan(dir);
    let (slug, key) = (plan.slug.clone(), plan.key.clone());
    let app = App::new(dir, PORT);
    let now = rev(dir, &slug);
    let ready = post(
        &app,
        &format!("/e/{slug}/review/paycheck-setup"),
        &[("key", &key), ("rev", &now), ("month", "2025-10")],
    );
    assert!(location(&ready).contains("done=paycheck_ready"));

    // Anticipated: the only HSA. Unresolved: two retirement accounts.
    let detail_url = format!("/e/{slug}/review/group?key={key}&month=2025-10");
    let detail = get(&app, &detail_url);
    assert!(detail.contains("<h2>Paycheck accounts</h2>"));
    assert!(detail.contains("<td>HSA (employee and employer)</td><td>Demo &lt;HSA&gt; &amp; Co</td><td>anticipated</td>"));
    assert!(detail.contains("<td>401k pre-tax</td><td>\u{2014}</td><td>unresolved</td>"));
    assert!(detail.contains("account_unresolved"));
    assert!(detail.contains("Missing: pre_tax_401k (Expected movement)"));
    assert!(
        !detail.contains("Missing: hsa_employee"),
        "the HSA leg matched"
    );
    assert!(!detail.contains("<HSA>"), "names are escaped");
    assert!(!detail.contains("<script"), "no JavaScript");
    assert!(detail.contains("formaction=\"/e/"));

    // Override both 401k lines: the preview and the slots update, nothing stays Expected.
    let picked_url = format!(
        "{detail_url}&o.pre_tax_401k={}&o.roth_401k={}",
        plan.k1, plan.k2
    );
    let picked = get(&app, &picked_url);
    assert!(picked.contains("<td>401k pre-tax</td><td>Demo 401k</td><td>override</td>"));
    assert!(!picked.contains("Missing:"), "no Expected movement left");
    assert!(!picked.contains("account_unresolved"));
    assert!(
        picked.contains("<td>pre_tax_401k</td><td>Demo 401k</td><td class=\"num\">800.00 USD</td>")
    );
    assert!(picked.contains(
        "<td>hsa_employer</td><td>Demo &lt;HSA&gt; &amp; Co</td><td class=\"num\">350.00 USD</td>"
    ));
    assert!(picked.contains(&format!(
        "<input type=\"hidden\" name=\"o.pre_tax_401k\" value=\"{}\">",
        plan.k1
    )));
    assert!(picked.contains("name=\"save_default\""));

    // Save as defaults: first the wrong account, then update it when it changes.
    let saved = post_from(
        &app,
        &format!("/e/{slug}/review/defaults"),
        &format!(
            "key={key}&month=2025-10&o.pre_tax_401k={}&o.roth_401k={}",
            plan.k2, plan.k2
        ),
        Some(&format!("http://127.0.0.1:{PORT}")),
    );
    assert!(location(&saved).contains("done=defaults_saved"));
    let first = saved_defaults(dir, &plan.entity_id);
    assert_eq!(first.get("pre_tax_401k"), Some(&plan.k2));
    assert_eq!(
        first.get("hsa"),
        Some(&plan.hsa),
        "the anticipated HSA is remembered"
    );
    let updated = post_from(
        &app,
        &format!("/e/{slug}/review/defaults"),
        &format!(
            "key={key}&month=2025-10&o.pre_tax_401k={}&o.roth_401k={}",
            plan.k1, plan.k2
        ),
        Some(&format!("http://127.0.0.1:{PORT}")),
    );
    assert!(location(&updated).contains("done=defaults_saved"));
    assert_eq!(
        saved_defaults(dir, &plan.entity_id).get("pre_tax_401k"),
        Some(&plan.k1)
    );
    let with_defaults = get(&app, &detail_url);
    assert!(with_defaults.contains("<td>401k pre-tax</td><td>Demo 401k</td><td>default</td>"));
    assert!(!with_defaults.contains("Missing:"));
    let board = get(&app, &format!("/e/{slug}/review?month=2025-10"));
    assert!(
        !board.contains("account_unresolved"),
        "the board uses saved defaults"
    );

    // A checking account cannot take a 401k line; a junk id is refused too.
    for body in [
        format!("key={key}&o.pre_tax_401k={}", plan.checking),
        format!("key={key}&o.hsa=%3Cscript%3E"),
    ] {
        let refused = post_from(
            &app,
            &format!("/e/{slug}/review/defaults"),
            &body,
            Some(&format!("http://127.0.0.1:{PORT}")),
        );
        assert!(location(&refused).contains("done=bad_override"), "{body}");
    }
    assert_eq!(
        saved_defaults(dir, &plan.entity_id).get("pre_tax_401k"),
        Some(&plan.k1)
    );
    let refused_commit = post(
        &app,
        &format!("/e/{slug}/review/commit"),
        &[
            ("key", &key),
            ("rev", &rev(dir, &slug)),
            ("o.pre_tax_401k", &plan.checking),
        ],
    );
    assert!(location(&refused_commit).contains("done=bad_override"));

    // Host/Origin guards on the new route; nothing is written.
    let before = saved_defaults(dir, &plan.entity_id);
    let response = post_from(
        &app,
        &format!("/e/{slug}/review/defaults"),
        &format!("key={key}&o.pre_tax_401k={}", plan.k2),
        Some("http://evil.example"),
    );
    assert_eq!(response.status, 403, "cross-site Origin");
    let mut bad_host = request(
        "POST",
        &format!("/e/{slug}/review/defaults"),
        &format!("key={key}&o.pre_tax_401k={}", plan.k2),
    );
    bad_host.headers[0].1 = "evil.example:80".to_string();
    assert_eq!(app.handle(&bad_host).status, 403, "foreign Host");
    assert_eq!(saved_defaults(dir, &plan.entity_id), before);

    // Commit with the chosen accounts and save them as defaults.
    let now = rev(dir, &slug);
    let committed = post(
        &app,
        &format!("/e/{slug}/review/commit"),
        &[
            ("key", &key),
            ("rev", &now),
            ("month", "2025-10"),
            ("o.pre_tax_401k", &plan.k1),
            ("o.roth_401k", &plan.k2),
            ("o.hsa", &plan.hsa),
            ("save_default", "1"),
        ],
    );
    assert_eq!(
        location(&committed),
        format!("/e/{slug}/review?month=2025-10&done=committed")
    );
    let k = kernel(dir, &slug);
    assert_eq!(
        recipe_instance_ids(&k, "paycheck").expect("instances"),
        vec![key[2..].to_string()]
    );
    let after = ya_app::review::load(&k, &[], &ya_app::paycheck::ReviewInputs::default(), None)
        .expect("board");
    assert!(
        !after
            .groups
            .iter()
            .any(|g| g.recipe_id == "paycheck" && g.kind != ya_app::review::GroupKind::Reconciled),
        "no paycheck draft stays open"
    );
    assert!(
        !after
            .groups
            .iter()
            .any(|g| g.kind == ya_app::review::GroupKind::Suggested),
        "every plan inflow is reconciled by the paycheck"
    );
    assert_eq!(
        saved_defaults(dir, &plan.entity_id).get("roth_401k"),
        Some(&plan.k2)
    );
}
