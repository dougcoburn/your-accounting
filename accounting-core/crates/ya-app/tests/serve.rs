//! `ya serve` handlers, registry, account setup and config writes.
//! Synthetic fixtures only (fixtures/statements). No real data.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use accounting_kernel::v2::{ImportBatch, NewFeed, ObservationInput};
use statement_adapter::load_config;
use ya_app::accounts::{create_account, display_key, AccountForm};
use ya_app::extractor_map::{map_path, ExtractorMap};
use ya_app::http::{bind, read_request, serve, Request, Response};
use ya_app::multipart::{parse_multipart, parse_urlencoded};
use ya_app::registry::{slugify, Registry};
use ya_app::web::{safe_upload_name, App};

const PORT: u16 = 5170;
const BOUNDARY: &str = "----yaTestBoundary7MA4YWxkTrZu0gW";

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("ya-serve-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("tmp");
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/statements")
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixtures().join(name)).expect("fixture")
}

fn app(dir: &Path) -> App {
    let mut app = App::new(dir, PORT);
    app.bankstmt_cmd = Some(
        fixtures()
            .join("fake-bankstmt")
            .to_string_lossy()
            .into_owned(),
    );
    app.pdftotext_cmd = Some(
        fixtures()
            .join("../paystubs/fake-pdftotext")
            .to_string_lossy()
            .into_owned(),
    );
    app
}

