//! Split hints and shared-last-4 hint mapping, end to end on SQLite and HTTP.
//! Synthetic rows only (fixtures/review/aligned and invented accounts).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use accounting_kernel::v2::{hint_join, Kernel, HINT_JOIN_WINDOW_DAYS};
use serde_json::{json, Value};
use ya_app::accounts::{create_account, AccountForm};
use ya_app::hints;
use ya_app::http::{Request, Response};
use ya_app::paycheck::ReviewInputs;
use ya_app::review;
use ya_app::review_gate::{collect, evaluate, parse_key};
use ya_app::routing::import_routed;
use ya_app::service::Books;
use ya_app::web::App;

const PORT: u16 = 5194;
const BOUNDARY: &str = "----yaSplitBoundary7MA4YWxk";
const HEADER: &str = "Date,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id";

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ya-split-{name}-{}", std::process::id()));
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

fn aligned(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../fixtures/review/aligned")
        .join(name)
}

fn kernel(dir: &Path) -> Kernel {
    Books::new(dir.to_path_buf())
        .entity_kernel("household")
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

fn household(dir: &Path) -> Books {
    let books = Books::new(dir.to_path_buf());
    let entity = books
        .registry()
        .expect("registry")
        .create_entity("Household")
        .expect("entity");
    assert_eq!(entity.slug, "household");
    books
}

/// The aligned household: three accounts mapped for statements and hints,
/// September and October statements, and the hint CSV (optionally filtered).
fn setup_aligned(dir: &Path, csv: &str) {
    let books = household(dir);
    let mut k = kernel(dir);
    let checking = account(&mut k, "Pebble Checking", "checking", "2210");
    let card = account(&mut k, "Cinder Visa", "credit_card", "5582");
    let savings = account(&mut k, "Harbor Savings", "savings", "3340");
    drop(k);
    for (kind, last4, id) in [
        ("deposit", "2210", &checking),
        ("card", "5582", &card),
        ("deposit", "3340", &savings),
    ] {
        books
            .add_mapping("household", "example", kind, last4, id)
            .expect("statement mapping");
        hints::save_mapping(&books, "household", "last4", id, "").expect("hint mapping");
    }
    hints::save_mapping(&books, "household", "payroll", "", "Payroll Tracking")
        .expect("payroll mapping");
    let config = books.config().expect("config").expect("accounts.toml");
    let paths = vec![
        aligned("statements/september.json"),
        aligned("statements/october.json"),
    ];
    let routed = import_routed(dir, &config, Some("household"), &paths, None).expect("import");
    assert!(routed.iter().all(|file| file.error.is_none()));
    hints::import_csv(&books, csv, false).expect("hints");
}

fn aligned_csv() -> String {
    fs::read_to_string(aligned("monarch.csv")).expect("csv")
}

fn hint_feed(dir: &Path) -> Vec<String> {
    Books::new(dir.to_path_buf())
        .config()
        .expect("config")
        .and_then(|config| config.hint_feed_id)
        .into_iter()
        .collect()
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

fn text(response: &Response) -> String {
    String::from_utf8(response.body.clone()).expect("utf8")
}

fn location(response: &Response) -> String {
    assert_eq!(response.status, 303, "{}", text(response));
    response.header("location").expect("location").to_string()
}

fn split_group(dir: &Path) -> review::ReviewGroup {
    let board = review::load(
        &kernel(dir),
        &hint_feed(dir),
        &ReviewInputs::default(),
        Some("2025-10"),
    )
    .expect("board");
    board
        .groups
        .iter()
        .find(|group| group.flags.contains(&"split_hint"))
        .cloned()
        .expect("a split hint group")
}

fn add_category(dir: &Path, name: &str) -> String {
    let mut k = kernel(dir);
    let rev = k.revision().expect("rev");
    review::add_category(&mut k, rev, name, "expense").expect("category")
}

#[test]
fn an_october_three_way_split_reviews_as_legs_and_commits() {
    let tmp = Tmp::new("commit");
    setup_aligned(&tmp.0, &aligned_csv());
    let clothing = add_category(&tmp.0, "Clothing");
    let gifts = add_category(&tmp.0, "Gifts");
    let household_goods = add_category(&tmp.0, "Household goods");

    // The one card line is a card_purchase whose evidence is a split hint:
    // three anticipated legs, two pre-filled by name, one to pick.
    let group = split_group(&tmp.0);
    assert_eq!(group.recipe_id, "card_purchase");
    assert_eq!(group.members.len(), 1);
    assert!(group.why.contains(&"monarch_hint"));
    assert!(group.flags.contains(&"needs_category"));
    let amounts: Vec<i64> = group
        .split_legs
        .iter()
        .map(|leg| leg.amount_minor)
        .collect();
    assert_eq!(amounts, vec![4_731, 2_919, 1_350]);
    let monarch: Vec<&str> = group
        .split_legs
        .iter()
        .map(|leg| leg.monarch_category.as_str())
        .collect();
    assert_eq!(monarch, vec!["Clothing", "Gifts", "Home Improvement"]);
    assert_eq!(
        group.split_legs[0].category_id.as_deref(),
        Some(clothing.as_str())
    );
    assert_eq!(
        group.split_legs[1].category_id.as_deref(),
        Some(gifts.as_str())
    );
    assert_eq!(group.split_legs[2].category_id, None);
    // A split needs category picks, so it never joins a Commit run.
    assert!(review::run_exclusion(&group).is_some());

    let app = App::new(&tmp.0, PORT);
    let page_url = format!("/e/household/review/group?key={}&month=2025-10", group.key);
    let page = get(&app, &page_url);
    assert!(page.contains("Split categories"));
    assert!(page.contains("name=\"split.2\""));
    assert!(page.contains("Home Improvement"));
    assert!(page.contains("No preview yet: Pick a category first."));
    assert!(!page.contains("/review/commit\""));

    // Picking the third leg previews one category line per leg.
    let picked = get(&app, &format!("{page_url}&split.2={household_goods}"));
    for needle in [
        "Clothing",
        "Gifts",
        "Household goods",
        "47.31 USD",
        "29.19 USD",
        "13.50 USD",
        "90.00 USD",
    ] {
        assert!(picked.contains(needle), "{needle}");
    }
    assert!(picked.contains(&format!("name=\"split.2\" value=\"{household_goods}\"")));

    // A Commit without the third pick is refused and writes nothing.
    let rev = kernel(&tmp.0).revision().expect("rev");
    let rev_text = rev.to_string();
    let refused = post(
        &app,
        "/e/household/review/commit",
        &[
            ("key", &group.key),
            ("rev", &rev_text),
            ("month", "2025-10"),
        ],
    );
    assert!(location(&refused).contains("done=needs_category"));
    assert_eq!(kernel(&tmp.0).revision().expect("rev"), rev);

    let committed = post(
        &app,
        "/e/household/review/commit",
        &[
            ("key", &group.key),
            ("rev", &rev_text),
            ("month", "2025-10"),
            ("split.2", &household_goods),
        ],
    );
    assert!(location(&committed).contains("done=committed"));

    // The posted journal has one debit per leg and one card credit.
    let board = review::load(
        &kernel(&tmp.0),
        &hint_feed(&tmp.0),
        &ReviewInputs::default(),
        Some("2025-10"),
    )
    .expect("board");
    let statement = &group.members[0].observation_id;
    let posted = board
        .groups
        .iter()
        .find(|g| {
            g.kind == review::GroupKind::Reconciled
                && g.members.iter().any(|m| &m.observation_id == statement)
        })
        .expect("reconciled");
    let lines = match review::preview(
        &kernel(&tmp.0),
        &hint_feed(&tmp.0),
        &ReviewInputs::default(),
        posted,
        None,
        &[],
        &Default::default(),
    )
    .expect("preview")
    {
        review::Preview::Lines(lines) => lines,
        other => panic!("{other:?}"),
    };
    let debits: Vec<(String, i64)> = lines
        .iter()
        .filter(|line| line.side == "debit")
        .map(|line| (line.account_name.clone(), line.amount_minor))
        .collect();
    assert_eq!(
        debits,
        vec![
            ("Clothing".to_string(), 4_731),
            ("Gifts".to_string(), 2_919),
            ("Household goods".to_string(), 1_350),
        ]
    );
    let credits: Vec<i64> = lines
        .iter()
        .filter(|line| line.side == "credit")
        .map(|line| line.amount_minor)
        .collect();
    assert_eq!(credits, vec![9_000]);

    // The review gate counts the split as one matched line and g08 committed.
    let key = parse_key(&fs::read_to_string(aligned("key.json")).unwrap()).expect("key");
    let report = evaluate(
        &key,
        &collect(&Books::new(tmp.0.clone()), &key.month).expect("collect"),
        None,
        None,
    );
    let g0 = report.gate("G0");
    assert_eq!(g0.count("split_lines"), 1);
    assert_eq!(g0.count("split_mismatch"), 0);
    assert!(!report.gate("G2").fails("g08", "not_committed"));
    assert!(!report.gate("G2").fails("g08", "correspondence"));
}

#[test]
fn a_partial_split_does_not_match_and_an_old_key_still_parses() {
    let tmp = Tmp::new("partial");
    // Drop one of the three split rows: the other two do not sum to the line.
    let csv: String = aligned_csv()
        .lines()
        .filter(|line| !line.ends_with(",m-oct-split-c"))
        .map(|line| format!("{line}\n"))
        .collect();
    setup_aligned(&tmp.0, &csv);
    let join = hint_join(&kernel(&tmp.0), &hint_feed(&tmp.0), HINT_JOIN_WINDOW_DAYS).expect("join");
    assert!(join.split.is_empty());
    assert_eq!(join.counts().split, 0);
    let board = review::load(
        &kernel(&tmp.0),
        &hint_feed(&tmp.0),
        &ReviewInputs::default(),
        Some("2025-10"),
    )
    .expect("board");
    assert!(board
        .groups
        .iter()
        .all(|g| !g.flags.contains(&"split_hint")));
    assert!(board.groups.iter().all(|g| g.split_legs.is_empty()));

    let key_text = fs::read_to_string(aligned("key.json")).unwrap();
    let input = collect(&Books::new(tmp.0.clone()), "2025-10").expect("collect");
    let report = evaluate(&parse_key(&key_text).expect("key"), &input, None, None);
    let g0 = report.gate("G0");
    assert!(g0.fails("g08", "split_mismatch"));
    assert!(g0.fails("g08", "unmatched_monarch"));
    assert_eq!(g0.count("split_lines"), 0);
    assert_eq!(g0.count("unmatched_statement"), 1);

    // A key written before split hints (no "splits") still parses; against
    // books that do have the split, G0 names the undeclared split.
    let mut old: Value = serde_json::from_str(&key_text).unwrap();
    for group in old["groups"].as_array_mut().unwrap() {
        group.as_object_mut().unwrap().remove("splits");
    }
    let old_key = parse_key(&old.to_string()).expect("an old key parses");
    assert!(old_key.groups.iter().all(|g| g.splits.is_empty()));
    let full = Tmp::new("old-key");
    setup_aligned(&full.0, &aligned_csv());
    let input = collect(&Books::new(full.0.clone()), "2025-10").expect("collect");
    let report = evaluate(&old_key, &input, None, None);
    assert!(report.gate("G0").fails("g08", "undeclared_split"));
    assert_eq!(report.gate("G0").count("split_lines"), 1);
}

/// Two Monarch cards that share a last 4, plus a checking account.
struct Shared {
    books: Books,
    cinder: String,
    ember: String,
    checking: String,
}

fn shared(dir: &Path) -> Shared {
    let books = household(dir);
    let mut k = kernel(dir);
    let cinder = account(&mut k, "Cinder Visa", "credit_card", "5582");
    let ember = account(&mut k, "Ember Rewards", "credit_card", "5582");
    let checking = account(&mut k, "Pebble Checking", "checking", "2210");
    drop(k);
    hints::save_mapping(&books, "household", "last4", &checking, "").expect("checking");
    Shared {
        books,
        cinder,
        ember,
        checking,
    }
}

fn shared_csv() -> String {
    format!(
        "# synthetic\n{HEADER}\n\
2025-10-03,Quill Books (fictional),Shopping,Cinder Visa (...5582),ACH MEMO,,-12.34,e-household,Casey Sample,,,,false,shared-cinder\n\
2025-10-04,Wren Cafe (fictional),Restaurants,Ember Rewards (...5582),ACH MEMO,,-5.67,e-household,Casey Sample,,,,false,shared-ember\n\
2025-10-05,Moss Depot (fictional),Shopping,Pebble Checking (...2210),ACH MEMO,,-8.90,e-household,Casey Sample,,,,false,shared-check\n"
    )
}

fn explicit(books: &Books, name: &str, id: &str) {
    statement_adapter::append_hint_account(
        &books.config_path(),
        &statement_adapter::HintAccount {
            last4: Some("5582".into()),
            financial_account_id: Some(id.into()),
            entity: Some("household".into()),
            monarch_account: Some(name.into()),
            ..Default::default()
        },
    )
    .expect("explicit mapping");
}

fn account_of(dir: &Path, external_id: &str) -> Option<String> {
    let feed = hint_feed(dir).pop().expect("feed");
    kernel(dir)
        .observation_by_external_id(&feed, external_id)
        .expect("read")
        .expect("row")
        .financial_account_id
}

#[test]
fn a_shared_last_4_resolves_by_explicit_mapping_and_a_unique_last_4_still_works() {
    let tmp = Tmp::new("shared");
    let s = shared(&tmp.0);
    explicit(&s.books, "Cinder Visa (...5582)", &s.cinder);
    explicit(&s.books, "Ember Rewards (...5582)", &s.ember);
    let preview = hints::preview_csv(&s.books, &shared_csv(), false).expect("preview");
    let named: Vec<Option<&str>> = preview
        .accounts
        .iter()
        .map(|a| a.monarch_account.as_deref())
        .collect();
    assert_eq!(
        named,
        vec![
            None,
            Some("Cinder Visa (...5582)"),
            Some("Ember Rewards (...5582)")
        ]
    );
    let report = hints::import_csv(&s.books, &shared_csv(), false).expect("import");
    assert_eq!(report.inserted, 3);
    assert_eq!(account_of(&tmp.0, "shared-cinder"), Some(s.cinder.clone()));
    assert_eq!(account_of(&tmp.0, "shared-ember"), Some(s.ember.clone()));
    // The checking account has a unique last 4 and no explicit row.
    assert_eq!(account_of(&tmp.0, "shared-check"), Some(s.checking.clone()));

    // The hints page lists the explicit rows by Monarch account name.
    let app = App::new(&tmp.0, PORT);
    let page = get(&app, "/hints");
    assert!(page.contains("Monarch account &quot;Ember Rewards (...5582)&quot; (last 4 5582)"));
}

#[test]
fn an_ambiguous_last_4_is_refused_by_name_in_the_service_serve_and_mcp() {
    let tmp = Tmp::new("ambiguous");
    let s = shared(&tmp.0);
    // Only a last-4 mapping for 5582: the file has two Monarch accounts with it.
    hints::save_mapping(&s.books, "household", "last4", &s.cinder, "").expect("last4");
    let leaks = [
        "fictional",
        "12.34",
        "5.67",
        "8.90",
        "Quill",
        "Wren",
        "Moss",
    ];

    for err in [
        hints::preview_csv(&s.books, &shared_csv(), false).unwrap_err(),
        hints::import_csv(&s.books, &shared_csv(), false).unwrap_err(),
    ] {
        assert_eq!(err.code, "ambiguous_hint_account");
        assert!(
            err.message
                .contains("\"Cinder Visa (...5582)\" (last 4 5582)"),
            "{}",
            err.message
        );
        assert!(err.message.contains("monarch_account"));
        for leak in leaks {
            assert!(!err.message.contains(leak), "{leak}");
        }
    }
    assert_eq!(kernel(&tmp.0).observation_count().expect("count"), 0);

    // ya serve: the upload re-renders the hints page with the refusal.
    let app = App::new(&tmp.0, PORT);
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"monarch.csv\"\r\nContent-Type: text/csv\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(shared_csv().as_bytes());
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let page = app.handle(&request(
        "POST",
        "/hints",
        &format!("multipart/form-data; boundary={BOUNDARY}"),
        body,
    ));
    let html = text(&page);
    assert!(html.contains("Cinder Visa (...5582)"), "{html}");
    assert!(html.contains("shares its last 4"));
    for leak in leaks {
        assert!(!html.contains(leak), "{leak}");
    }
    assert_eq!(kernel(&tmp.0).observation_count().expect("count"), 0);

    // MCP import_monarch_hints refuses with the same code and names.
    let csv_path = tmp.0.join("monarch.csv");
    fs::write(&csv_path, shared_csv()).expect("csv");
    let mut child = Command::new(env!("CARGO_BIN_EXE_ya"))
        .arg("mcp")
        .arg("--root")
        .arg(&tmp.0)
        .env("YA_DATA_DIR", &tmp.0)
        .env_remove("YA_IMPORT_ROOTS")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("ya mcp");
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |message: Value| {
        let mut line = message.to_string();
        line.push('\n');
        stdin.write_all(line.as_bytes()).unwrap();
        stdin.flush().unwrap();
    };
    send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
    );
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    send(
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
        "name": "import_monarch_hints", "arguments": {"path": csv_path.to_str().unwrap()}}}),
    );
    drop(send);
    drop(stdin);
    let mut reply = Value::Null;
    let mut line = String::new();
    while stdout.read_line(&mut line).expect("read") > 0 {
        let value: Value = serde_json::from_str(&line).expect("json");
        if value["id"] == 2 {
            reply = value;
        }
        line.clear();
    }
    let output = child.wait_with_output().expect("wait");
    let stderr = String::from_utf8(output.stderr).expect("utf8");
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let error = &reply["result"]["structuredContent"]["error"];
    assert_eq!(error["code"], "ambiguous_hint_account");
    let shown = reply.to_string();
    assert!(shown.contains("Cinder Visa (...5582)"));
    for leak in leaks {
        assert!(!shown.contains(leak), "{leak}");
        assert!(!stderr.contains(leak), "{leak}");
    }
    assert_eq!(kernel(&tmp.0).observation_count().expect("count"), 0);
}
