//! Slice 8 saved rules over HTTP: an October rule proposes November at T1.
//! Synthetic rows only; no socket.

use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::{ImportBatch, Kernel, NewFeed, ObservationInput};
use ya_app::accounts::{create_account, AccountForm};
use ya_app::http::{Request, Response};
use ya_app::service::Books;
use ya_app::web::App;

const PORT: u16 = 5193;

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ya-rules-{name}-{}", std::process::id()));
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

fn get(app: &App, target: &str) -> String {
    let response = app.handle(&request("GET", target, "", None));
    assert_eq!(response.status, 200, "{target}");
    String::from_utf8(response.body).expect("utf8")
}

fn body(form: &[(&str, &str)]) -> String {
    form.iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn post(app: &App, target: &str, form: &[(&str, &str)]) -> Response {
    app.handle(&request("POST", target, &body(form), None))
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
        description: "PEBBLE MARKET <script>alert(1)".to_string(),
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

struct Books3 {
    slug: String,
    entity_id: String,
    checking: String,
    savings: String,
    card: String,
}

fn setup(dir: &Path) -> Books3 {
    let entity = Books::new(dir.to_path_buf())
        .registry()
        .expect("registry")
        .create_entity("Acme Corp")
        .expect("entity");
    let mut k = kernel(dir, &entity.slug);
    let checking = account(&mut k, "Pebble <Checking>", "checking", "2210");
    let savings = account(&mut k, "Pebble Savings", "savings", "3310");
    let card = account(&mut k, "Pebble Card", "credit_card", "4410");
    Books3 {
        slug: entity.slug,
        entity_id: entity.entity_id,
        checking,
        savings,
        card,
    }
}

fn import(dir: &Path, slug: &str, feed: &str, rows: Vec<ObservationInput>) -> Vec<String> {
    let mut k = kernel(dir, slug);
    let rev = k.revision().expect("rev");
    let mut tx = k.begin_transaction(Some(rev)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: feed.to_string(),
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

fn rev(dir: &Path, slug: &str) -> String {
    kernel(dir, slug).revision().expect("rev").to_string()
}

fn assert_safe(html: &str) {
    assert!(!html.contains("<script"), "no JavaScript and no raw text");
    assert!(!html.contains("PEBBLE MARKET"), "no descriptions");
}

/// Add an expense category from a group page; returns its id.
fn add_category(app: &App, dir: &Path, slug: &str, key: &str, name: &str) -> String {
    let added = post(
        app,
        &format!("/e/{slug}/review/categories"),
        &[
            ("key", key),
            ("type", "expense"),
            ("name", name),
            ("rev", &rev(dir, slug)),
        ],
    );
    location(&added)
        .split("category=")
        .nth(1)
        .and_then(|rest| rest.split('&').next())
        .expect("category id")
        .to_string()
}

fn commit(app: &App, dir: &Path, slug: &str, key: &str, category: &str) {
    let done = post(
        app,
        &format!("/e/{slug}/review/commit"),
        &[
            ("key", key),
            ("rev", &rev(dir, slug)),
            ("category", category),
        ],
    );
    assert!(location(&done).contains("done=committed"), "{key}");
}

/// The committed group key whose detail page shows this recipe type.
fn reconciled_key(app: &App, slug: &str, recipe: &str, nth: usize) -> String {
    let board = get(app, &format!("/e/{slug}/review"));
    let mut keys: Vec<String> = board
        .split("key=r.")
        .skip(1)
        .map(|rest| format!("r.{}", &rest[..26]))
        .collect();
    keys.dedup();
    keys.into_iter()
        .filter(|key| {
            get(app, &format!("/e/{slug}/review/group?key={key}"))
                .contains(&format!("<h1>{recipe} \u{b7} Acme Corp</h1>"))
        })
        .nth(nth)
        .expect("reconciled group")
}

fn rule_count(dir: &Path, entity_id: &str) -> usize {
    Books::new(dir.to_path_buf())
        .registry()
        .expect("registry")
        .saved_rules(entity_id)
        .expect("rules")
        .len()
}

#[test]
fn an_october_rule_proposes_november_at_t1() {
    let tmp = Tmp::new("flow");
    let dir = tmp.0.as_path();
    let b = setup(dir);
    let slug = b.slug.clone();
    let app = App::new(dir, PORT);
    let oct = import(
        dir,
        &slug,
        "October",
        vec![
            row(&b.checking, "oct-1", "outflow", 3_000, "2025-10-12"),
            row(&b.savings, "oct-2", "inflow", 3_000, "2025-10-12"),
            row(&b.card, "oct-3", "outflow", 2_200, "2025-10-14"),
        ],
    );
    let mut pair = [oct[0].clone(), oct[1].clone()];
    pair.sort();
    let transfer = format!("s.transfer.{}", pair.join("."));
    let card = format!("s.card_purchase.{}", oct[2]);
    commit(&app, dir, &slug, &transfer, "");
    let groceries = add_category(&app, dir, &slug, &card, "Groceries <b>");
    commit(&app, dir, &slug, &card, &groceries);

    // Make a rule from each committed group (PRG to the Rules list).
    let card_group = reconciled_key(&app, &slug, "card_purchase", 0);
    let detail = get(&app, &format!("/e/{slug}/review/group?key={card_group}"));
    assert!(detail.contains("Make a rule"));
    assert!(detail.contains("with this category"));
    let made = post(
        &app,
        &format!("/e/{slug}/review/rules"),
        &[("key", &card_group), ("month", "2025-10")],
    );
    assert_eq!(
        location(&made),
        format!("/e/{slug}/rules?month=2025-10&done=rule_saved")
    );
    let again = post(
        &app,
        &format!("/e/{slug}/review/rules"),
        &[("key", &card_group)],
    );
    assert!(location(&again).contains("done=rule_exists"));
    let transfer_group = reconciled_key(&app, &slug, "transfer", 0);
    let made = post(
        &app,
        &format!("/e/{slug}/review/rules"),
        &[("key", &transfer_group)],
    );
    assert!(location(&made).contains("done=rule_saved"));
    assert_eq!(rule_count(dir, &b.entity_id), 2);

    let rules = get(&app, &format!("/e/{slug}/rules?done=rule_saved"));
    assert_safe(&rules);
    assert!(rules.contains("Rule saved."));
    assert!(rules.contains("<td>card_purchase</td><td>account</td><td>account Pebble Card</td><td>category Groceries &lt;b&gt;</td>"));
    assert!(rules.contains("<td>transfer</td><td>account_pair</td><td>from Pebble &lt;Checking&gt; to Pebble Savings</td><td>propose the recipe type</td>"));
    assert_eq!(
        rules
            .matches("<td class=\"num\">0</td><td>\u{2014}</td>")
            .count(),
        2,
        "no hits yet"
    );

    // November: the same recipe types in the same scopes are proposed at T1.
    let nov = import(
        dir,
        &slug,
        "November",
        vec![
            row(&b.checking, "nov-1", "outflow", 4_500, "2025-11-12"),
            row(&b.savings, "nov-2", "inflow", 4_500, "2025-11-12"),
            row(&b.card, "nov-3", "outflow", 1_800, "2025-11-14"),
        ],
    );
    let mut pair = [nov[0].clone(), nov[1].clone()];
    pair.sort();
    let nov_transfer = format!("s.transfer.{}", pair.join("."));
    let nov_card = format!("s.card_purchase.{}", nov[2]);
    let board = get(&app, &format!("/e/{slug}/review?month=2025-11"));
    assert_safe(&board);
    assert!(board.contains("Saved rules"));
    let card_detail = get(
        &app,
        &format!("/e/{slug}/review/group?key={nov_card}&month=2025-11"),
    );
    assert_safe(&card_detail);
    assert!(card_detail.contains("Tier T1"), "card purchase proposed T1");
    assert!(card_detail.contains("Why: direction, account_kind, saved_rule, category"));
    assert!(card_detail.contains("Proposed by saved rule"));
    assert!(
        card_detail.contains("Groceries &lt;b&gt;</td>"),
        "category pre-filled in the preview"
    );
    assert!(card_detail.contains("18.00 USD"));
    assert!(
        card_detail.contains("/review/commit"),
        "a rule pre-fills; the reviewer still commits"
    );
    assert!(!card_detail.contains("Make a rule"));
    let transfer_detail = get(
        &app,
        &format!("/e/{slug}/review/group?key={nov_transfer}&month=2025-11"),
    );
    assert!(transfer_detail.contains("Tier T1"));

    // Commit run takes the T1 transfer; the run counts a hit for its rule.
    let run = get(&app, &format!("/e/{slug}/review/run?month=2025-11"));
    assert!(run.contains(&format!("value=\"{nov_transfer}\" checked")));
    let now = rev(dir, &slug);
    let done = post(
        &app,
        &format!("/e/{slug}/review/run/commit"),
        &[("key", &nov_transfer), ("rev", &now), ("month", "2025-11")],
    );
    assert!(location(&done).contains("done=run_done&n=1"));

    // Commit the card purchase without picking: the rule's category is used.
    let now = rev(dir, &slug);
    let done = post(
        &app,
        &format!("/e/{slug}/review/commit"),
        &[("key", &nov_card), ("rev", &now), ("month", "2025-11")],
    );
    assert!(location(&done).contains("done=committed"));
    let nov_group = reconciled_key(&app, &slug, "card_purchase", 1);
    let posted = get(&app, &format!("/e/{slug}/review/group?key={nov_group}"));
    assert!(posted.contains("Groceries &lt;b&gt;"));
    let rules = get(&app, &format!("/e/{slug}/rules"));
    assert_eq!(
        rules.matches("<td class=\"num\">1</td><td>20").count(),
        2,
        "one hit each, with a last-used stamp"
    );
}

#[test]
fn disagreeing_rules_flag_the_group_and_prefill_nothing() {
    let tmp = Tmp::new("conflict");
    let dir = tmp.0.as_path();
    let b = setup(dir);
    let slug = b.slug.clone();
    let app = App::new(dir, PORT);
    let oct = import(
        dir,
        &slug,
        "October",
        vec![
            row(&b.card, "oct-a", "outflow", 2_200, "2025-10-14"),
            row(&b.card, "oct-b", "outflow", 900, "2025-10-20"),
        ],
    );
    let first = format!("s.card_purchase.{}", oct[0]);
    let second = format!("s.card_purchase.{}", oct[1]);
    let groceries = add_category(&app, dir, &slug, &first, "Groceries");
    commit(&app, dir, &slug, &first, &groceries);
    let dining = add_category(&app, dir, &slug, &second, "Dining");
    commit(&app, dir, &slug, &second, &dining);
    for nth in 0..2 {
        let key = reconciled_key(&app, &slug, "card_purchase", nth);
        let made = post(&app, &format!("/e/{slug}/review/rules"), &[("key", &key)]);
        assert!(location(&made).contains("done=rule_saved"));
    }
    let nov = import(
        dir,
        &slug,
        "November",
        vec![row(&b.card, "nov-a", "outflow", 1_800, "2025-11-14")],
    );
    let key = format!("s.card_purchase.{}", nov[0]);
    let detail = get(
        &app,
        &format!("/e/{slug}/review/group?key={key}&month=2025-11"),
    );
    assert!(detail.contains("rule_conflict"));
    assert!(detail.contains("Tier T3"), "a conflict never promotes");
    assert!(detail.contains("Saved rules in conflict"));
    assert!(
        detail.contains("Pick a category first."),
        "nothing pre-filled"
    );
    assert!(!detail.contains("/review/commit"));
    let rules = get(&app, &format!("/e/{slug}/rules"));
    assert_eq!(rules.matches("0 (1 in conflict)").count(), 2);
}

#[test]
fn rule_routes_keep_the_guards_and_refuse_what_is_not_committed() {
    let tmp = Tmp::new("guard");
    let dir = tmp.0.as_path();
    let b = setup(dir);
    let slug = b.slug.clone();
    let app = App::new(dir, PORT);
    let oct = import(
        dir,
        &slug,
        "October",
        vec![row(&b.card, "oct-a", "outflow", 2_200, "2025-10-14")],
    );
    let key = format!("s.card_purchase.{}", oct[0]);
    let category = add_category(&app, dir, &slug, &key, "Groceries");
    commit(&app, dir, &slug, &key, &category);
    let group = reconciled_key(&app, &slug, "card_purchase", 0);
    let form = body(&[("key", &group)]);
    let evil = app.handle(&request(
        "POST",
        &format!("/e/{slug}/review/rules"),
        &form,
        Some("http://evil.example"),
    ));
    assert_eq!(evil.status, 403);
    let mut foreign = request("POST", &format!("/e/{slug}/review/rules"), &form, None);
    foreign.headers[0].1 = "evil.example:80".to_string();
    assert_eq!(app.handle(&foreign).status, 403);
    let mut foreign_get = request("GET", &format!("/e/{slug}/rules"), "", None);
    foreign_get.headers[0].1 = "evil.example:80".to_string();
    assert_eq!(app.handle(&foreign_get).status, 403);
    assert_eq!(rule_count(dir, &b.entity_id), 0);

    // A suggestion, junk, and a stale key write no rule.
    let oct2 = import(
        dir,
        &slug,
        "More",
        vec![row(&b.card, "oct-b", "outflow", 900, "2025-10-20")],
    );
    let suggested = format!("s.card_purchase.{}", oct2[0]);
    let refused = post(
        &app,
        &format!("/e/{slug}/review/rules"),
        &[("key", &suggested)],
    );
    assert!(location(&refused).contains("done=rule_not_committed"));
    let junk = post(&app, &format!("/e/{slug}/review/rules"), &[("key", "<x>")]);
    assert!(location(&junk).ends_with("done=bad_form"));
    let gone = post(
        &app,
        &format!("/e/{slug}/review/rules"),
        &[("key", "r.01ARZ3NDEKTSV4RRFFQ69G5FAV")],
    );
    assert!(location(&gone).contains("done=gone"));
    assert_eq!(rule_count(dir, &b.entity_id), 0);
    let page = get(&app, &format!("/e/{slug}/rules?done=%3Cscript%3E"));
    assert_safe(&page);
    assert!(page.contains("No saved rules yet."));
}