fn request(method: &str, target: &str, content_type: Option<&str>, body: Vec<u8>) -> Request {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = vec![("Host".to_string(), format!("127.0.0.1:{PORT}"))];
    if let Some(content_type) = content_type {
        headers.push(("Content-Type".to_string(), content_type.to_string()));
    }
    if method == "POST" {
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

fn get(app: &App, target: &str) -> Response {
    app.handle(&request("GET", target, None, Vec::new()))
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

fn post_form(app: &App, target: &str, form: &[(&str, &str)]) -> Response {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&");
    app.handle(&request(
        "POST",
        target,
        Some("application/x-www-form-urlencoded"),
        body.into_bytes(),
    ))
}

fn multipart(files: &[(&str, &[u8])]) -> Vec<u8> {
    multipart_with(files, None)
}

fn multipart_with(files: &[(&str, &[u8])], entity: Option<&str>) -> Vec<u8> {
    let mut body = Vec::new();
    if let Some(entity) = entity {
        body.extend_from_slice(
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"entity\"\r\n\r\n{entity}\r\n")
                .as_bytes(),
        );
    }
    for (name, data) in files {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

/// Upload with `default` as the default entity for new accounts ("" = none).
fn upload(app: &App, default: &str, files: &[(&str, &[u8])]) -> Response {
    app.handle(&request(
        "POST",
        "/upload",
        Some(&format!("multipart/form-data; boundary={BOUNDARY}")),
        multipart_with(files, Some(default)),
    ))
}

fn observations(dir: &Path, slug: &str) -> i64 {
    Registry::open(dir)
        .expect("registry")
        .open_checked(slug)
        .expect("open")
        .1
        .observation_count()
        .expect("count")
}

/// Hidden inputs of the first `<form>` whose action ends with `action` and
/// that contains `marker`.
fn form_fields(html: &str, action: &str, marker: &str) -> Vec<(String, String)> {
    let mut rest = html;
    while let Some(start) = rest.find("<form ") {
        let tail = &rest[start..];
        let end = tail.find("</form>").expect("form end");
        let form = &tail[..end];
        rest = &tail[end..];
        if !form.contains(&format!("action=\"{action}\"")) || !form.contains(marker) {
            continue;
        }
        let mut out = Vec::new();
        let mut scan = form;
        while let Some(at) = scan.find("<input type=\"hidden\" name=\"") {
            let after = &scan[at + 27..];
            let name_end = after.find('"').expect("name");
            let name = after[..name_end].to_string();
            let value_at = after.find("value=\"").expect("value") + 7;
            let value_end = after[value_at..].find('"').expect("value end");
            out.push((
                name,
                after[value_at..value_at + value_end].replace("&amp;", "&"),
            ));
            scan = &after[value_at + value_end..];
        }
        return out;
    }
    panic!("no form for {action} with {marker}");
}

fn create_entity(app: &App, name: &str) -> String {
    let response = post_form(app, "/entities", &[("name", name)]);
    assert_eq!(response.status, 303, "{}", response.body_text());
    let location = response.header("location").expect("location").to_string();
    location
        .strip_prefix("/e/")
        .and_then(|rest| rest.split('/').next())
        .expect("slug")
        .to_string()
}

// ----- registry and first run ---------------------------------------------

#[test]
fn slugs_are_safe_and_generic() {
    assert_eq!(
        slugify("Example Household").as_deref(),
        Some("example-household")
    );
    assert_eq!(slugify("  Acme LLC!! ").as_deref(), Some("acme-llc"));
    assert_eq!(slugify("../../etc/passwd").as_deref(), Some("etc-passwd"));
    assert_eq!(slugify("Ünïcode Co").as_deref(), Some("n-code-co"));
    assert_eq!(slugify("!!!"), None);
    assert!(slugify(&"a".repeat(200)).expect("long").len() <= 48);
}

#[test]
fn boots_with_zero_entities_and_offers_first_entity() {
    let tmp = Tmp::new("first");
    let app = app(tmp.path());
    assert!(Registry::open(tmp.path())
        .expect("registry")
        .list()
        .expect("list")
        .is_empty());
    let home = get(&app, "/");
    assert_eq!(home.status, 303);
    assert_eq!(home.header("location"), Some("/entities/new"));
    let page = get(&app, "/entities/new");
    assert_eq!(page.status, 200);
    assert!(page.body_text().contains("Create your first entity"));
    assert!(!tmp.path().join("db").join("ledger.sqlite").exists());
}

#[test]
fn creates_entities_each_with_its_own_database() {
    let tmp = Tmp::new("entities");
    let app = app(tmp.path());
    let first = create_entity(&app, "Example Household");
    assert_eq!(first, "example-household");
    let second = create_entity(&app, "Acme LLC");
    assert_eq!(second, "acme-llc");
    assert!(tmp.path().join("db/example-household.sqlite").is_file());
    assert!(tmp.path().join("db/acme-llc.sqlite").is_file());

    let registry = Registry::open(tmp.path()).expect("registry");
    let list = registry.list().expect("list");
    assert_eq!(list.len(), 2);
    let (entity, kernel) = registry.open_checked("acme-llc").expect("open");
    let row = kernel.entity().expect("read").expect("row");
    assert_eq!(row.id, entity.entity_id);
    assert_eq!(row.name, "Acme LLC");

    let home = get(&app, "/");
    assert_eq!(home.status, 200);
    let html = home.body_text();
    assert!(html.contains("Example Household") && html.contains("Acme LLC"));
    // The switcher lists whatever exists.
    let accounts = get(&app, "/e/acme-llc/accounts");
    assert!(accounts
        .body_text()
        .contains("href=\"/e/example-household/accounts\""));

    let duplicate = post_form(&app, "/entities", &[("name", "acme llc")]);
    assert_eq!(duplicate.status, 400);
    assert!(duplicate.body_text().contains("already exists"));
    let empty = post_form(&app, "/entities", &[("name", "   ")]);
    assert_eq!(empty.status, 400);
    assert_eq!(get(&app, "/e/nobody/accounts").status, 404);
}

#[test]
fn registry_refuses_a_swapped_database() {
    let tmp = Tmp::new("mismatch");
    let app = app(tmp.path());
    create_entity(&app, "Example Household");
    create_entity(&app, "Acme LLC");
    let db = tmp.path().join("db");
    fs::rename(db.join("acme-llc.sqlite"), db.join("swap.sqlite")).expect("mv");
    fs::copy(
        db.join("example-household.sqlite"),
        db.join("acme-llc.sqlite"),
    )
    .expect("cp");
    let err = Registry::open(tmp.path())
        .expect("registry")
        .open_checked("acme-llc")
        .map(|_| ())
        .expect_err("mismatch");
    assert_eq!(err.code, "RegistryMismatch");
    let page = post_form(
        &app,
        "/e/acme-llc/accounts",
        &[("name", "Example Checking"), ("kind", "checking")],
    );
    assert_eq!(page.status, 400);
    assert!(page.body_text().contains("RegistryMismatch"));
}

#[test]
fn an_unregistered_database_file_is_not_adopted() {
    let tmp = Tmp::new("adopt");
    fs::create_dir_all(tmp.path().join("db")).expect("db");
    fs::write(tmp.path().join("db/acme-llc.sqlite"), b"").expect("file");
    let err = Registry::open(tmp.path())
        .expect("registry")
        .create_entity("Acme LLC")
        .map(|_| ())
        .expect_err("refused");
    assert_eq!(err.code, "db_exists");
}

// ----- request guards -----------------------------------------------------

#[test]
fn foreign_host_and_cross_site_posts_are_refused() {
    let tmp = Tmp::new("guards");
    let app = app(tmp.path());
    let mut req = request("GET", "/", None, Vec::new());
    req.headers[0].1 = "evil.example:5170".to_string();
    assert_eq!(app.handle(&req).status, 403);
    let mut req = request("GET", "/", None, Vec::new());
    req.headers.clear();
    assert_eq!(app.handle(&req).status, 403);
    let mut req = request(
        "POST",
        "/entities",
        Some("application/x-www-form-urlencoded"),
        b"name=Acme+LLC".to_vec(),
    );
    req.headers.retain(|(key, _)| key != "Origin");
    req.headers
        .push(("Origin".to_string(), "http://evil.example".to_string()));
    assert_eq!(app.handle(&req).status, 403);
    assert!(Registry::open(tmp.path())
        .expect("registry")
        .list()
        .expect("list")
        .is_empty());
    let mut localhost = request("GET", "/style.css", None, Vec::new());
    localhost.headers[0].1 = format!("localhost:{PORT}");
    assert_eq!(app.handle(&localhost).status, 200);
}

/// The create-entity POST the way Chrome sends a normal form submit, with
/// the given `Host`, `Origin` and `Sec-Fetch-Site` (None = header absent).
fn browser_post(host: &str, origin: Option<&str>, site: Option<&str>, name: &str) -> Request {
    let mut headers = vec![
        ("Host".to_string(), host.to_string()),
        ("Connection".to_string(), "keep-alive".to_string()),
        ("Cache-Control".to_string(), "max-age=0".to_string()),
        ("Upgrade-Insecure-Requests".to_string(), "1".to_string()),
        (
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
        (
            "Accept".to_string(),
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_string(),
        ),
        ("Sec-Fetch-Mode".to_string(), "navigate".to_string()),
        ("Sec-Fetch-User".to_string(), "?1".to_string()),
        ("Sec-Fetch-Dest".to_string(), "document".to_string()),
        ("Accept-Language".to_string(), "en-US,en;q=0.9".to_string()),
    ];
    if let Some(origin) = origin {
        headers.push(("Origin".to_string(), origin.to_string()));
    }
    if let Some(site) = site {
        headers.push(("Sec-Fetch-Site".to_string(), site.to_string()));
    }
    Request {
        method: "POST".to_string(),
        path: "/entities".to_string(),
        query: String::new(),
        headers,
        body: format!("name={}", enc(name)).into_bytes(),
    }
}

fn entity_count(dir: &Path) -> usize {
    Registry::open(dir)
        .expect("registry")
        .list()
        .expect("list")
        .len()
}

#[test]
fn the_first_run_form_post_from_chrome_is_accepted() {
    // Regression: pages were served with `Referrer-Policy: no-referrer`, so
    // Chrome sent `Origin: null` (plus `Sec-Fetch-Site: same-origin`) on
    // the create-entity form post, and the guard refused it.
    let host = format!("127.0.0.1:{PORT}");
    let own = format!("http://127.0.0.1:{PORT}");
    let local = format!("http://localhost:{PORT}");
    let local_host = format!("localhost:{PORT}");
    let trailing = format!("{own}/");
    let cases: [(&str, Option<&str>, Option<&str>); 7] = [
        (&host, Some("null"), Some("same-origin")),
        (&host, Some(&own), Some("same-origin")),
        (&host, Some(&own), None),
        (&local_host, Some(&local), Some("same-origin")),
        (&host, Some(&trailing), Some("same-origin")),
        (&host, None, Some("none")),
        (&host, None, None),
    ];
    for (index, (host, origin, site)) in cases.into_iter().enumerate() {
        let tmp = Tmp::new(&format!("chrome-{index}"));
        let app = app(tmp.path());
        let response = app.handle(&browser_post(host, origin, site, "Example Household"));
        assert_eq!(
            response.status,
            303,
            "case {index}: {}",
            response.body_text()
        );
        assert!(response
            .header("location")
            .is_some_and(|location| location.starts_with("/e/example-household/accounts")));
        assert_eq!(entity_count(tmp.path()), 1, "case {index}");
    }
}

#[test]
fn cross_site_posts_are_refused_by_origin_and_fetch_metadata() {
    let host = format!("127.0.0.1:{PORT}");
    let own = format!("http://127.0.0.1:{PORT}");
    let https = format!("https://127.0.0.1:{PORT}");
    let cases: [(Option<&str>, Option<&str>); 10] = [
        (Some("null"), None),
        (Some("null"), Some("cross-site")),
        (Some("null"), Some("none")),
        (Some("http://127.0.0.1:8080"), Some("same-site")),
        (Some("http://127.0.0.1:8080"), None),
        (Some("http://evil.example"), Some("cross-site")),
        (Some(&https), None),
        (Some(&own), Some("cross-site")),
        (None, Some("cross-site")),
        (None, Some("same-site")),
    ];
    let tmp = Tmp::new("cross-site");
    let app = app(tmp.path());
    for (index, (origin, site)) in cases.into_iter().enumerate() {
        let response = app.handle(&browser_post(&host, origin, site, "Acme LLC"));
        assert_eq!(response.status, 403, "case {index}");
        assert_eq!(response.body_text(), "cross-site request refused");
    }
    assert_eq!(entity_count(tmp.path()), 0);
}

#[test]
fn the_guard_follows_the_bound_port() {
    let tmp = Tmp::new("port");
    let app = App::new(tmp.path(), 5999);
    let refused = app.handle(&browser_post(
        "127.0.0.1:5999",
        Some("http://127.0.0.1:5170"),
        Some("same-origin"),
        "Acme LLC",
    ));
    assert_eq!(refused.status, 403);
    let accepted = app.handle(&browser_post(
        "127.0.0.1:5999",
        Some("http://127.0.0.1:5999"),
        Some("same-origin"),
        "Acme LLC",
    ));
    assert_eq!(accepted.status, 303, "{}", accepted.body_text());
    // The default port is not special once another one is bound.
    let wrong_host = app.handle(&browser_post(
        "127.0.0.1:5170",
        Some("http://127.0.0.1:5170"),
        Some("same-origin"),
        "Example Household",
    ));
    assert_eq!(wrong_host.status, 403);
    assert_eq!(entity_count(tmp.path()), 1);
}

#[test]
fn responses_keep_the_origin_on_same_origin_posts() {
    let mut out = Vec::new();
    ya_app::http::write_response(&mut out, &Response::text(200, "ok")).expect("write");
    let head = String::from_utf8(out).expect("utf8");
    // `no-referrer` makes browsers send `Origin: null` on form posts.
    assert!(head.contains("Referrer-Policy: same-origin\r\n"), "{head}");
    assert!(!head.contains("no-referrer"));
}

// ----- accounts -----------------------------------------------------------

#[test]
fn creating_an_account_creates_its_ledger_account() {
    let tmp = Tmp::new("account");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let registry = Registry::open(tmp.path()).expect("registry");
    let (_, mut kernel) = registry.open_checked(&slug).expect("open");
    let form = |name: &str, kind: &str, mode: &str| AccountForm {
        name: name.to_string(),
        kind: kind.to_string(),
        tracking_mode: mode.to_string(),
        institution: "Example Bank".to_string(),
        last4: String::new(),
    };
    let checking = create_account(
        &mut kernel,
        &form("Example Checking", "checking", "transparent"),
    )
    .expect("checking");
    let ledger = kernel
        .ledger_account(checking.ledger_account_id.as_deref().expect("ledger id"))
        .expect("read")
        .expect("row");
    assert_eq!(
        ledger.financial_account_id.as_deref(),
        Some(checking.financial_account_id.as_str())
    );
    assert_eq!(
        (ledger.account_type.as_str(), ledger.kind.as_str()),
        ("asset", "cash")
    );

    let card = create_account(&mut kernel, &form("Example Card", "credit_card", "")).expect("card");
    let card_ledger = kernel
        .ledger_accounts_for_financial_account(&card.financial_account_id)
        .expect("rows");
    assert_eq!(card_ledger.len(), 1);
    assert_eq!(
        (
            card_ledger[0].account_type.as_str(),
            card_ledger[0].kind.as_str()
        ),
        ("liability", "card")
    );

    let hsa = create_account(&mut kernel, &form("Example HSA", "hsa", "transparent")).expect("hsa");
    let hsa_ledger = kernel
        .ledger_accounts_for_financial_account(&hsa.financial_account_id)
        .expect("rows");
    assert_eq!(hsa_ledger[0].kind, "investment");
    let err =
        create_account(&mut kernel, &form("Example HSA 2", "hsa", "black_box")).expect_err("hsa");
    assert_eq!(err.code, "tracking_mode");
    let err = create_account(
        &mut kernel,
        &form("Example Savings", "savings", "black_box"),
    )
    .expect_err("savings");
    assert_eq!(err.code, "tracking_mode");

    // Black box is for cash only; brokerage is always transparent.
    let err = create_account(
        &mut kernel,
        &form("Example Brokerage", "brokerage", "black_box"),
    )
    .expect_err("brokerage black box");
    assert_eq!(err.code, "tracking_mode");
    let cash = create_account(&mut kernel, &form("Example Cash", "cash", "black_box"))
        .expect("black-box cash");
    assert_eq!(cash.ledger_account_id, None);
    let open_brokerage = create_account(
        &mut kernel,
        &form("Example Brokerage 2", "brokerage", "transparent"),
    )
    .expect("brokerage transparent");
    assert!(open_brokerage.ledger_account_id.is_some());

    // Other asset has its own ledger kind; fixed_asset is property and vehicles.
    for (name, kind, ledger_kind) in [
        ("Example Other", "other_asset", "other_asset"),
        ("Example Gift Card", "gift_card", "other_asset"),
        ("Example House", "real_estate", "fixed_asset"),
        ("Example Car", "vehicle", "fixed_asset"),
    ] {
        let created = create_account(&mut kernel, &form(name, kind, "")).expect(kind);
        let rows = kernel
            .ledger_accounts_for_financial_account(&created.financial_account_id)
            .expect("rows");
        assert_eq!(
            (rows[0].account_type.as_str(), rows[0].kind.as_str()),
            ("asset", ledger_kind),
            "{kind}"
        );
    }

    let mut bad = form("Example Loan", "loan", "");
    bad.last4 = "12345".to_string();
    assert_eq!(
        create_account(&mut kernel, &bad).expect_err("last4").code,
        "last4"
    );

    let listed = kernel.list_financial_accounts().expect("list");
    assert_eq!(listed.len(), 9);
    let black_box: Vec<_> = listed
        .iter()
        .filter(|row| row.tracking_mode == "black_box")
        .map(|row| row.kind.as_str())
        .collect();
    assert_eq!(black_box, ["cash"]);
    assert!(listed.iter().all(|row| row.currency == "USD"));
}

#[test]
fn accounts_page_creates_lists_and_writes_the_mapping() {
    let tmp = Tmp::new("accounts-page");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let response = post_form(
        &app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", "Example Checking"),
            ("kind", "checking"),
            ("tracking_mode", "transparent"),
            ("institution", "Example Bank"),
            ("last4", "1234"),
            ("bank", "example"),
            ("statement_kind", "deposit"),
            ("key", "1234"),
        ],
    );
    assert_eq!(response.status, 303, "{}", response.body_text());
    let page = get(&app, response.header("location").expect("location"));
    let html = page.body_text();
    assert!(html.contains("Account created."));
    assert!(html.contains("Example Checking"));
    assert!(html.contains("…1234"));
    assert!(html.contains("asset / cash"));
    assert!(html.contains("example · deposit · 1234"));

    let config = load_config(&tmp.path().join("accounts.toml")).expect("config");
    assert!(!config.feed_id.is_empty());
    assert_eq!(config.account.len(), 1);
    let row = &config.account[0];
    assert_eq!(
        (row.bank.as_str(), row.kind.as_str(), row.key.as_str()),
        ("example", "deposit", "1234")
    );
    assert_eq!(row.entity.as_deref(), Some(slug.as_str()));
    let registry = Registry::open(tmp.path()).expect("registry");
    let (_, kernel) = registry.open_checked(&slug).expect("open");
    let accounts = kernel.list_financial_accounts().expect("list");
    assert_eq!(row.financial_account_id, accounts[0].id);

    // The same statement account cannot be mapped twice for one entity.
    let again = post_form(
        &app,
        &format!("/e/{slug}/mappings"),
        &[
            ("financial_account_id", &accounts[0].id),
            ("bank", "example"),
            ("statement_kind", "deposit"),
            ("key", "1234"),
        ],
    );
    assert_eq!(again.status, 400);
    assert!(again.body_text().contains("already mapped"));
    // A value that would break the TOML is refused before anything is written.
    let bad = post_form(
        &app,
        &format!("/e/{slug}/mappings"),
        &[
            ("financial_account_id", &accounts[0].id),
            ("bank", "ex\"ample"),
            ("statement_kind", "deposit"),
            ("key", "5555"),
        ],
    );
    assert_eq!(bad.status, 400);
    assert_eq!(
        load_config(&tmp.path().join("accounts.toml"))
            .expect("config")
            .account
            .len(),
        1
    );
    // HSA black box is refused by the form handler too.
    let hsa = post_form(
        &app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", "Example HSA"),
            ("kind", "hsa"),
            ("tracking_mode", "black_box"),
        ],
    );
    assert_eq!(hsa.status, 400);
}

#[test]
fn mapping_rows_route_to_their_entity() {
    let tmp = Tmp::new("routing");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    for slug in [&household, &business] {
        let response = post_form(
            &app,
            &format!("/e/{slug}/accounts"),
            &[
                ("name", "Example Checking"),
                ("kind", "checking"),
                ("bank", "example"),
                ("statement_kind", "deposit"),
                ("key", if slug == &household { "1234" } else { "9999" }),
            ],
        );
        assert_eq!(response.status, 303, "{}", response.body_text());
    }
    // october.json (key 1234) goes to the household whatever the default is.
    let ok = upload(
        &app,
        &business,
        &[("october.json", &fixture("october.json"))],
    );
    let html = ok.body_text();
    assert!(html.contains(">imported<"), "{html}");
    assert!(html.contains("<td>Example Household</td>"), "{html}");
    assert_eq!(observations(tmp.path(), &household), 2);
    assert_eq!(observations(tmp.path(), &business), 0);
    let business_page = get(&app, &format!("/e/{business}/accounts")).body_text();
    assert!(business_page.contains("example · deposit · 9999"));
    assert!(!business_page.contains("example · deposit · 1234"));
}

// ----- upload -------------------------------------------------------------

#[test]
fn upload_json_with_unmapped_account_then_create_map_and_retry() {
    let tmp = Tmp::new("upload-json");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");

    let first = upload(&app, &slug, &[("unmapped.json", &fixture("unmapped.json"))]);
    assert_eq!(first.status, 200);
    let html = first.body_text();
    assert!(html.contains("column=account"), "{html}");
    assert!(html.contains("Unmapped account sections"));
    assert!(html.contains("example · deposit · 9999"));
    assert!(html.contains("Create, map and retry"));
    assert!(
        !html.contains("Acme Corp inflow"),
        "no transaction text in the page"
    );
    assert!(tmp.path().join("inbox/unmapped.json").is_file());

    let mut form = form_fields(&html, "/fix", "value=\"create\"");
    assert!(form
        .iter()
        .any(|(k, v)| k == "files" && v == "unmapped.json"));
    assert!(
        !form.iter().any(|(_, v)| v == "9999"),
        "the key is re-read from the file"
    );
    for (k, v) in [
        ("entity", slug.as_str()),
        ("name", "Example Checking"),
        ("kind", "checking"),
        ("tracking_mode", "transparent"),
        ("institution", "example"),
        ("last4", "9999"),
    ] {
        form.push((k.to_string(), v.to_string()));
    }
    let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let fixed = post_form(&app, "/fix", &pairs);
    assert_eq!(fixed.status, 200);
    let html = fixed.body_text();
    assert!(html.contains("Mapped example deposit 9999"), "{html}");
    assert!(html.contains(">imported<"), "{html}");
    assert!(html.contains("1 new, 0 revised, 0 unchanged"));

    let config = load_config(&tmp.path().join("accounts.toml")).expect("config");
    assert_eq!(config.account.len(), 1);
    assert_eq!(config.account[0].key, "9999");
    let registry = Registry::open(tmp.path()).expect("registry");
    let (_, kernel) = registry.open_checked(&slug).expect("open");
    assert_eq!(kernel.observation_count().expect("count"), 1);
    let accounts = kernel.list_financial_accounts().expect("list");
    assert_eq!(accounts.len(), 1);
    assert_eq!(
        kernel
            .ledger_accounts_for_financial_account(&accounts[0].id)
            .expect("ledger")
            .len(),
        1
    );
    drop(kernel);

    let again = upload(&app, &slug, &[("unmapped.json", &fixture("unmapped.json"))]);
    assert!(
        again.body_text().contains(">skipped<"),
        "{}",
        again.body_text()
    );
}

#[test]
fn upload_pdf_runs_the_extractor_and_maps_to_an_existing_account() {
    let tmp = Tmp::new("upload-pdf");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let created = post_form(
        &app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", "Example Checking"),
            ("kind", "checking"),
            ("last4", "1234"),
        ],
    );
    assert_eq!(created.status, 303);
    fs::create_dir_all(tmp.path().join("inbox")).expect("inbox");
    fs::write(
        tmp.path().join("inbox/stub-output.json"),
        fixture("october.json"),
    )
    .expect("stub");

    let pdf: &[u8] = b"%PDF-1.4 synthetic\n";
    let response = upload(
        &app,
        &slug,
        &[
            ("October statement.pdf", pdf),
            ("unsupported-statement.pdf", pdf),
            ("notes.txt", b"not a statement"),
        ],
    );
    let html = response.body_text();
    assert!(html.contains("column=account"), "{html}");
    assert!(html.contains("column=unsupported"));
    assert!(html.contains("Extractor map"));
    assert!(html.contains("1 file(s) skipped"));
    assert!(tmp.path().join("inbox/October_statement.pdf").is_file());
    assert!(tmp
        .path()
        .join("extracted/October_statement.json")
        .is_file());
    assert!(!html.contains("Acme Corp payroll"));

    let form = form_fields(&html, "/fix", "value=\"existing\"");
    let registry = Registry::open(tmp.path()).expect("registry");
    let id = registry
        .open_checked(&slug)
        .expect("open")
        .1
        .list_financial_accounts()
        .expect("list")[0]
        .id
        .clone();
    let mut pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let target = format!("{slug}|{id}");
    pairs.push(("target", &target));
    let fixed = post_form(&app, "/fix", &pairs);
    let html = fixed.body_text();
    assert!(html.contains("Mapped example deposit 1234"), "{html}");
    assert!(html.contains(">imported<"));
    assert!(
        html.contains("column=unsupported"),
        "the other file still reports its own error"
    );
    let config = load_config(&tmp.path().join("accounts.toml")).expect("config");
    assert_eq!(config.account[0].financial_account_id, id);

    // A tampered retry naming a file outside the inbox is refused.
    let bad = post_form(&app, "/retry", &[("files", "../accounts.toml")]);
    assert_eq!(bad.status, 400);
}

/// Upload an AFCU-style PDF whose savings heading is unmapped, map its
/// checking section to an existing account, and return the page and the
/// entity's observation count.
fn upload_heading_statement(name: &str) -> (String, usize, i64) {
    let tmp = Tmp::new(name);
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let created = post_form(
        &app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", "Example Checking"),
            ("kind", "checking"),
            ("last4", "4321"),
        ],
    );
    assert_eq!(created.status, 303);
    let pdf: &[u8] = b"%PDF-1.4 synthetic\n";
    let response = upload(&app, &slug, &[(&format!("{name}.pdf"), pdf)]);
    let html = response.body_text();
    assert!(!html.contains("column=amount"), "{html}");
    assert!(html.contains("unmapped heading"), "{html}");
    let form = form_fields(&html, "/fix", "value=\"existing\"");
    let registry = Registry::open(tmp.path()).expect("registry");
    let id = registry
        .open_checked(&slug)
        .expect("open")
        .1
        .list_financial_accounts()
        .expect("list")[0]
        .id
        .clone();
    let mut pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let target = format!("{slug}|{id}");
    pairs.push(("target", &target));
    let html = post_form(&app, "/fix", &pairs).body_text();
    assert!(html.contains(">imported<"), "{html}");
    let accounts = registry
        .open_checked(&slug)
        .expect("open")
        .1
        .list_financial_accounts()
        .expect("list")
        .len();
    (html, accounts, observations(tmp.path(), &slug))
}

#[test]
fn an_uploaded_statement_with_an_unmapped_heading_imports_only_the_mapped_section() {
    let (_, _, baseline) = upload_heading_statement("statement-heading");
    for (name, transactions, activity) in [
        ("statement-heading-zero-row", 0, ", no activity"),
        ("statement-heading-active", 2, ""),
    ] {
        let (html, accounts, observed) = upload_heading_statement(name);
        assert!(
            html.contains(&format!(
                "unmapped heading, {transactions} transaction(s){activity}<"
            )),
            "{html}"
        );
        assert_eq!(accounts, 1, "no account for the unmapped section");
        assert_eq!(observed, baseline, "no rows for the unmapped section");
    }
}

#[test]
fn balance_mismatches_import_and_are_resolved_on_the_accounts_page() {
    let tmp = Tmp::new("chain");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let created = post_form(
        &app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", "Example Checking"),
            ("kind", "checking"),
            ("bank", "example"),
            ("statement_kind", "deposit"),
            ("key", "1234"),
        ],
    );
    assert_eq!(created.status, 303);
    let html = upload(
        &app,
        &slug,
        &[
            ("september.json", &fixture("september.json")),
            ("chain-mismatch.json", &fixture("chain-mismatch.json")),
        ],
    )
    .body_text();
    assert!(!html.contains("column=chain"), "{html}");
    assert_eq!(html.matches(">imported<").count(), 2, "{html}");
    assert!(html.contains("1 issue(s) recorded"), "{html}");

    let page = get(&app, &format!("/e/{slug}/accounts")).body_text();
    assert!(page.contains("<h2>Open issues</h2>"), "{page}");
    assert!(page.contains("balance_mismatch"), "{page}");
    let marker = "/issues/";
    let start = page.find(marker).expect("resolve form") + marker.len();
    let id = &page[start..start + page[start..].find('/').unwrap()];
    let action = format!("/e/{slug}/issues/{id}/resolve");
    let refused = post_form(&app, &action, &[("note", " ")]).body_text();
    assert!(refused.contains("Write a note"), "{refused}");
    let resolved = post_form(&app, &action, &[("note", "Restated by the bank.")]).body_text();
    assert!(resolved.contains("Issue resolved."), "{resolved}");
    assert!(!resolved.contains("<h2>Open issues</h2>"), "{resolved}");
}

