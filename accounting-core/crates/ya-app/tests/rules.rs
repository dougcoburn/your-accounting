//! Slice 8 saved rules over HTTP: an October rule proposes November at T1;
//! description regexes and the preferred-first category picker (slice 8b).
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
    assert!(detail.contains("name=\"scope\" value=\"account\" checked"));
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
    assert!(rules.contains("<td>card_purchase</td><td>account</td><td>Account Pebble Card</td>"));
    assert!(rules.contains("<td>category Groceries &lt;b&gt;</td>"));
    assert!(rules.contains("<td>transfer</td><td>account_pair</td><td>From Pebble &lt;Checking&gt; to Pebble Savings</td><td>propose the recipe type</td>"));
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
    assert!(detail.contains("<optgroup label=\"Suggested by rules\">"));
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

/// The committed group of this recipe type whose page shows this amount.
fn reconciled_with(app: &App, slug: &str, recipe: &str, amount: &str) -> String {
    let board = get(app, &format!("/e/{slug}/review"));
    let mut keys: Vec<String> = board
        .split("key=r.")
        .skip(1)
        .map(|rest| format!("r.{}", &rest[..26]))
        .collect();
    keys.dedup();
    keys.into_iter()
        .find(|key| {
            let page = get(app, &format!("/e/{slug}/review/group?key={key}"));
            page.contains(&format!("<h1>{recipe} \u{b7} Acme Corp</h1>")) && page.contains(amount)
        })
        .expect("reconciled group")
}

fn make_rule(app: &App, slug: &str, key: &str, scope: Option<&str>) -> Response {
    let mut form = vec![("key", key)];
    if let Some(scope) = scope {
        form.push(("scope", scope));
    }
    post(app, &format!("/e/{slug}/review/rules"), &form)
}

/// Import one card purchase with its own description; returns its group key.
fn card_purchase(
    dir: &Path,
    slug: &str,
    card: &str,
    external: &str,
    amount: i64,
    date: &str,
    description: &str,
) -> String {
    let mut observation = row(card, external, "outflow", amount, date);
    observation.description = description.to_string();
    let ids = import(dir, slug, external, vec![observation]);
    format!("s.card_purchase.{}", ids[0])
}

/// Registry bytes, lowercased: nothing from a description may be in there.
fn registry_text(dir: &Path) -> String {
    let bytes = fs::read(dir.join("registry.sqlite")).expect("registry file");
    String::from_utf8_lossy(&bytes).to_lowercase()
}

fn assert_no_raw(dir: &Path, pages: &[&str]) {
    let registry = registry_text(dir);
    for secret in ["grocer", "fuel", "cafe", "alert(1)", "acme market"] {
        assert!(!registry.contains(secret), "{secret} in registry.sqlite");
        for page in pages {
            assert!(!page.to_lowercase().contains(secret), "{secret} on a page");
        }
    }
}

/// Make a rule on one account scoped by a typed description regex.
fn make_regex_rule(app: &App, slug: &str, key: &str, pattern: &str) -> Response {
    post(
        app,
        &format!("/e/{slug}/review/rules"),
        &[
            ("key", key),
            ("scope", "account_regex"),
            ("description_regex", pattern),
        ],
    )
}

fn stored_rules(dir: &Path, entity_id: &str) -> Vec<ya_app::rules::SavedRule> {
    Books::new(dir.to_path_buf())
        .registry()
        .expect("registry")
        .saved_rules(entity_id)
        .expect("rules")
}

