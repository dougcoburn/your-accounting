//! Slice 7 review page over HTTP. Synthetic rows only; no socket.

use std::fs;
use std::path::PathBuf;

use accounting_kernel::v2::{ImportBatch, Kernel, NewFeed, ObservationInput};
use ya_app::accounts::{create_account, AccountForm};
use ya_app::http::{Request, Response};
use ya_app::service::Books;
use ya_app::web::App;

const PORT: u16 = 5191;

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ya-review-{name}-{}", std::process::id()));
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

fn request(method: &str, target: &str, body: &str, origin: Option<&str>) -> Request {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = vec![("Host".to_string(), format!("127.0.0.1:{PORT}"))];
    if method == "POST" {
        headers.push((
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ));
        headers.push((
            "Origin".to_string(),
            origin
                .map(str::to_string)
                .unwrap_or_else(|| format!("http://127.0.0.1:{PORT}")),
        ));
    }
    Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body: body.as_bytes().to_vec(),
    }
}

fn enc(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn get(app: &App, target: &str) -> Response {
    app.handle(&request("GET", target, "", None))
}

fn post(app: &App, target: &str, form: &[(&str, &str)]) -> Response {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&");
    app.handle(&request("POST", target, &body, None))
}

fn text(response: &Response) -> String {
    String::from_utf8(response.body.clone()).expect("utf8")
}

fn location(response: &Response) -> String {
    assert_eq!(response.status, 303, "{}", text(response));
    response.header("location").expect("location").to_string()
}

fn kernel(dir: &std::path::Path, slug: &str) -> Kernel {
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
        description: "PEBBLE MARKET <script>alert(1)".to_string(),
        row_hash: format!("{n:02x}").repeat(32),
        payload_json: "{}".to_string(),
        corroborates_id: None,
    }
}

/// Entity with a transfer pair, a card purchase and a recurring bill in October 2025.
fn setup(dir: &std::path::Path) -> (String, Vec<String>) {
    let entity = Books::new(dir.to_path_buf())
        .registry()
        .expect("registry")
        .create_entity("Acme Corp")
        .expect("entity");
    let mut k = kernel(dir, &entity.slug);
    let checking = account(&mut k, "Pebble <Checking>", "checking", "2210");
    let savings = account(&mut k, "Pebble Savings", "savings", "3310");
    let card = account(&mut k, "Pebble Card", "credit_card", "4410");
    let rev = k.revision().expect("rev");
    let mut tx = k.begin_transaction(Some(rev)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: "Statements".to_string(),
        })
        .expect("feed");
    let outcome = tx
        .import_observations(ImportBatch {
            feed_id: feed,
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![
                row(&checking, "row-j", "outflow", 3_000, "2025-10-12", 1),
                row(&savings, "row-k", "inflow", 3_000, "2025-10-12", 2),
                row(&card, "row-l", "outflow", 2_200, "2025-10-14", 3),
                row(&checking, "row-m", "outflow", 777, "2025-10-20", 4),
            ],
        })
        .expect("import");
    tx.commit().expect("commit");
    (entity.slug, outcome.observation_ids)
}

fn rev(dir: &std::path::Path, slug: &str) -> i64 {
    kernel(dir, slug).revision().expect("rev")
}

fn assert_safe(body: &str) {
    assert!(!body.contains("<script"), "script in page");
    for secret in ["PEBBLE MARKET", "alert(1)"] {
        assert!(!body.contains(secret), "{secret} on page");
    }
}