#[test]
fn coverage_gaps_are_informational_on_the_accounts_page() {
    let tmp = Tmp::new("coverage");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let created = post_form(
        &app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", "Example Checking"),
            ("kind", "checking"),
            ("bank", "example"),
            ("statement_kind", "deposit"),
            ("key", "1234"),
        ],
    );
    assert_eq!(created.status, 303);
    // November (no activity) continues October, which is not uploaded yet.
    let november = r#"{
        "schema_version": "1.0.0",
        "bank": "example",
        "layout": "example.checking",
        "accounts": [{
            "account": {"product": "Example Checking", "kind": "deposit", "account_key": "1234", "number_last4": "1234"},
            "period": {"start": "2026-11-01", "end": "2026-11-30"},
            "summary": {"beginning_balance": "1160.00", "ending_balance": "1160.00"},
            "transactions": []
        }]
    }"#;
    let html = upload(
        &app,
        &slug,
        &[
            ("september.json", &fixture("september.json")),
            ("november.json", november.as_bytes()),
        ],
    )
    .body_text();
    assert_eq!(html.matches(">imported<").count(), 2, "{html}");
    assert!(!html.contains("issue(s) recorded"), "{html}");
    assert!(html.contains("1 coverage gap(s) remain"), "{html}");

    let page = get(&app, &format!("/e/{slug}/accounts")).body_text();
    assert!(!page.contains("<h2>Open issues</h2>"), "{page}");
    let gaps = &page[page.find("<h2>Coverage gaps</h2>").expect("gaps section")..];
    assert!(gaps.contains("2026-10-01 to 2026-10-31"), "{gaps}");
    assert!(gaps.contains("60.00"), "{gaps}");
    assert!(!gaps.contains("/resolve"), "no Resolve for a coverage gap");
    assert!(page.contains("opening 1000.00 on 2026-09-01"), "{page}");

    // October fills it.
    let html = upload(&app, &slug, &[("october.json", &fixture("october.json"))]).body_text();
    assert!(html.contains("1 coverage gap(s) filled"), "{html}");
    let page = get(&app, &format!("/e/{slug}/accounts")).body_text();
    assert!(!page.contains("<h2>Coverage gaps</h2>"), "{page}");
    assert!(!page.contains("<h2>Open issues</h2>"), "{page}");
}

#[test]
fn upload_names_are_sanitised() {
    assert_eq!(
        safe_upload_name("a/b/../Statement Oct.PDF").as_deref(),
        Some("Statement_Oct.pdf")
    );
    assert_eq!(
        safe_upload_name("..hidden.json").as_deref(),
        Some("hidden.json")
    );
    assert_eq!(safe_upload_name("notes.txt"), None);
    assert_eq!(safe_upload_name("noext"), None);
    assert_eq!(safe_upload_name(".pdf").as_deref(), Some("statement.pdf"));
}