#[test]
fn a_regex_rule_matches_across_store_numbers_at_t1() {
    let tmp = Tmp::new("merchants");
    let dir = tmp.0.as_path();
    let b = setup(dir);
    let slug = b.slug.clone();
    let app = App::new(dir, PORT);
    let grocer = card_purchase(
        dir,
        &slug,
        &b.card,
        "oct-g",
        2_200,
        "2025-10-14",
        "Acme Grocer #12 <script>alert(1)",
    );
    let fuel = card_purchase(
        dir,
        &slug,
        &b.card,
        "oct-f",
        4_100,
        "2025-10-15",
        "ACME FUEL 77",
    );
    let groceries = add_category(&app, dir, &slug, &grocer, "Food");
    commit(&app, dir, &slug, &grocer, &groceries);
    let fuel_cat = add_category(&app, dir, &slug, &fuel, "Auto <i>");
    commit(&app, dir, &slug, &fuel, &fuel_cat);

    // The committed group offers a regex or the whole account; whole account is checked.
    let g = reconciled_with(&app, &slug, "card_purchase", "22.00 USD");
    let detail = get(&app, &format!("/e/{slug}/review/group?key={g}"));
    assert_safe(&detail);
    assert!(detail.contains("name=\"scope\" value=\"account_regex\""));
    assert!(detail.contains("This account + description regex"));
    assert!(detail.contains("name=\"scope\" value=\"account\" checked"));
    assert!(detail.contains("Whole account"));
    assert!(detail.contains("name=\"description_regex\""));
    assert!(
        !detail.contains("name=\"description_regex\" value="),
        "the pattern box is not pre-filled"
    );
    assert!(
        !detail.to_lowercase().contains("grocer"),
        "no description on the page"
    );
    assert!(
        location(&make_regex_rule(&app, &slug, &g, r"^acme gro\w+ #\d+"))
            .contains("done=rule_saved")
    );
    let f = reconciled_with(&app, &slug, "card_purchase", "41.00 USD");
    assert!(
        location(&make_regex_rule(&app, &slug, &f, r"  ^ACME fu\w+ \d+$ "))
            .contains("done=rule_saved")
    );
    assert_eq!(rule_count(dir, &b.entity_id), 2, "two patterns, two ids");
    let again = make_regex_rule(&app, &slug, &g, r"^acme gro\w+ #\d+");
    assert!(location(&again).contains("done=rule_exists"));

    // November: the store numbers, case and spacing differ; the pattern still matches.
    let n_grocer = card_purchase(
        dir,
        &slug,
        &b.card,
        "nov-g",
        1_900,
        "2025-11-03",
        "acme   GROCER #48 <script>alert(1)",
    );
    let n_fuel = card_purchase(
        dir,
        &slug,
        &b.card,
        "nov-f",
        3_300,
        "2025-11-04",
        " Acme Fuel 81 ",
    );
    let n_cafe = card_purchase(dir, &slug, &b.card, "nov-c", 800, "2025-11-05", "Acme Cafe");
    let g_page = get(
        &app,
        &format!("/e/{slug}/review/group?key={n_grocer}&month=2025-11"),
    );
    assert!(
        g_page.contains("Tier T1")
            && g_page.contains("Why: direction, account_kind, saved_rule, category")
    );
    assert!(g_page.contains("Food</td>") && !g_page.contains("rule_conflict"));
    let f_page = get(
        &app,
        &format!("/e/{slug}/review/group?key={n_fuel}&month=2025-11"),
    );
    assert!(f_page.contains("Tier T1") && f_page.contains("Auto &lt;i&gt;</td>"));
    assert!(!f_page.contains("Food</td>"));
    let c_page = get(
        &app,
        &format!("/e/{slug}/review/group?key={n_cafe}&month=2025-11"),
    );
    assert!(c_page.contains("Tier T3") && c_page.contains("Pick a category first."));

    let board = get(&app, &format!("/e/{slug}/review?month=2025-11"));
    let rules = get(&app, &format!("/e/{slug}/rules"));
    assert!(rules.contains("Account Pebble Card \u{b7} description matches /^acme gro\\w+ #\\d+/"));
    assert!(
        rules.contains(r"description matches /^ACME fu\w+ \d+$/"),
        "stored trimmed, as typed"
    );
    assert_eq!(rules.matches("<td>account_regex</td>").count(), 2);
    assert_safe(&rules);
    for rule in stored_rules(dir, &b.entity_id) {
        assert!(rule.scope.description_regex().is_some());
    }
    assert_no_raw(dir, &[&board, &rules, &g_page, &f_page, &c_page, &detail]);
}