#[test]
fn review_page_commits_with_links_and_forms_only() {
    let tmp = Tmp::new("flow");
    let dir = tmp.0.as_path();
    let (slug, ids) = setup(dir);
    let app = App::new(dir, PORT);

    let redirect = get(&app, &format!("/review?entity={slug}&month=2025-10"));
    assert_eq!(
        location(&redirect),
        format!("/e/{slug}/review?month=2025-10")
    );

    let board = get(&app, &format!("/e/{slug}/review?month=2025-10"));
    assert_eq!(board.status, 200);
    let html = text(&board);
    assert_safe(&html);
    assert!(html.contains("Pebble &lt;Checking&gt;") || !html.contains("Pebble <Checking>"));
    assert!(html.contains("transfer \u{b7} Acme Corp"));
    assert!(html.contains("card_purchase \u{b7} Acme Corp"));
    assert!(html.contains("T2") && html.contains("T3"));
    assert!(html.contains("Commit run: 1 T1/T2 simple groups"));
    assert!(html.contains("Observations 4 = Unassigned 0 \u{b7} Suggested 4"));

    // Commit run: select, summary (writes nothing), then Commit N.
    let mut pair = [ids[0].clone(), ids[1].clone()];
    pair.sort();
    let transfer_key = format!("s.transfer.{}", pair.join("."));
    let run = text(&get(&app, &format!("/e/{slug}/review/run?month=2025-10")));
    assert!(run.contains(&format!("value=\"{transfer_key}\" checked")));
    assert!(run.contains("Only T1 or T2 groups run in a Commit run."));
    let before = rev(dir, &slug);
    let rev_text = before.to_string();
    let summary = post(
        &app,
        &format!("/e/{slug}/review/run"),
        &[
            ("key", &transfer_key),
            ("rev", &rev_text),
            ("month", "2025-10"),
        ],
    );
    assert_eq!(summary.status, 200);
    let summary_html = text(&summary);
    assert!(summary_html.contains("Commit 1"));
    assert!(summary_html.contains("Total 30.00 USD"));
    assert_eq!(rev(dir, &slug), before, "summary must not write");
    let done = post(
        &app,
        &format!("/e/{slug}/review/run/commit"),
        &[
            ("key", &transfer_key),
            ("rev", &rev_text),
            ("month", "2025-10"),
        ],
    );
    assert_eq!(
        location(&done),
        format!("/e/{slug}/review?month=2025-10&done=run_done&n=1")
    );
    assert!(rev(dir, &slug) > before);
    let after = text(&get(
        &app,
        &format!("/e/{slug}/review?month=2025-10&done=run_done"),
    ));
    assert!(after.contains("Commit run finished."));
    assert!(after.contains("Reconciled 2"));

    // Card purchase: no preview until a category; add one inline; stale rev refused; commit.
    let card_key = format!("s.card_purchase.{}", ids[2]);
    let detail = text(&get(
        &app,
        &format!("/e/{slug}/review/group?key={card_key}&month=2025-10"),
    ));
    assert_safe(&detail);
    assert!(detail.contains("Pick a category first."));
    assert!(!detail.contains("/review/commit"));
    assert!(detail.contains("Why: direction, account_kind"));
    let now = rev(dir, &slug).to_string();
    let added = post(
        &app,
        &format!("/e/{slug}/review/categories"),
        &[
            ("key", &card_key),
            ("type", "expense"),
            ("name", "Groceries <b>"),
            ("rev", &now),
            ("month", "2025-10"),
        ],
    );
    let to = location(&added);
    assert!(to.contains("done=category_added"), "{to}");
    let category = to
        .split("category=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("category id")
        .to_string();
    let with = text(&get(&app, &to));
    assert!(with.contains("Groceries &lt;b&gt;"));
    assert!(with.contains("22.00 USD"));
    assert!(with.contains("/review/commit"));
    let stale = post(
        &app,
        &format!("/e/{slug}/review/commit"),
        &[
            ("key", &card_key),
            ("rev", "0"),
            ("category", &category),
            ("month", "2025-10"),
        ],
    );
    assert!(location(&stale).contains("done=stale_revision"));
    let now = rev(dir, &slug).to_string();
    let committed = post(
        &app,
        &format!("/e/{slug}/review/commit"),
        &[
            ("key", &card_key),
            ("rev", &now),
            ("category", &category),
            ("month", "2025-10"),
        ],
    );
    assert_eq!(
        location(&committed),
        format!("/e/{slug}/review?month=2025-10&done=committed")
    );
    let reconciled = text(&get(&app, &format!("/e/{slug}/review?month=2025-10")));
    assert!(reconciled.contains("Reconciled 3"));

    // Void the recurring bill with a reason.
    let now = rev(dir, &slug).to_string();
    let voided = post(
        &app,
        &format!("/e/{slug}/review/void"),
        &[
            ("observation", &ids[3]),
            ("reason", "duplicate"),
            ("rev", &now),
            ("month", "2025-10"),
        ],
    );
    assert!(location(&voided).ends_with("done=voided"));
    let last = text(&get(&app, &format!("/e/{slug}/review?month=2025-10")));
    assert!(last.contains("Voided 1"));
    assert!(last.contains("Nothing left to review in this month."));
}

#[test]
fn review_routes_keep_the_host_and_origin_guards() {
    let tmp = Tmp::new("guard");
    let dir = tmp.0.as_path();
    let (slug, ids) = setup(dir);
    let app = App::new(dir, PORT);
    let mut bad_host = request("GET", &format!("/e/{slug}/review"), "", None);
    bad_host.headers[0].1 = "evil.example:80".to_string();
    assert_eq!(app.handle(&bad_host).status, 403);
    let before = rev(dir, &slug);
    for path in ["commit", "void", "clear", "categories", "run", "run/commit"] {
        let body = format!(
            "key=s.recurring_bill.{}&observation={}&reason=duplicate&rev={before}",
            ids[3], ids[3]
        );
        let response = app.handle(&request(
            "POST",
            &format!("/e/{slug}/review/{path}"),
            &body,
            Some("http://evil.example"),
        ));
        assert_eq!(response.status, 403, "{path}");
    }
    assert_eq!(rev(dir, &slug), before);
    // Junk input never reaches the page unescaped and writes nothing.
    let junk = get(&app, &format!("/e/{slug}/review/group?key=%3Cscript%3E"));
    assert_eq!(junk.status, 404);
    assert!(!text(&junk).contains("<script"));
    let junk_done = text(&get(&app, &format!("/e/{slug}/review?done=%3Cscript%3E")));
    assert!(!junk_done.contains("<script"));
    let bad = post(
        &app,
        &format!("/e/{slug}/review/commit"),
        &[("key", "<x>"), ("rev", "1")],
    );
    assert!(location(&bad).ends_with("done=bad_form"));
    assert_eq!(rev(dir, &slug), before);
}