// ----- extractor map ------------------------------------------------------

#[test]
fn extractor_map_edits_heading_entries_and_keeps_the_rest() {
    let tmp = Tmp::new("afcu");
    let app = app(tmp.path());
    let path = map_path(tmp.path());
    fs::create_dir_all(path.parent().expect("dir")).expect("local");
    fs::write(
        &path,
        "# synthetic map\n[accounts.\"example:1234\"]\nbank_id = \"999999999\"\n\n\
[accounts.\"afcu:example share savings\"]\nkey = \"afcu-savings-01\"\nbank_id = \"888888888\"\n",
    )
    .expect("seed");

    let page = get(&app, "/extractor-map").body_text();
    assert!(page.contains("example share savings"));
    assert!(page.contains("afcu-savings-01"));
    assert!(
        !page.contains("999999999") && !page.contains("888888888"),
        "bank ids are never shown"
    );

    let saved = post_form(
        &app,
        "/extractor-map",
        &[
            ("bank", "afcu"),
            ("heading", "Example  Share SAVINGS"),
            ("key", "afcu-savings-01"),
            ("last4", "0001"),
        ],
    );
    assert_eq!(saved.status, 200, "{}", saved.body_text());
    let added = post_form(
        &app,
        "/extractor-map",
        &[
            ("bank", "afcu"),
            ("heading", "Example Checking"),
            ("key", "afcu-checking-01"),
            ("last4", ""),
        ],
    );
    assert_eq!(added.status, 200);

    let text = fs::read_to_string(&path).expect("read");
    assert!(text.contains("# synthetic map"));
    assert!(text.contains("[accounts.\"example:1234\"]\nbank_id = \"999999999\""));
    assert!(text.contains("bank_id = \"888888888\""));
    assert!(text.contains("last4 = \"0001\""));
    assert!(text.contains("[accounts.\"afcu:example checking\"]\nkey = \"afcu-checking-01\""));
    assert_eq!(text.matches("afcu:example share savings").count(), 1);
    let entries = ExtractorMap::load(&path).expect("load").heading_entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].last4.as_deref(), Some("0001"));
    assert!(entries[0].has_bank_id);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).expect("meta").permissions().mode() & 0o777,
            0o600
        );
    }

    let bad = post_form(
        &app,
        "/extractor-map",
        &[
            ("bank", "afcu"),
            ("heading", "x"),
            ("key", "k"),
            ("last4", "12"),
        ],
    );
    assert_eq!(bad.status, 400);
}

#[test]
fn extractor_map_refuses_toml_it_cannot_round_trip() {
    let err = ExtractorMap::parse("accounts = { inline = true }\n").expect_err("inline");
    assert_eq!(err.code, "format");
    let mut map = ExtractorMap::parse("").expect("empty");
    map.upsert_heading("afcu", "Example Savings", "afcu-s", None)
        .expect("add");
    assert_eq!(
        map.render(),
        "[accounts.\"afcu:example savings\"]\nkey = \"afcu-s\"\n"
    );
    assert!(map.upsert_heading("chase", "x", "y", None).is_err());
}

// ----- helpers and socket -------------------------------------------------

#[test]
fn display_key_keeps_only_the_last_four_digits() {
    assert_eq!(display_key("1234"), "1234");
    assert_eq!(display_key("123456789"), "…6789");
    assert_eq!(display_key("chk-000123456789"), "chk-…6789");
    assert_eq!(display_key("afcu-savings-01"), "afcu-savings-01");
}

#[test]
fn form_parsers_handle_encoding_and_multipart() {
    let form = parse_urlencoded("name=Acme+LLC&x=%2F%3D&bad=%zz");
    assert_eq!(form[0], ("name".to_string(), "Acme LLC".to_string()));
    assert_eq!(form[1].1, "/=");
    assert_eq!(form[2].1, "%zz");
    let body = multipart(&[("a.json", b"{}"), ("b.pdf", b"%PDF\r\n--x")]);
    let parts = parse_multipart(&body, BOUNDARY).expect("parts");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[1].filename.as_deref(), Some("b.pdf"));
    assert_eq!(parts[1].data, b"%PDF\r\n--x");
    assert!(parse_multipart(b"garbage", BOUNDARY).is_none());
}

#[test]
fn serves_over_loopback_only() {
    let tmp = Tmp::new("socket");
    let listener = bind(0).expect("bind");
    let addr = listener.local_addr().expect("addr");
    assert!(addr.ip().is_loopback());
    let app = App::new(tmp.path(), addr.port());
    std::thread::spawn(move || serve(listener, move |request| app.handle(request)));
    let mut stream = TcpStream::connect(addr).expect("connect");
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    )
    .expect("write");
    let mut reply = String::new();
    stream.read_to_string(&mut reply).expect("read");
    assert!(reply.starts_with("HTTP/1.1 303"), "{reply}");
    assert!(reply.contains("Location: /entities/new"));
    assert!(reply.contains("Content-Security-Policy: default-src 'none'"));

    let mut stream = TcpStream::connect(addr).expect("connect");
    write!(
        stream,
        "POST /entities HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        addr.port()
    )
    .expect("write");
    let mut reply = String::new();
    stream.read_to_string(&mut reply).expect("read");
    assert!(reply.starts_with("HTTP/1.1 411"), "{reply}");
}

#[test]
fn request_reader_parses_a_body() {
    let raw = b"POST /entities?x=1 HTTP/1.1\r\nHost: 127.0.0.1:5170\r\nContent-Length: 13\r\n\r\nname=Acme+LLC";
    let request = read_request(&raw[..]).expect("request");
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/entities");
    assert_eq!(request.query, "x=1");
    assert_eq!(request.body, b"name=Acme+LLC");
}

// ----- per-account routing -------------------------------------------------

fn map(app: &App, slug: &str, name: &str, kind: &str, statement_kind: &str, key: &str) {
    let response = post_form(
        app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", name),
            ("kind", kind),
            ("bank", "example"),
            ("statement_kind", statement_kind),
            ("key", key),
        ],
    );
    assert_eq!(response.status, 303, "{}", response.body_text());
}

#[test]
fn one_statement_lands_in_each_owning_entity() {
    let tmp = Tmp::new("multi");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    map(
        &app,
        &household,
        "Example Checking",
        "checking",
        "deposit",
        "1234",
    );
    map(
        &app,
        &business,
        "Example Card",
        "credit_card",
        "card",
        "5588",
    );

    let response = upload(
        &app,
        "",
        &[("multi-account.json", &fixture("multi-account.json"))],
    );
    assert_eq!(response.status, 200);
    let html = response.body_text();
    assert_eq!(html.matches(">imported<").count(), 2, "{html}");
    assert!(html.contains("example · deposit · 1234"));
    assert!(html.contains("example · card · 5588"));
    assert!(html.contains("<td>Example Household</td>"));
    assert!(html.contains("<td>Acme LLC</td>"));
    assert!(!html.contains("Unmapped account sections"));
    assert!(!html.contains("Acme Corp payroll") && !html.contains("Example Hardware"));
    assert_eq!(observations(tmp.path(), &household), 2);
    assert_eq!(observations(tmp.path(), &business), 1);

    let again = upload(
        &app,
        "",
        &[("multi-account.json", &fixture("multi-account.json"))],
    );
    assert_eq!(again.body_text().matches(">skipped<").count(), 2);
}

#[test]
fn an_unmapped_section_offers_create_and_map_while_the_rest_imports() {
    let tmp = Tmp::new("multi-unmapped");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    map(
        &app,
        &household,
        "Example Checking",
        "checking",
        "deposit",
        "1234",
    );

    let html = upload(
        &app,
        &business,
        &[("multi-account.json", &fixture("multi-account.json"))],
    )
    .body_text();
    assert_eq!(html.matches(">imported<").count(), 1, "{html}");
    assert!(html.contains("Unmapped account sections"));
    assert!(html.contains("<strong>example · card · 5588</strong>"));
    assert!(
        html.contains("<option value=\"acme-llc\" selected>Acme LLC</option>"),
        "the default entity is preselected for create-and-map"
    );
    assert_eq!(observations(tmp.path(), &household), 2);
    assert_eq!(observations(tmp.path(), &business), 0);

    let mut form = form_fields(&html, "/fix", "value=\"create\"");
    assert!(form.iter().any(|(k, v)| k == "account" && v == "1"));
    for (k, v) in [
        ("entity", "acme-llc"),
        ("name", "Example Card"),
        ("kind", "credit_card"),
        ("tracking_mode", "transparent"),
        ("last4", "5588"),
    ] {
        form.push((k.to_string(), v.to_string()));
    }
    let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let fixed = post_form(&app, "/fix", &pairs).body_text();
    assert!(
        fixed.contains("Mapped example card 5588 to acme-llc"),
        "{fixed}"
    );
    assert!(
        fixed.contains(">skipped<"),
        "the checking section was already imported"
    );
    assert!(fixed.contains(">imported<"), "{fixed}");
    assert_eq!(observations(tmp.path(), &business), 1);
    let config = load_config(&tmp.path().join("accounts.toml")).expect("config");
    let card = config
        .account
        .iter()
        .find(|row| row.key == "5588")
        .expect("card row");
    assert_eq!(card.entity.as_deref(), Some("acme-llc"));
}

#[test]
fn upload_without_a_default_entity_routes_by_mapping() {
    let tmp = Tmp::new("no-default");
    let app = app(tmp.path());
    let _household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    map(
        &app,
        &business,
        "Example Checking",
        "checking",
        "deposit",
        "1234",
    );
    let page = get(&app, "/upload");
    assert_eq!(page.status, 200);
    assert!(page
        .body_text()
        .contains("<option value=\"\" selected>(none)</option>"));
    let html = upload(&app, "", &[("october.json", &fixture("october.json"))]).body_text();
    assert!(html.contains(">imported<"), "{html}");
    assert!(html.contains("<td>Acme LLC</td>"));
    assert_eq!(observations(tmp.path(), &business), 2);
    // The old per-entity upload URL now points at the shared page.
    let old = get(&app, &format!("/e/{business}/upload"));
    assert_eq!(old.header("location"), Some("/upload?entity=acme-llc"));
}

#[test]
fn a_mapping_row_without_entity_needs_a_default_when_several_exist() {
    let tmp = Tmp::new("legacy-row");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    create_entity(&app, "Acme LLC");
    let id = {
        let registry = Registry::open(tmp.path()).expect("registry");
        let (_, mut kernel) = registry.open_checked(&household).expect("open");
        create_account(
            &mut kernel,
            &AccountForm {
                name: "Example Checking".to_string(),
                kind: "checking".to_string(),
                tracking_mode: String::new(),
                institution: String::new(),
                last4: String::new(),
            },
        )
        .expect("account")
        .financial_account_id
    };
    fs::write(
        tmp.path().join("accounts.toml"),
        format!(
            "feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFEED\"\nfeed_name = \"Bank statements\"\n\n\
[[account]]\nbank = \"example\"\nkind = \"deposit\"\nkey = \"1234\"\nfinancial_account_id = \"{id}\"\n"
        ),
    )
    .expect("legacy config");
    let html = upload(&app, "", &[("october.json", &fixture("october.json"))]).body_text();
    assert!(html.contains("column=entity"), "{html}");
    let html = upload(
        &app,
        &household,
        &[("october.json", &fixture("october.json"))],
    )
    .body_text();
    assert!(html.contains(">imported<"), "{html}");
    assert_eq!(observations(tmp.path(), &household), 2);
}