#[test]
fn a_narrower_regex_rule_overrides_a_broader_account_rule() {
    let tmp = Tmp::new("override");
    let dir = tmp.0.as_path();
    let b = setup(dir);
    let slug = b.slug.clone();
    let app = App::new(dir, PORT);
    let first = card_purchase(
        dir,
        &slug,
        &b.card,
        "oct-a",
        2_200,
        "2025-10-14",
        "Acme Grocer",
    );
    let second = card_purchase(
        dir,
        &slug,
        &b.card,
        "oct-b",
        4_100,
        "2025-10-15",
        "Acme Fuel",
    );
    let dining = add_category(&app, dir, &slug, &first, "Dining");
    commit(&app, dir, &slug, &first, &dining);
    let fuel_cat = add_category(&app, dir, &slug, &second, "Auto");
    commit(&app, dir, &slug, &second, &fuel_cat);
    let a = reconciled_with(&app, &slug, "card_purchase", "22.00 USD");
    assert!(location(&make_rule(&app, &slug, &a, Some("account"))).contains("done=rule_saved"));
    let f = reconciled_with(&app, &slug, "card_purchase", "41.00 USD");
    assert!(location(&make_regex_rule(&app, &slug, &f, r"^acme fu\w+")).contains("done=rule_saved"));

    let n_fuel = card_purchase(
        dir,
        &slug,
        &b.card,
        "nov-f",
        3_300,
        "2025-11-04",
        "ACME FUEL 12",
    );
    let n_other = card_purchase(
        dir,
        &slug,
        &b.card,
        "nov-x",
        800,
        "2025-11-05",
        "Acme Bakery",
    );
    let fuel_page = get(
        &app,
        &format!("/e/{slug}/review/group?key={n_fuel}&month=2025-11"),
    );
    assert!(fuel_page.contains("Tier T1") && fuel_page.contains("Auto</td>"));
    assert!(
        !fuel_page.contains("rule_conflict"),
        "narrower wins, no conflict"
    );
    assert!(!fuel_page.contains("Dining</td>"));
    assert!(fuel_page.contains("Proposed by saved rule"));
    let other_page = get(
        &app,
        &format!("/e/{slug}/review/group?key={n_other}&month=2025-11"),
    );
    assert!(
        other_page.contains("Tier T1") && other_page.contains("Dining</td>"),
        "falls back to the whole-account rule"
    );
    let rules = get(&app, &format!("/e/{slug}/rules"));
    assert!(rules.contains("<td>account</td><td>Account Pebble Card</td>"));
    assert!(rules.contains("<td>account_regex</td>"));
    assert_no_raw(dir, &[&rules, &fuel_page, &other_page]);
}

/// The option ids of one <optgroup>, in order.
fn optgroup_ids(page: &str, label: &str) -> Vec<String> {
    let start = page
        .find(&format!("<optgroup label=\"{label}\">"))
        .expect("optgroup");
    let rest = &page[start..];
    let end = rest.find("</optgroup>").expect("end");
    rest[..end]
        .split("<option value=\"")
        .skip(1)
        .map(|part| part.split('"').next().unwrap_or("").to_string())
        .collect()
}