// ----- moving an account between entities ---------------------------------

/// Rows in `table` of an entity database, read directly (test only).
fn rows_in(dir: &Path, slug: &str, table: &str) -> i64 {
    let conn =
        rusqlite::Connection::open(dir.join("db").join(format!("{slug}.sqlite"))).expect("open");
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .expect("count")
}

fn account_id(dir: &Path, slug: &str, name: &str) -> Option<String> {
    let (_, kernel) = Registry::open(dir)
        .expect("registry")
        .open_checked(slug)
        .expect("open");
    kernel
        .list_financial_accounts()
        .expect("list")
        .into_iter()
        .find(|row| row.name == name)
        .map(|row| row.id)
}

fn doctor_clean(dir: &Path, slug: &str) {
    let (_, mut kernel) = Registry::open(dir)
        .expect("registry")
        .open_checked(slug)
        .expect("open");
    let report = kernel.doctor(None).expect("doctor");
    assert_eq!(report.exit_status, 0, "{slug}: {:?}", report.findings);
}

fn move_to(app: &App, slug: &str, id: &str, target: &str) -> Response {
    post_form(
        app,
        &format!("/e/{slug}/accounts/{id}/move"),
        &[("target", target)],
    )
}

const MOVED_TABLES: &[&str] = &[
    "financial_accounts",
    "ledger_accounts",
    "statements",
    "observations",
    "import_runs",
    "balance_assertions",
];

#[test]
fn an_account_moves_with_its_imported_data_and_mapping() {
    let tmp = Tmp::new("move");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    // Created under the wrong entity, then imported there.
    map(
        &app,
        &household,
        "Example Checking",
        "checking",
        "deposit",
        "1234",
    );
    map(
        &app,
        &household,
        "Example Card",
        "credit_card",
        "card",
        "5588",
    );
    let first = upload(
        &app,
        "",
        &[
            ("october.json", &fixture("october.json")),
            ("card-october.json", &fixture("card-october.json")),
        ],
    );
    assert_eq!(first.status, 200, "{}", first.body_text());
    let checking = account_id(tmp.path(), &household, "Example Checking").expect("id");
    let config = tmp.path().join("accounts.toml");
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&config, fs::Permissions::from_mode(0o640)).expect("chmod");
    }
    let config_before = fs::read_to_string(&config).expect("config");
    let source_before: Vec<i64> = MOVED_TABLES
        .iter()
        .map(|table| rows_in(tmp.path(), &household, table))
        .collect();
    let source_commits = rows_in(tmp.path(), &household, "commits");
    let target_commits = rows_in(tmp.path(), &business, "commits");
    assert!(observations(tmp.path(), &household) > 2);

    // The page offers the move; the POST carries it out.
    let page = get(&app, &format!("/e/{household}/accounts"));
    assert!(page.body_text().contains(&format!(
        "action=\"/e/{household}/accounts/{checking}/move\""
    )));
    let moved = move_to(&app, &household, &checking, &business);
    let html = moved.body_text();
    assert_eq!(moved.status, 200, "{html}");
    assert!(
        html.contains("Moved “Example Checking” here with 1 statement, 2 imported transactions"),
        "{html}"
    );
    assert!(html.contains("Acme LLC · Accounts"));

    // Gone from the source, present in the target with the same id.
    assert_eq!(account_id(tmp.path(), &household, "Example Checking"), None);
    assert_eq!(
        account_id(tmp.path(), &business, "Example Checking").as_deref(),
        Some(checking.as_str())
    );
    assert!(account_id(tmp.path(), &household, "Example Card").is_some());
    let source_after: Vec<i64> = MOVED_TABLES
        .iter()
        .map(|table| rows_in(tmp.path(), &household, table))
        .collect();
    let target_after: Vec<i64> = MOVED_TABLES
        .iter()
        .map(|table| rows_in(tmp.path(), &business, table))
        .collect();
    // Card data stays; the checking rows moved one for one.
    for (index, table) in MOVED_TABLES.iter().enumerate() {
        assert_eq!(
            source_after[index] + target_after[index],
            source_before[index],
            "{table}"
        );
        assert!(target_after[index] > 0, "{table}");
    }
    assert_eq!(rows_in(tmp.path(), &business, "observations"), 2);
    // The source keeps its (now empty) commits; the target re-seals them.
    assert_eq!(rows_in(tmp.path(), &household, "commits"), source_commits);
    assert_eq!(
        rows_in(tmp.path(), &business, "commits"),
        target_commits + 1
    );
    doctor_clean(tmp.path(), &household);
    doctor_clean(tmp.path(), &business);

    // Mapping repointed, everything else in the file kept, mode kept.
    let config_after = fs::read_to_string(&config).expect("config");
    let rows = load_config(&config).expect("parse").account;
    let row = rows.iter().find(|row| row.key == "1234").expect("row");
    assert_eq!(row.entity.as_deref(), Some(business.as_str()));
    assert_eq!(row.financial_account_id, checking);
    let card = rows.iter().find(|row| row.key == "5588").expect("card");
    assert_eq!(card.entity.as_deref(), Some(household.as_str()));
    assert_eq!(
        config_after.replace(
            &format!("entity = \"{business}\""),
            &format!("entity = \"{household}\"")
        ),
        config_before
    );
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&config).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
    }

    // Re-importing the same file dedupes in the target and leaves the source alone.
    let again = upload(&app, "", &[("october.json", &fixture("october.json"))]);
    let html = again.body_text();
    assert_eq!(again.status, 200, "{html}");
    assert!(
        html.contains("Acme LLC") && html.contains("skipped"),
        "{html}"
    );
    assert_eq!(rows_in(tmp.path(), &business, "observations"), 2);
    assert_eq!(rows_in(tmp.path(), &business, "statements"), 1);
    assert_eq!(
        rows_in(tmp.path(), &household, "observations"),
        source_after[3]
    );

    // And it can move back.
    let back = move_to(&app, &business, &checking, &household);
    assert_eq!(back.status, 200, "{}", back.body_text());
    assert_eq!(rows_in(tmp.path(), &business, "observations"), 0);
    assert_eq!(
        rows_in(tmp.path(), &household, "observations"),
        source_before[3]
    );
    doctor_clean(tmp.path(), &household);
    doctor_clean(tmp.path(), &business);
}

fn assert_refused_unchanged(tmp: &Tmp, app: &App, from: &str, id: &str, to: &str, reason: &str) {
    let config = tmp.path().join("accounts.toml");
    let config_before = fs::read_to_string(&config).unwrap_or_default();
    let before: Vec<i64> = MOVED_TABLES
        .iter()
        .chain(["commits"].iter())
        .flat_map(|table| {
            [
                rows_in(tmp.path(), from, table),
                rows_in(tmp.path(), to, table),
            ]
        })
        .collect();
    let response = move_to(app, from, id, to);
    let html = response.body_text();
    assert_eq!(response.status, 400, "{html}");
    assert!(html.contains("Move refused, nothing was changed"), "{html}");
    assert!(html.contains(reason), "{html}");
    let after: Vec<i64> = MOVED_TABLES
        .iter()
        .chain(["commits"].iter())
        .flat_map(|table| {
            [
                rows_in(tmp.path(), from, table),
                rows_in(tmp.path(), to, table),
            ]
        })
        .collect();
    assert_eq!(before, after);
    assert_eq!(
        fs::read_to_string(&config).unwrap_or_default(),
        config_before
    );
}

#[test]
fn a_move_is_refused_when_data_reaches_another_account() {
    use accounting_kernel::v2::{NewEvent, NewPosting, Side};
    let tmp = Tmp::new("move-blocked");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    map(
        &app,
        &household,
        "Example Checking",
        "checking",
        "deposit",
        "1234",
    );
    map(
        &app,
        &household,
        "Example Savings",
        "savings",
        "deposit",
        "4321",
    );
    let checking = account_id(tmp.path(), &household, "Example Checking").expect("id");
    let savings = account_id(tmp.path(), &household, "Example Savings").expect("id");

    // A synthetic transfer posting between the two accounts.
    {
        let (_, mut kernel) = Registry::open(tmp.path())
            .expect("registry")
            .open_checked(&household)
            .expect("open");
        let from = kernel
            .ledger_accounts_for_financial_account(&checking)
            .expect("ledger")[0]
            .id
            .clone();
        let to = kernel
            .ledger_accounts_for_financial_account(&savings)
            .expect("ledger")[0]
            .id
            .clone();
        let revision = kernel.revision().expect("revision");
        let mut tx = kernel.begin_transaction(Some(revision)).expect("tx");
        tx.register_recipe("test.transfer", "1").expect("recipe");
        let posting = |id: &str, side| NewPosting {
            id: None,
            ledger_account_id: id.to_string(),
            currency: "USD".to_string(),
            side,
            amount_minor: 100,
            party_id: None,
        };
        tx.append_event(NewEvent {
            id: None,
            recipe_id: "test.transfer".to_string(),
            recipe_version: "1".to_string(),
            effective_date: "2026-10-05".to_string(),
            description: String::new(),
            postings: vec![posting(&to, Side::Debit), posting(&from, Side::Credit)],
            recipe_instance_id: None,
            counterpart_entity_id: None,
            expectations: Vec::new(),
        })
        .expect("event");
        tx.commit().expect("commit");
    }
    assert_refused_unchanged(
        &tmp,
        &app,
        &household,
        &checking,
        &business,
        "linked to another account, “Example Savings”",
    );
    assert!(account_id(tmp.path(), &household, "Example Checking").is_some());
    assert_eq!(account_id(tmp.path(), &business, "Example Checking"), None);
}

#[test]
fn a_move_is_refused_when_one_import_commit_holds_two_accounts() {
    // The single-entity import path seals every section of a file in one
    // commit, so that commit cannot be split between entities.
    let tmp = Tmp::new("move-shared-commit");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    map(
        &app,
        &household,
        "Example Checking",
        "checking",
        "deposit",
        "1234",
    );
    map(
        &app,
        &household,
        "Example Card",
        "credit_card",
        "card",
        "5588",
    );
    let checking = account_id(tmp.path(), &household, "Example Checking").expect("id");
    {
        let config = load_config(&tmp.path().join("accounts.toml")).expect("config");
        let (_, mut kernel) = Registry::open(tmp.path())
            .expect("registry")
            .open_checked(&household)
            .expect("open");
        let inbox = tmp.path().join("inbox");
        fs::create_dir_all(&inbox).expect("inbox");
        let path = inbox.join("multi-account.json");
        fs::write(&path, fixture("multi-account.json")).expect("write");
        statement_adapter::import_statement_files(
            &mut kernel,
            &config,
            Some(&household),
            tmp.path(),
            &[path],
            None,
        )
        .expect("import");
    }
    assert!(observations(tmp.path(), &household) > 0);
    assert_refused_unchanged(&tmp, &app, &household, &checking, &business, "Example Card");
}

#[test]
fn a_move_is_refused_when_the_target_has_the_same_account() {
    let tmp = Tmp::new("move-identity");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    map(
        &app,
        &household,
        "Example Checking",
        "checking",
        "deposit",
        "1234",
    );
    let checking = account_id(tmp.path(), &household, "Example Checking").expect("id");
    let created = post_form(
        &app,
        &format!("/e/{business}/accounts"),
        &[("name", "Example checking"), ("kind", "checking")],
    );
    assert_eq!(created.status, 303);
    assert_refused_unchanged(
        &tmp,
        &app,
        &household,
        &checking,
        &business,
        "Acme LLC already has a checking account “Example checking”",
    );
    // Moving to the same entity, or an unknown account, changes nothing.
    assert_eq!(move_to(&app, &household, &checking, &household).status, 400);
    assert_eq!(
        move_to(&app, &household, "01M8M07KSMJXR9M4MB33Y9V39Z", &business).status,
        400
    );
}

#[test]
fn a_cross_site_move_is_refused() {
    let tmp = Tmp::new("move-csrf");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    map(
        &app,
        &household,
        "Example Checking",
        "checking",
        "deposit",
        "1234",
    );
    let checking = account_id(tmp.path(), &household, "Example Checking").expect("id");
    for (origin, site) in [
        (Some("http://evil.example"), Some("cross-site")),
        (Some("null"), None),
        (None, Some("cross-site")),
        (Some("http://127.0.0.1:8080"), Some("same-site")),
    ] {
        let mut req = request(
            "POST",
            &format!("/e/{household}/accounts/{checking}/move"),
            Some("application/x-www-form-urlencoded"),
            format!("target={business}").into_bytes(),
        );
        req.headers.retain(|(key, _)| key != "Origin");
        if let Some(origin) = origin {
            req.headers.push(("Origin".to_string(), origin.to_string()));
        }
        if let Some(site) = site {
            req.headers
                .push(("Sec-Fetch-Site".to_string(), site.to_string()));
        }
        let response = app.handle(&req);
        assert_eq!(response.status, 403);
        assert_eq!(response.body_text(), "cross-site request refused");
    }
    assert!(account_id(tmp.path(), &household, "Example Checking").is_some());
    assert_eq!(account_id(tmp.path(), &business, "Example Checking"), None);
}

// ----- owner decisions 2026-11-29: black box cash only; pass-through -----

#[test]
fn the_form_offers_no_brokerage_black_box_and_labels_fixed_assets() {
    let tmp = Tmp::new("labels");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let html = get(&app, &format!("/e/{slug}/accounts")).body_text();
    assert!(html.contains("Black box is for cash only"), "{html}");
    assert!(html.contains("Real estate (fixed asset)"));
    assert!(!html.contains("brokerage and cash"));
    assert!(!html.to_lowercase().contains("paypal"));
    let refused = post_form(
        &app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", "Example Brokerage"),
            ("kind", "brokerage"),
            ("tracking_mode", "black_box"),
        ],
    );
    assert_eq!(refused.status, 400);
    assert!(refused
        .body_text()
        .contains("black box is for cash accounts only"));
}

#[test]
fn existing_rows_from_earlier_rules_are_shown_and_not_rewritten() {
    let tmp = Tmp::new("legacy-black-box");
    let app = app(tmp.path());
    let household = create_entity(&app, "Example Household");
    let business = create_entity(&app, "Acme LLC");
    // A row the earlier rule allowed (written before the storage trigger).
    {
        let conn = rusqlite::Connection::open(tmp.path().join(format!("db/{household}.sqlite")))
            .expect("open");
        let trigger: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'financial_accounts_black_box_cash'",
                [],
                |row| row.get(0),
            )
            .expect("trigger");
        let kind_trigger: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'ledger_accounts_financial_kind'",
                [],
                |row| row.get(0),
            )
            .expect("kind trigger");
        conn.execute_batch(&format!(
            "BEGIN;
             DROP TRIGGER financial_accounts_black_box_cash;
             INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at)
               VALUES('01J0000000000000000000FBR1','Example Brokerage','brokerage','USD','black_box','2026-01-02T03:04:05Z');
             {trigger};
             DROP TRIGGER ledger_accounts_financial_kind;
             INSERT INTO financial_accounts(id,name,kind,currency,tracking_mode,created_at)
               VALUES('01J0000000000000000000FGC1','Example Gift Card','gift_card','USD','transparent','2026-01-02T03:04:05Z');
             INSERT INTO ledger_accounts(id,financial_account_id,account_type,kind,name,created_at)
               VALUES('01J0000000000000000000GGC1','01J0000000000000000000FGC1','asset','cash','Example Gift Card','2026-01-02T03:04:05Z');
             {kind_trigger};
             COMMIT;"
        ))
        .expect("legacy row");
    }
    let page = get(&app, &format!("/e/{household}/accounts"));
    assert_eq!(page.status, 200);
    let html = page.body_text();
    assert!(html.contains("Example Brokerage"), "{html}");
    assert!(
        html.contains("now for cash only; kept as created"),
        "{html}"
    );
    let moved = move_to(&app, &household, "01J0000000000000000000FBR1", &business);
    assert_eq!(moved.status, 400);
    assert!(moved.body_text().contains("created under an earlier rule"));
    // A gift card backed by cash under the earlier rule is flagged, not rewritten.
    assert!(
        html.contains("ledger kind cash was chosen under the earlier rule; new gift_card accounts get other_asset"),
        "{html}"
    );
    let moved = move_to(&app, &household, "01J0000000000000000000FGC1", &business);
    assert_eq!(moved.status, 400);
    assert_eq!(rows_in(tmp.path(), &household, "financial_accounts"), 2);
    let conn = rusqlite::Connection::open(tmp.path().join(format!("db/{household}.sqlite")))
        .expect("open");
    let kind: String = conn
        .query_row(
            "SELECT kind FROM ledger_accounts WHERE id = '01J0000000000000000000GGC1'",
            [],
            |row| row.get(0),
        )
        .expect("kind");
    assert_eq!(kind, "cash");
    assert_eq!(rows_in(tmp.path(), &business, "financial_accounts"), 0);
}

#[test]
fn a_pass_through_section_is_not_offered_as_an_account() {
    let tmp = Tmp::new("pass-through");
    let app = app(tmp.path());
    create_entity(&app, "Example Household");
    let response = upload(
        &app,
        "",
        &[("passthrough.json", &fixture("passthrough.json"))],
    );
    assert_eq!(response.status, 200);
    let html = response.body_text();
    assert!(
        html.contains("pass-through service, not an account"),
        "{html}"
    );
    assert!(html.contains("keeps no balance"), "{html}");
    assert!(!html.contains("Create, map and retry"), "{html}");
    assert!(!html.contains("Map and retry"), "{html}");
    // A section with balances in the same flow still gets the offer.
    let other = upload(&app, "", &[("unmapped.json", &fixture("unmapped.json"))]);
    assert!(other.body_text().contains("Create, map and retry"));
}

#[test]
fn the_older_ledger_file_is_noticed_without_being_opened() {
    let tmp = Tmp::new("legacy-ledger");
    let app = app(tmp.path());
    let notice = "db/ledger.sqlite is from an older version, is unused, and is safe to delete";
    // Absent: no notice on the entities page or home.
    assert!(!get(&app, "/entities/new").body_text().contains(notice));
    create_entity(&app, "Example Household");
    assert!(!get(&app, "/").body_text().contains(notice));
    // Present: shown on both. The bytes are not SQLite, so any attempt to
    // open it as a database would fail; it is left byte for byte.
    let legacy = tmp.path().join("db/ledger.sqlite");
    std::fs::write(&legacy, b"not a database").expect("write");
    let home = get(&app, "/");
    assert_eq!(home.status, 200);
    assert!(home.body_text().contains(notice), "{}", home.body_text());
    let entities = get(&app, "/entities/new");
    assert_eq!(entities.status, 200);
    assert!(entities.body_text().contains(notice));
    assert_eq!(std::fs::read(&legacy).expect("read"), b"not a database");
    std::fs::remove_file(&legacy).expect("remove");
    assert!(!get(&app, "/").body_text().contains(notice));
}

#[test]
fn no_entity_can_take_the_older_ledger_file_name() {
    let tmp = Tmp::new("ledger-slug");
    let app = app(tmp.path());
    create_entity(&app, "Example Household");
    for name in ["Ledger", "  LEDGER ", "ledger!"] {
        let response = post_form(&app, "/entities", &[("name", name)]);
        assert_eq!(response.status, 400, "{name}");
        assert!(
            response
                .body_text()
                .contains("the short name ledger is reserved"),
            "{}",
            response.body_text()
        );
        assert!(!tmp.path().join("db/ledger.sqlite").exists());
    }
    // Same with the older file present: it is refused and left alone.
    std::fs::write(tmp.path().join("db/ledger.sqlite"), b"older").expect("write");
    let response = post_form(&app, "/entities", &[("name", "Ledger")]);
    assert_eq!(response.status, 400);
    assert!(response.body_text().contains("reserved"));
    assert_eq!(
        std::fs::read(tmp.path().join("db/ledger.sqlite")).expect("read"),
        b"older"
    );
    // A name that only starts with it is fine.
    let slug = create_entity(&app, "Ledger Books");
    assert_eq!(slug, "ledger-books");
    assert_eq!(entity_count(tmp.path()), 2);
}

#[test]
fn an_uploaded_paystub_is_stored_without_an_account_mapping() {
    let tmp = Tmp::new("paystub");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let pdf = fs::read(fixtures().join("../paystubs/synthetic-paystub.pdf")).unwrap();
    let html = upload(&app, &slug, &[("june-paystub.pdf", &pdf)]).body_text();
    assert!(html.contains("<h2>Paystubs</h2>"), "{html}");
    assert!(html.contains("2024-06-28"), "{html}");
    assert!(html.contains("2024-06-14"), "{html}");
    assert!(html.contains(">imported<"), "{html}");
    assert!(html.contains("recipe-ready"), "{html}");
    assert!(html.contains("5555.00"), "{html}");
    assert!(
        !html.contains("Account sections"),
        "no statement table: {html}"
    );
    assert!(!html.contains("column=account"), "no mapping asked: {html}");
    assert!(tmp.path().join("paystubs.sqlite").is_file());
    // Uploading it again stores nothing new.
    let again = upload(&app, &slug, &[("june-paystub.pdf", &pdf)]).body_text();
    assert!(again.contains(">already_imported<"), "{again}");
}

// ----- read-only imported transactions ------------------------------------

fn hash_of(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

struct Row<'a> {
    account: &'a str,
    external_id: &'a str,
    occurred: &'a str,
    posted: Option<&'a str>,
    direction: &'a str,
    amount_minor: i64,
    description: &'a str,
    n: u8,
}

fn observation(row: Row<'_>) -> ObservationInput {
    ObservationInput {
        id: None,
        external_id: row.external_id.to_string(),
        financial_account_id: row.account.to_string(),
        cross_check_account_id: None,
        occurred_date: row.occurred.to_string(),
        posted_date: row.posted.map(str::to_string),
        direction: row.direction.to_string(),
        amount_minor: row.amount_minor,
        currency: "USD".to_string(),
        description: row.description.to_string(),
        row_hash: hash_of(row.n),
        payload_json: r#"{"source":"synthetic"}"#.to_string(),
        corroborates_id: None,
    }
}