#[test]
fn rules_that_disagree_list_their_categories_first_and_count_the_one_used() {
    let tmp = Tmp::new("sameconflict");
    let dir = tmp.0.as_path();
    let b = setup(dir);
    let slug = b.slug.clone();
    let app = App::new(dir, PORT);
    let first = card_purchase(
        dir,
        &slug,
        &b.card,
        "oct-a",
        2_200,
        "2025-10-14",
        "Acme Grocer",
    );
    let second = card_purchase(
        dir,
        &slug,
        &b.card,
        "oct-b",
        900,
        "2025-10-20",
        "ACME  GROCER",
    );
    let food = add_category(&app, dir, &slug, &first, "Food");
    commit(&app, dir, &slug, &first, &food);
    let dining = add_category(&app, dir, &slug, &second, "Dining");
    commit(&app, dir, &slug, &second, &dining);
    let other = add_category(&app, dir, &slug, &second, "Auto");
    let a = reconciled_with(&app, &slug, "card_purchase", "22.00 USD");
    assert!(
        location(&make_regex_rule(&app, &slug, &a, r"^acme gro\w+")).contains("done=rule_saved")
    );
    let d = reconciled_with(&app, &slug, "card_purchase", "9.00 USD");
    assert!(location(&make_regex_rule(&app, &slug, &d, r"\bgro\w+")).contains("done=rule_saved"));

    let nov = card_purchase(
        dir,
        &slug,
        &b.card,
        "nov-a",
        1_800,
        "2025-11-14",
        "acme grocer 5",
    );
    let detail = get(
        &app,
        &format!("/e/{slug}/review/group?key={nov}&month=2025-11"),
    );
    assert_safe(&detail);
    assert!(
        detail.contains("rule_conflict") && detail.contains("Tier T3"),
        "flagged, never promoted"
    );
    assert!(detail.contains("Saved rules in conflict"));
    assert!(
        detail.contains("Pick a category first."),
        "nothing pre-filled"
    );
    assert!(!detail.contains("/review/commit"));
    // The categories the rules name come first; none is pre-selected.
    let suggested = optgroup_ids(&detail, "Suggested by rules");
    let mut want = vec![food.clone(), dining.clone()];
    want.sort();
    let mut got = suggested.clone();
    got.sort();
    assert_eq!(got, want, "the rules' categories, each once");
    let all = optgroup_ids(&detail, "All categories");
    assert!(all.contains(&other) && all.contains(&food) && all.contains(&dining));
    assert!(
        detail.find("Suggested by rules").expect("first")
            < detail.find("All categories").expect("second"),
        "preferred group is on top"
    );
    let select = &detail[detail.find("<select name=\"category\">").expect("select")..];
    let select = &select[..select.find("</select>").expect("end")];
    assert_eq!(
        select.matches("selected").count(),
        1,
        "only (pick one) is selected"
    );
    assert!(select.contains("<option value=\"\" selected>"));

    // Another store is not caught by the conflict, and has no preferred group.
    let bakery = card_purchase(
        dir,
        &slug,
        &b.card,
        "nov-b",
        700,
        "2025-11-15",
        "Acme Bakery",
    );
    let bakery_page = get(
        &app,
        &format!("/e/{slug}/review/group?key={bakery}&month=2025-11"),
    );
    assert!(!bakery_page.contains("rule_conflict") && bakery_page.contains("Tier T3"));
    assert!(!bakery_page.contains("Suggested by rules"));
    let rules = get(&app, &format!("/e/{slug}/rules"));
    assert_eq!(rules.matches("0 (1 in conflict)").count(), 2);

    // Committing with one preferred category counts a hit on the rule that proposed it.
    commit(&app, dir, &slug, &nov, &dining);
    let stored = stored_rules(dir, &b.entity_id);
    let by_category = |category: &str| {
        stored
            .iter()
            .find(|rule| rule.category_id.as_deref() == Some(category))
            .expect("rule")
    };
    assert_eq!(by_category(&dining).hits, 1);
    assert!(by_category(&dining).last_used_at.is_some());
    assert_eq!(by_category(&food).hits, 0);
    assert!(by_category(&food).last_used_at.is_none());
    // A category no rule proposed counts nothing.
    let nov2 = card_purchase(
        dir,
        &slug,
        &b.card,
        "nov-c",
        600,
        "2025-11-18",
        "acme grocer 9",
    );
    commit(&app, dir, &slug, &nov2, &other);
    let stored = stored_rules(dir, &b.entity_id);
    assert_eq!(stored.iter().map(|rule| rule.hits).sum::<i64>(), 1);
    assert_no_raw(dir, &[&detail, &bakery_page, &rules]);
}

#[test]
fn an_existing_registry_with_the_old_saved_rules_table_upgrades() {
    let tmp = Tmp::new("upgrade");
    let dir = tmp.0.as_path();
    let old_id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    {
        let conn = rusqlite::Connection::open(dir.join("registry.sqlite")).expect("open");
        conn.execute_batch(
            "CREATE TABLE saved_rules (
                id                 TEXT PRIMARY KEY CHECK (length(id) = 26),
                entity_id          TEXT NOT NULL CHECK (length(entity_id) > 0),
                recipe_id          TEXT NOT NULL CHECK (length(recipe_id) > 0),
                scope_kind         TEXT NOT NULL CHECK (scope_kind IN ('account', 'account_pair')),
                account_id         TEXT NOT NULL CHECK (length(account_id) > 0),
                counter_account_id TEXT,
                category_id        TEXT,
                source_group_id    TEXT NOT NULL CHECK (length(source_group_id) > 0),
                created_at         TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
                hits               INTEGER NOT NULL DEFAULT 0 CHECK (hits >= 0),
                last_used_at       TEXT,
                CHECK ((scope_kind = 'account') = (counter_account_id IS NULL))
            );
            INSERT INTO saved_rules (id, entity_id, recipe_id, scope_kind, account_id, category_id, source_group_id, hits)
            VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FAV', 'E1', 'card_purchase', 'account', 'ACCT', 'CAT', 'GRP', 3);",
        )
        .expect("old schema");
    }
    let registry = ya_app::registry::Registry::open(dir).expect("upgrade");
    // Opening again is a no-op.
    drop(ya_app::registry::Registry::open(dir).expect("reopen"));
    let rules = registry.saved_rules("E1").expect("rules");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, old_id);
    assert_eq!(rules[0].hits, 3, "counts survive");
    assert_eq!(
        rules[0].scope,
        ya_app::rules::Scope::Account {
            account_id: "ACCT".into()
        },
        "an old rule stays an account rule"
    );
    let pattern = r"^acme gro\w+";
    let new_rule = ya_app::rules::SavedRule {
        id: "01ARZ3NDEKTSV4RRFFQ69G5FAW".into(),
        recipe_id: "card_purchase".into(),
        scope: ya_app::rules::Scope::AccountRegex {
            account_id: "ACCT".into(),
            description_regex: pattern.into(),
        },
        category_id: Some("CAT2".into()),
        source_group_id: "GRP2".into(),
        created_at: String::new(),
        hits: 0,
        last_used_at: None,
    };
    assert!(registry.insert_saved_rule("E1", &new_rule).expect("insert"));
    let again = registry.saved_rules("E1").expect("rules");
    assert_eq!(again.len(), 2);
    assert!(again
        .iter()
        .any(|r| r.scope.description_regex() == Some(pattern)));
    // The column is the only change; a clean schema has the same table.
    let conn = rusqlite::Connection::open(dir.join("registry.sqlite")).expect("open");
    let columns = |name: &str| -> i64 {
        conn.query_row(
            "SELECT count(*) FROM pragma_table_info('saved_rules') WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .expect("count")
    };
    assert_eq!(
        (columns("description_regex"), columns("merchant_hash")),
        (1, 0)
    );
    // The column refuses a pattern on a pair rule, a blank one, and an oversized one.
    let long = "a".repeat(201);
    for (kind, counter, value) in [
        ("account_pair", Some("B"), "x"),
        ("account", None, "   "),
        ("account", None, long.as_str()),
    ] {
        let bad = conn.execute(
            "INSERT INTO saved_rules (id, entity_id, recipe_id, scope_kind, account_id, counter_account_id, source_group_id, description_regex)
             VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FAX', 'E1', 'transfer', ?1, 'A', ?2, 'G', ?3)",
            rusqlite::params![kind, counter, value],
        );
        assert!(bad.is_err(), "{kind} {}", value.len());
    }
}