/// Two accounts and a mix of statement and Monarch rows, including one
/// revision and one void. Returns the checking and card account ids.
fn seed_transactions(dir: &Path, slug: &str) -> (String, String) {
    let (_, mut kernel) = Registry::open(dir)
        .expect("registry")
        .open_checked(slug)
        .expect("open");
    let accounts = kernel.list_financial_accounts().expect("accounts");
    let checking = accounts
        .iter()
        .find(|account| account.last4.as_deref() == Some("4321"))
        .expect("checking")
        .id
        .clone();
    let card = accounts
        .iter()
        .find(|account| account.last4.as_deref() == Some("5555"))
        .expect("card")
        .id
        .clone();
    let revision = kernel.revision().expect("revision");
    let mut tx = kernel.begin_transaction(Some(revision)).expect("begin");
    let statements = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: "Statements".to_string(),
        })
        .expect("statements feed");
    let monarch = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "monarch_csv".to_string(),
            name: "Monarch".to_string(),
        })
        .expect("monarch feed");
    let imported = tx
        .import_observations(ImportBatch {
            feed_id: statements.clone(),
            importer_id: "ya-serve-test".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows: vec![
                observation(Row {
                    account: &checking,
                    external_id: "grocer-oct",
                    occurred: "2025-10-09",
                    posted: Some("2025-10-10"),
                    direction: "outflow",
                    amount_minor: 1_234,
                    description: "Example Grocer",
                    n: 1,
                }),
                observation(Row {
                    account: &checking,
                    external_id: "hostile-jul",
                    occurred: "2025-07-02",
                    posted: None,
                    direction: "outflow",
                    amount_minor: 999,
                    description: "<script>alert(1)</script>Acme & Co",
                    n: 2,
                }),
                observation(Row {
                    account: &checking,
                    external_id: "utility-may",
                    occurred: "2025-05-15",
                    posted: Some("2025-05-16"),
                    direction: "outflow",
                    amount_minor: 4_000,
                    description: "Example Utility",
                    n: 3,
                }),
                observation(Row {
                    account: &card,
                    external_id: "duplicate-jun",
                    occurred: "2025-06-20",
                    posted: None,
                    direction: "outflow",
                    amount_minor: 1_500,
                    description: "Example Duplicate",
                    n: 4,
                }),
            ],
        })
        .expect("import statements");
    let void_id = imported.observation_ids[3].clone();
    tx.import_observations(ImportBatch {
        feed_id: monarch,
        importer_id: "ya-serve-test".to_string(),
        importer_version: "1".to_string(),
        document_id: None,
        rows: vec![observation(Row {
            account: &card,
            external_id: "payroll-jun",
            occurred: "2025-06-14",
            posted: Some("2025-06-14"),
            direction: "inflow",
            amount_minor: 8_750,
            description: "Example Payroll",
            n: 5,
        })],
    })
    .expect("import monarch");
    tx.commit().expect("commit first import");
    // A later pull of the utility row changes the amount; the first snapshot stays.
    let revision = kernel.revision().expect("revision");
    let mut tx = kernel
        .begin_transaction(Some(revision))
        .expect("begin revise");
    tx.import_observations(ImportBatch {
        feed_id: statements,
        importer_id: "ya-serve-test".to_string(),
        importer_version: "1".to_string(),
        document_id: None,
        rows: vec![observation(Row {
            account: &checking,
            external_id: "utility-may",
            occurred: "2025-05-15",
            posted: Some("2025-05-16"),
            direction: "outflow",
            amount_minor: 4_500,
            description: "Example Utility",
            n: 13,
        })],
    })
    .expect("revise");
    tx.void_observation(&void_id, "duplicate").expect("void");
    tx.commit().expect("commit");
    (checking, card)
}

fn setup_transaction_books() -> (Tmp, App, String, String, String) {
    let tmp = Tmp::new("txns");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    for (name, kind, last4) in [
        ("Example Checking", "checking", "4321"),
        ("Example Card", "credit_card", "5555"),
    ] {
        let created = post_form(
            &app,
            &format!("/e/{slug}/accounts"),
            &[("name", name), ("kind", kind), ("last4", last4)],
        );
        assert_eq!(created.status, 303, "{}", created.body_text());
    }
    let (checking, card) = seed_transactions(tmp.path(), &slug);
    (tmp, app, slug, checking, card)
}

#[test]
fn the_transactions_page_filters_by_account_and_month_and_shows_sources_and_state() {
    let (_tmp, app, slug, checking, card) = setup_transaction_books();

    let accounts = get(&app, &format!("/e/{slug}/accounts")).body_text();
    assert!(
        accounts.contains(&format!("/e/{slug}/transactions?account={checking}")),
        "{accounts}"
    );
    assert!(
        accounts.contains(&format!("/e/{slug}/transactions?account={card}")),
        "{accounts}"
    );
    assert!(accounts.contains("Imported transactions"), "{accounts}");

    let all = get(&app, &format!("/e/{slug}/transactions"));
    assert_eq!(all.status, 200);
    let html = all.body_text();
    assert!(html.contains("Imported transactions"), "{html}");
    assert!(html.contains("Example Grocer"), "{html}");
    assert!(html.contains("12.34"), "{html}");
    assert!(html.contains("2025-10-09"), "{html}");
    assert!(html.contains("2025-10-10"), "{html}");
    assert!(html.contains("Example Checking (…4321)"), "{html}");
    assert!(html.contains(">statement<"), "{html}");
    assert!(html.contains("Example Payroll"), "{html}");
    assert!(html.contains("87.50"), "{html}");
    assert!(html.contains(">Monarch<"), "{html}");
    assert!(html.contains("Example Card (…5555)"), "{html}");
    assert!(html.contains("45.00"), "{html}");
    assert!(!html.contains("40.00"), "{html}");
    assert!(html.contains("Revised"), "{html}");
    assert!(html.contains("current of 2 snapshots"), "{html}");
    assert!(html.contains("Voided"), "{html}");
    assert!(html.contains("duplicate"), "{html}");
    assert!(html.contains("Current"), "{html}");
    for (month, count) in [
        ("2025-10", 1),
        ("2025-07", 1),
        ("2025-06", 2),
        ("2025-05", 1),
    ] {
        assert!(
            html.contains(&format!("{month} ({count})")),
            "missing {month} ({count}) in {html}"
        );
        assert!(
            html.contains(&format!("/e/{slug}/transactions?month={month}")),
            "{month} link: {html}"
        );
    }
    assert!(html.contains("Showing 1–5 of 5."), "{html}");
    assert!(
        html.contains("Worklist: 4 unreviewed, 0 interpreted, 0 reconciled."),
        "{html}"
    );
    assert!(html.contains(&format!("/e/{slug}/worklist")), "{html}");
    assert!(
        html.contains("&lt;script&gt;alert(1)&lt;/script&gt;Acme &amp; Co"),
        "{html}"
    );
    assert!(!html.contains("<script>alert(1)</script>"), "{html}");

    let checking_page =
        get(&app, &format!("/e/{slug}/transactions?account={checking}")).body_text();
    assert!(checking_page.contains("Example Grocer"), "{checking_page}");
    assert!(checking_page.contains("Example Utility"), "{checking_page}");
    assert!(
        !checking_page.contains("Example Payroll"),
        "{checking_page}"
    );
    assert!(
        !checking_page.contains("Example Duplicate"),
        "{checking_page}"
    );
    assert!(checking_page.contains("2025-10 (1)"), "{checking_page}");
    assert!(checking_page.contains("2025-05 (1)"), "{checking_page}");
    assert!(
        !checking_page.contains("2025-06 ("),
        "checking has no June rows: {checking_page}"
    );

    let june = get(&app, &format!("/e/{slug}/transactions?month=2025-06")).body_text();
    assert!(june.contains("Example Payroll"), "{june}");
    assert!(june.contains("Example Duplicate"), "{june}");
    assert!(!june.contains("Example Grocer"), "{june}");
    assert!(june.contains("Showing 1–2 of 2."), "{june}");
    assert!(june.contains("2025-10 (1)"), "{june}");

    let both = get(
        &app,
        &format!("/e/{slug}/transactions?account={card}&month=2025-06"),
    )
    .body_text();
    assert!(both.contains("Example Payroll"), "{both}");
    assert!(both.contains("Example Duplicate"), "{both}");
    assert!(!both.contains("Example Grocer"), "{both}");
    assert!(both.contains("class=\"on\""), "{both}");

    let post = app.handle(&request(
        "POST",
        &format!("/e/{slug}/transactions"),
        Some("application/x-www-form-urlencoded"),
        Vec::new(),
    ));
    assert_eq!(post.status, 404, "{}", post.body_text());
    let mut bad = request("GET", &format!("/e/{slug}/transactions"), None, Vec::new());
    bad.headers[0].1 = "evil.example:5170".to_string();
    assert_eq!(app.handle(&bad).status, 403);
    let mut missing = request("GET", &format!("/e/{slug}/transactions"), None, Vec::new());
    missing.headers.clear();
    assert_eq!(app.handle(&missing).status, 403);
}

#[test]
fn the_transactions_page_does_not_log_descriptions_or_amounts() {
    let (tmp, _, slug, _, _) = setup_transaction_books();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ya"))
        .args(["serve", "--port", "0"])
        .env("YA_DATA_DIR", tmp.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ya serve");
    let mut stdout = child.stdout.take().expect("stdout");
    let started = std::time::Instant::now();
    let mut buf = Vec::new();
    let port = loop {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "ya serve did not print its port"
        );
        let mut chunk = [0u8; 256];
        let n = stdout.read(&mut chunk).expect("read");
        if n == 0 {
            let _ = child.kill();
            panic!("ya serve stdout closed before a port was printed");
        }
        buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buf);
        if let Some(rest) = text.split("http://127.0.0.1:").nth(1) {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                break digits.parse::<u16>().expect("port");
            }
        }
    };
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    write!(
        stream,
        "GET /e/{slug}/transactions HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
    .expect("write");
    let mut reply = String::new();
    stream.read_to_string(&mut reply).expect("read");
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
    assert!(reply.contains("Example Grocer"), "{reply}");
    let _ = child.kill();
    let output = child.wait_with_output().expect("wait");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    for secret in [
        "Example Grocer",
        "Example Payroll",
        "Example Utility",
        "Example Duplicate",
        "alert(1)",
        "12.34",
        "87.50",
        "45.00",
        "15.00",
        "40.00",
        "9.99",
    ] {
        assert!(
            !stderr.contains(secret),
            "description or amount on stderr: {stderr}"
        );
        if let Some(listen) = stdout.lines().find(|line| line.contains("ya serve: open")) {
            assert!(
                !listen.contains(secret),
                "amount on the listen line: {stdout}"
            );
        }
    }
}

fn upload_csv(app: &App, name: &str, csv: &str) -> Response {
    upload_csv_with(app, name, csv, &[])
}