#[test]
fn the_scope_choice_and_regex_are_validated_and_the_routes_keep_the_guards() {
    let tmp = Tmp::new("scopeguard");
    let dir = tmp.0.as_path();
    let b = setup(dir);
    let slug = b.slug.clone();
    let app = App::new(dir, PORT);
    let key = card_purchase(
        dir,
        &slug,
        &b.card,
        "oct-a",
        2_200,
        "2025-10-14",
        "Acme <b>Grocer</b>",
    );
    let category = add_category(&app, dir, &slug, &key, "Food");
    commit(&app, dir, &slug, &key, &category);
    let group = reconciled_with(&app, &slug, "card_purchase", "22.00 USD");
    for scope in ["account_pair", "nonsense", "<x>"] {
        let to = location(&make_rule(&app, &slug, &group, Some(scope)));
        assert!(
            to.contains("done=rule_scope") || to.ends_with("done=bad_form"),
            "{scope}: {to}"
        );
    }
    // A bad pattern is refused on the form and writes nothing.
    let long = "a".repeat(201);
    for (pattern, code) in [
        ("", "rule_regex_empty"),
        (" \t ", "rule_regex_empty"),
        ("(unclosed", "rule_regex_invalid"),
        ("[z-a]", "rule_regex_invalid"),
        (long.as_str(), "rule_regex_long"),
        ("^zzz", "rule_regex_nomatch"),
    ] {
        let to = location(&make_regex_rule(&app, &slug, &group, pattern));
        assert!(to.contains(&format!("done={code}")), "{pattern}: {to}");
        assert!(to.contains("/review/group"), "back on the form: {to}");
        assert!(
            !to.contains("zzz") && !to.contains("unclosed"),
            "the pattern is not echoed"
        );
    }
    let page = get(
        &app,
        &format!("/e/{slug}/review/group?key={group}&done=rule_regex_invalid"),
    );
    assert!(page.contains("That description regex is not valid"));
    assert_eq!(rule_count(dir, &b.entity_id), 0);

    let form = body(&[
        ("key", &group),
        ("scope", "account_regex"),
        ("description_regex", "^acme"),
    ]);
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
    assert_eq!(rule_count(dir, &b.entity_id), 0);

    // A valid pattern is saved; the pattern, never the description, is stored and shown.
    assert!(
        location(&make_regex_rule(&app, &slug, &group, r"^acme <b>gro\w+"))
            .contains("done=rule_saved")
    );
    assert!(location(&make_rule(&app, &slug, &group, Some("account"))).contains("done=rule_saved"));
    let stored = stored_rules(dir, &b.entity_id);
    assert_eq!(stored.len(), 2);
    assert!(
        stored.iter().any(|r| r.scope.kind() == "account"),
        "whole account is honored"
    );
    assert!(stored
        .iter()
        .any(|r| r.scope.description_regex() == Some(r"^acme <b>gro\w+")));
    let rules = get(&app, &format!("/e/{slug}/rules"));
    assert_safe(&rules);
    assert!(
        rules.contains("^acme &lt;b&gt;gro"),
        "the saved pattern is escaped"
    );
    assert!(!rules.contains("<b>gro"));
    let page = get(&app, &format!("/e/{slug}/review/group?key={group}"));
    assert_safe(&page);
    assert!(
        !page.contains("<b>Grocer"),
        "descriptions are not on the page"
    );
    assert_no_raw(dir, &[&page, &rules]);
}