/// Like `upload_csv`, with extra plain form fields before the file.
fn upload_csv_with(app: &App, name: &str, csv: &str, fields: &[(&str, &str)]) -> Response {
    let mut body = Vec::new();
    for (field, value) in fields {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/csv\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(csv.as_bytes());
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    app.handle(&request(
        "POST",
        "/hints",
        Some(&format!("multipart/form-data; boundary={BOUNDARY}")),
        body,
    ))
}

#[test]
fn a_filtered_monarch_upload_voids_nothing_and_a_complete_snapshot_is_opt_in() {
    let tmp = Tmp::new("hints-snapshot");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let created = post_form(
        &app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", "Pebble Checking"),
            ("kind", "checking"),
            ("last4", "2210"),
        ],
    );
    assert_eq!(created.status, 303, "{}", created.body_text());
    let (_, kernel) = Registry::open(tmp.path())
        .expect("registry")
        .open_checked(&slug)
        .expect("open");
    let account = kernel.list_financial_accounts().expect("accounts")[0]
        .id
        .clone();
    drop(kernel);
    let mapped = post_form(
        &app,
        &format!("/e/{slug}/hint-mappings"),
        &[
            ("role", "last4"),
            ("financial_account_id", &account),
            ("name", ""),
        ],
    );
    assert_eq!(mapped.status, 303, "{}", mapped.body_text());

    let header = "Date,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id";
    let early = "2025-10-01,Early Shop (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-1.00,e-household,Casey Sample,Reviewed,2025-10-01 09:00:00,Rowan Checker,false,hintearly";
    let mid = "2025-10-15,Middle Shop (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-2.00,e-household,Casey Sample,Reviewed,2025-10-15 09:00:00,Rowan Checker,false,hintmid";
    let late = "2025-10-31,Late Shop (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-3.00,e-household,Casey Sample,Reviewed,2025-10-31 09:00:00,Rowan Checker,false,hintlate";
    let original = format!("# synthetic\n{header}\n{early}\n{mid}\n{late}\n");
    let filtered = format!("# synthetic\n{header}\n{early}\n{late}\n");

    let first = upload_csv(&app, "all.csv", &original).body_text();
    assert!(
        first.contains("Imported 3 new, 0 revised, 0 unchanged, 0 voided."),
        "{first}"
    );
    // An ordinary filtered upload voids nothing.
    let narrowed = upload_csv(&app, "filtered.csv", &filtered).body_text();
    assert!(
        narrowed.contains("Imported 0 new, 0 revised, 2 unchanged, 0 voided."),
        "{narrowed}"
    );
    let restored = upload_csv(&app, "all.csv", &original).body_text();
    assert!(
        restored.contains("Imported 0 new, 0 revised, 3 unchanged, 0 voided."),
        "{restored}"
    );
    assert!(!restored.contains("left voided"), "{restored}");
    let page = get(&app, &format!("/e/{slug}/transactions")).body_text();
    assert!(page.contains("Middle Shop (fictional)"), "{page}");
    assert!(!page.contains("Voided"), "{page}");

    // The form offers the opt-in as a plain checkbox and a preview button.
    let form = get(&app, "/hints").body_text();
    assert!(form.contains("name=\"complete_snapshot\""), "{form}");
    assert!(form.contains("value=\"preview\""), "{form}");

    // A preview with the box ticked reports the void and writes nothing.
    let preview = upload_csv_with(
        &app,
        "filtered.csv",
        &filtered,
        &[("complete_snapshot", "1"), ("action", "preview")],
    )
    .body_text();
    assert!(preview.contains("would void 1 stored rows"), "{preview}");
    assert!(!preview.contains("Middle Shop"), "{preview}");
    let plain_preview =
        upload_csv_with(&app, "filtered.csv", &filtered, &[("action", "preview")]).body_text();
    assert!(
        plain_preview.contains("An ordinary import voids nothing."),
        "{plain_preview}"
    );
    let unchanged = get(&app, &format!("/e/{slug}/transactions")).body_text();
    assert!(!unchanged.contains("Voided"), "{unchanged}");

    // Only the explicit opt-in voids.
    let snapshot = upload_csv_with(
        &app,
        "filtered.csv",
        &filtered,
        &[("complete_snapshot", "1")],
    )
    .body_text();
    assert!(
        snapshot.contains("Imported 0 new, 0 revised, 2 unchanged, 1 voided."),
        "{snapshot}"
    );
    let voided = get(&app, &format!("/e/{slug}/transactions")).body_text();
    assert!(voided.contains("Voided"), "{voided}");

    // Uploading the full file again does not error and says the row stays voided.
    let again = upload_csv(&app, "all.csv", &original);
    assert_eq!(again.status, 200, "{}", again.body_text());
    let again_html = again.body_text();
    assert!(
        again_html.contains(
            "Imported 0 new, 0 revised, 3 unchanged, 0 voided. 1 already voided and left voided."
        ),
        "{again_html}"
    );
    for secret in ["Middle Shop", "Early Shop", "2.00"] {
        assert!(
            !again_html.contains(secret),
            "{secret} leaked: {again_html}"
        );
    }
}

#[test]
fn monarch_hint_csv_imports_adds_nothing_on_reimport_and_stays_off_the_worklist() {
    let tmp = Tmp::new("hints");
    let app = app(tmp.path());
    let slug = create_entity(&app, "Example Household");
    let created = post_form(
        &app,
        &format!("/e/{slug}/accounts"),
        &[
            ("name", "Pebble Checking"),
            ("kind", "checking"),
            ("last4", "2210"),
        ],
    );
    assert_eq!(created.status, 303, "{}", created.body_text());
    let (_, kernel) = Registry::open(tmp.path())
        .expect("registry")
        .open_checked(&slug)
        .expect("open");
    let account = kernel.list_financial_accounts().expect("accounts")[0]
        .id
        .clone();
    drop(kernel);

    let unmapped = "\
# synthetic
Date,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id
2025-10-04,Secret Merchant,Groceries,Other Checking (...9999),ACH MEMO,,-1.11,e-household,Casey Sample,Reviewed,2025-10-04 09:00:00,Rowan Checker,false,hintmiss
";
    let refused = upload_csv(&app, "miss.csv", unmapped);
    assert_eq!(refused.status, 400, "{}", refused.body_text());
    let refused_html = refused.body_text();
    assert!(refused_html.contains("column=Account"), "{refused_html}");
    assert!(!refused_html.contains("Secret Merchant"), "{refused_html}");
    assert!(!refused_html.contains("1.11"), "{refused_html}");
    assert!(!refused_html.contains("9999"), "{refused_html}");

    let mapped = post_form(
        &app,
        &format!("/e/{slug}/hint-mappings"),
        &[
            ("role", "last4"),
            ("financial_account_id", &account),
            ("name", ""),
        ],
    );
    assert_eq!(mapped.status, 303, "{}", mapped.body_text());
    let payroll = post_form(
        &app,
        &format!("/e/{slug}/hint-mappings"),
        &[
            ("role", "payroll"),
            ("financial_account_id", ""),
            ("name", "Payroll Tracking"),
        ],
    );
    assert_eq!(payroll.status, 303, "{}", payroll.body_text());

    let csv = "\
# synthetic
Date,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id
2025-10-04,Moth Market (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-64.18,e-household,Casey Sample,Reviewed,2025-10-04 09:00:00,Rowan Checker,false,hintgrocer
2025-10-15,Acme Corp Payroll,ReviewInputs,Payroll Tracking,ACH MEMO,,1000.00,e-household,Casey Sample,Reviewed,2025-10-15 09:00:00,Rowan Checker,false,hintpayroll
";
    let imported = upload_csv(&app, "hints.csv", csv);
    assert_eq!(imported.status, 200, "{}", imported.body_text());
    let html = imported.body_text();
    assert!(
        html.contains("Imported 2 new, 0 revised, 0 unchanged, 0 voided."),
        "{html}"
    );
    assert!(
        html.contains("Worklist: 0 unreviewed, 0 interpreted, 0 reconciled."),
        "{html}"
    );
    for secret in ["Moth Market", "64.18", "1000.00", "Acme Corp Payroll"] {
        assert!(!html.contains(secret), "{secret} leaked: {html}");
    }

    let again = upload_csv(&app, "hints.csv", csv);
    let again_html = again.body_text();
    assert!(
        again_html.contains("Imported 0 new, 0 revised, 2 unchanged, 0 voided."),
        "{again_html}"
    );

    let page = get(&app, &format!("/e/{slug}/transactions")).body_text();
    assert!(page.contains("Moth Market (fictional)"), "{page}");
    assert!(
        page.contains("Worklist: 0 unreviewed, 0 interpreted, 0 reconciled."),
        "{page}"
    );

    let (_, mut kernel) = Registry::open(tmp.path())
        .expect("registry")
        .open_checked(&slug)
        .expect("open");
    let revision = kernel.revision().expect("rev");
    let report = kernel.doctor(Some(revision)).expect("doctor");
    assert_eq!(report.exit_status, 0);
    assert!(report.freeze.is_none());
    let mut tx = kernel.begin_transaction(Some(revision)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: "Statements".to_string(),
        })
        .expect("feed");
    tx.import_observations(ImportBatch {
        feed_id: feed,
        importer_id: "ya-serve-test".to_string(),
        importer_version: "1".to_string(),
        document_id: None,
        rows: vec![observation(Row {
            account: &account,
            external_id: "stmt-fern",
            occurred: "2025-09-15",
            posted: Some("2025-09-15"),
            direction: "outflow",
            amount_minor: 2_000,
            description: "Fern Market",
            n: 9,
        })],
    })
    .expect("statement row");
    tx.commit().expect("commit");
    drop(kernel);

    let after = get(&app, &format!("/e/{slug}/transactions")).body_text();
    assert!(
        after.contains("Worklist: 1 unreviewed, 0 interpreted, 0 reconciled."),
        "{after}"
    );
    assert!(after.contains("Fern Market"), "{after}");
}

#[test]
fn worklist_json_counts_states_and_leaves_out_row_text() {
    let (_tmp, app, slug, _checking, _card) = setup_transaction_books();
    let page = get(&app, &format!("/e/{slug}/worklist"));
    assert_eq!(page.status, 200);
    let html = page.body_text();
    assert!(html.contains("As of: commit"), "{html}");
    assert!(
        html.contains(
            "Observations 5 = Unassigned 0 · Suggested 4 · Interpreted 0 · Reconciled 0 · Voided 1"
        ),
        "{html}"
    );
    assert!(
        html.contains("Interpreted 0 = Draft 0 · Needs answer 0 · Blocked 0 · Ready 0"),
        "{html}"
    );
    assert!(!html.contains("Example Grocer"), "{html}");
    assert!(!html.contains("alert"), "{html}");

    let json = get(&app, &format!("/e/{slug}/worklist.json"));
    assert_eq!(json.status, 200);
    assert_eq!(
        json.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    let body = json.body_text();
    let report: serde_json::Value = serde_json::from_str(&body).expect("json");
    let strip = &report["strip"];
    let population = strip["population"].as_i64().expect("population");
    let lanes = strip["unassigned"].as_i64().unwrap()
        + strip["suggested"].as_i64().unwrap()
        + strip["interpreted"].as_i64().unwrap()
        + strip["reconciled"].as_i64().unwrap()
        + strip["voided"].as_i64().unwrap();
    let subs = strip["draft"].as_i64().unwrap()
        + strip["needs_answer"].as_i64().unwrap()
        + strip["blocked"].as_i64().unwrap()
        + strip["ready"].as_i64().unwrap();
    assert_eq!(lanes, population);
    assert_eq!(subs, strip["interpreted"].as_i64().unwrap());
    assert_eq!(strip["suggested"], 4);
    assert_eq!(strip["voided"], 1);
    assert_eq!(report["groups"]["open_partial_groups"], 0);
    assert_eq!(report["as_of"]["rules_version"], "1");
    assert_eq!(report["rows"].as_array().expect("rows").len(), 5);
    for secret in [
        "Example Grocer",
        "Example Utility",
        "alert",
        "12.34",
        "1234",
        "8750",
    ] {
        assert!(!body.contains(secret), "{secret} in {body}");
    }

    let october = get(&app, &format!("/e/{slug}/worklist.json?month=2025-10"));
    let october: serde_json::Value = serde_json::from_str(&october.body_text()).expect("october");
    assert_eq!(october["strip"]["population"], 1);
    assert_eq!(october["strip"]["suggested"], 1);
    assert_eq!(october["month"], "2025-10");
}
