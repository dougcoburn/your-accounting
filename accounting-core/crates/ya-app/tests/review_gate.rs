//! Slice 9: ya review-gate on the aligned synthetic fixture
//! (fixtures/review/aligned, key.json has "_synthetic": true). CI runs this
//! file through cargo test, so the synthetic key is gated on every PR.
//! Synthetic rows only.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use accounting_kernel::v2::Kernel;
use ya_app::accounts::{create_account, AccountForm};
use ya_app::hints;
use ya_app::http::Request;
use ya_app::review_gate::{
    baseline, collect, evaluate, parse_key, render_text, to_json, GateReport, Status,
};
use ya_app::routing::import_routed;
use ya_app::service::Books;
use ya_app::web::App;

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ya-gate-{name}-{}", std::process::id()));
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

fn key_text() -> String {
    fs::read_to_string(aligned("key.json")).expect("key")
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

/// The household entity, its three accounts mapped for statements and for
/// Monarch hints, the payroll name mapped, then September and October
/// statements and the whole hint CSV imported.
fn setup(dir: &Path) {
    let books = Books::new(dir.to_path_buf());
    let entity = books
        .registry()
        .expect("registry")
        .create_entity("Household")
        .expect("entity");
    assert_eq!(entity.slug, "household");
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
    import_statements(dir, &["september.json", "october.json"]);
    import_hints(dir);
}

fn import_statements(dir: &Path, files: &[&str]) {
    let books = Books::new(dir.to_path_buf());
    let config = books.config().expect("config").expect("accounts.toml");
    let paths: Vec<PathBuf> = files
        .iter()
        .map(|f| aligned(&format!("statements/{f}")))
        .collect();
    let routed = import_routed(dir, &config, Some("household"), &paths, None).expect("import");
    for file in &routed {
        assert!(
            file.error.is_none(),
            "statement import failed: {:?}",
            file.error
        );
        for section in &file.sections {
            assert!(
                matches!(
                    section.status,
                    ya_app::routing::SectionStatus::Imported { .. }
                        | ya_app::routing::SectionStatus::Skipped
                ),
                "section not imported: {:?}",
                section.status
            );
        }
    }
}

fn import_hints(dir: &Path) {
    let csv = fs::read_to_string(aligned("monarch.csv")).expect("csv");
    hints::import_csv(&Books::new(dir.to_path_buf()), &csv, false).expect("hints");
}

fn gate(dir: &Path) -> GateReport {
    let key = parse_key(&key_text()).expect("key");
    let input = collect(&Books::new(dir.to_path_buf()), &key.month).expect("collect");
    evaluate(&key, &input, None, None)
}

const PORT: u16 = 5193;

fn request(method: &str, target: &str, body: &str) -> Request {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut headers = vec![("Host".to_string(), format!("127.0.0.1:{PORT}"))];
    if method == "POST" {
        headers.push((
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ));
        headers.push(("Origin".to_string(), format!("http://127.0.0.1:{PORT}")));
    }
    Request {
        method: method.to_string(),
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body: body.as_bytes().to_vec(),
    }
}

/// Commit every T1/T2 simple group the Commit run selects for October.
fn commit_run(dir: &Path) -> usize {
    let app = App::new(dir, PORT);
    let page = app.handle(&request("GET", "/e/household/review/run?month=2025-10", ""));
    let html = String::from_utf8(page.body).expect("utf8");
    let mut keys = Vec::new();
    for part in html.split("value=\"s.").skip(1) {
        let (key, rest) = part.split_once('"').expect("quote");
        if rest.starts_with(" checked") {
            keys.push(format!("s.{key}"));
        }
    }
    let rev = kernel(dir).revision().expect("rev").to_string();
    let mut body: Vec<String> = keys.iter().map(|k| format!("key={k}")).collect();
    body.push(format!("rev={rev}"));
    body.push("month=2025-10".to_string());
    let done = app.handle(&request(
        "POST",
        "/e/household/review/run/commit",
        &body.join("&"),
    ));
    assert_eq!(done.status, 303);
    keys.len()
}

fn assert_counts_only(output: &str) {
    // Merchants, Monarch ids, row refs, amounts and account digits stay out.
    for needle in [
        "fictional",
        "Acme Corp Payroll",
        "Payroll Tracking",
        "m-oct",
        "m-sep",
        "m-nov",
        "64.18",
        "450.00",
        "4.75",
        "12.00",
        "18.50",
        "47.31",
        "29.19",
        "13.50",
        "90.00",
        "2210",
        "5582",
        "3340",
    ] {
        assert!(!output.contains(needle), "output leaks {needle}");
    }
    let key: serde_json::Value = serde_json::from_str(&key_text()).expect("key json");
    let mut refs = Vec::new();
    for group in key["groups"].as_array().expect("groups") {
        for row in group["rows"].as_array().expect("rows") {
            refs.push(row.as_str().expect("ref").to_string());
        }
    }
    for section in ["rows", "ungrouped"] {
        for row in key[section].as_array().expect(section) {
            refs.push(row["ref"].as_str().expect("ref").to_string());
        }
    }
    assert_eq!(refs.len(), 18);
    for reference in refs {
        assert!(!output.contains(&reference), "output leaks a row ref");
    }
}

#[test]
fn synthetic_key_gates_the_october_import() {
    let tmp = Tmp::new("october");
    setup(&tmp.0);
    let report = gate(&tmp.0);
    assert!(report.synthetic);
    assert_eq!(report.month, "2025-10");

    let g0 = report.gate("G0");
    assert_eq!(g0.status, Status::Fail);
    assert_eq!(
        g0.count("ambiguous"),
        1,
        "g04 is a tie the key does not accept"
    );
    assert_eq!(g0.count("ambiguous_ok"), 1, "g03 is accepted");
    assert_eq!(
        g0.count("expected_unmatched"),
        2,
        "pending and no_statement"
    );
    assert_eq!(g0.count("unmatched_monarch"), 0);
    assert_eq!(g0.count("unmatched_statement"), 0);
    assert_eq!(g0.failures.len(), 1, "{:?}", g0.failures);
    assert!(g0.fails("g04", "ambiguous"));
    // g08: three Monarch rows are one statement line, matched once.
    assert_eq!(g0.count("split_lines"), 1);
    assert_eq!(g0.count("split_rows"), 3);
    assert_eq!(g0.count("split_mismatch"), 0);

    let g1 = report.gate("G1");
    assert_eq!(g1.status, Status::Pass);
    assert_eq!(g1.count("statement_lines"), 11);
    assert_eq!(g1.count("monarch_rows"), 15);
    assert_eq!(g1.count("split_rows"), 3);
    assert_eq!(g1.count("statement_lines.2025-09"), 3);
    assert_eq!(g1.count("monarch_rows.2025-11"), 1);

    let g2 = report.gate("G2");
    assert_eq!(g2.status, Status::Fail);
    for id in ["g01", "g02", "g03", "g05", "g06", "g08"] {
        assert!(g2.fails(id, "not_committed"), "{id}");
    }
    assert!(g2.fails("g04", "correspondence"));
    assert_eq!(g2.count("key_groups"), 7);
    assert_eq!(g2.count("satisfied"), 0);

    let g3 = report.gate("G3");
    assert!(
        g3.fails("g07", "deferred_not_identified"),
        "no reimbursement recipe yet"
    );
    assert_eq!(g3.count("expected_unassigned"), 1);
    assert_eq!(g3.count("unassigned"), 11);

    for id in ["G4", "G5", "G7"] {
        assert_eq!(report.gate(id).status, Status::Pass, "{id}");
    }
    assert_eq!(report.gate("G6").status, Status::Skipped);
    assert_eq!(report.gate("G8").status, Status::Skipped);
    assert_eq!(report.verdict(), "fail");
    assert_counts_only(&render_text(&report));
    assert_counts_only(&to_json(&report).to_string());

    // Committing the card payoff (its September half is in the import window)
    // satisfies g01, and the committed group matches a key group.
    assert_eq!(commit_run(&tmp.0), 1);
    let after = gate(&tmp.0);
    let g2 = after.gate("G2");
    assert!(!g2.fails("g01", "not_committed"));
    assert_eq!(g2.count("satisfied.card_payoff"), 1);
    assert_eq!(g2.count("committed_without_key_group"), 0);
    assert_eq!(after.gate("G3").count("reconciled"), 1);
    assert_eq!(after.gate("G4").status, Status::Pass);
}

#[test]
fn reimport_and_next_month_compare_against_a_baseline() {
    let tmp = Tmp::new("baseline");
    setup(&tmp.0);
    commit_run(&tmp.0);
    let books = Books::new(tmp.0.clone());
    let key = parse_key(&key_text()).expect("key");
    let before = baseline(&key, &collect(&books, &key.month).expect("collect"));

    // G6: the same files and the same CSV again change no count.
    import_statements(&tmp.0, &["september.json", "october.json"]);
    import_hints(&tmp.0);
    let input = collect(&books, &key.month).expect("collect");
    let report = evaluate(&key, &input, Some(&before), None);
    let g6 = report.gate("G6");
    assert_eq!(g6.status, Status::Pass, "{}", render_text(&report));
    assert_eq!(g6.count("changed_counts"), 0);

    // G8: November arrives; October's committed events and the commit log
    // only grew. G6 against the old baseline now reports the new counts.
    import_statements(&tmp.0, &["november.json"]);
    let input = collect(&books, &key.month).expect("collect");
    let report = evaluate(&key, &input, Some(&before), Some(&before));
    let g8 = report.gate("G8");
    assert_eq!(g8.status, Status::Pass, "{}", render_text(&report));
    assert_eq!(g8.count("changed_month_events"), 0);
    assert_eq!(g8.count("rewritten_commit_logs"), 0);
    let g6 = report.gate("G6");
    assert_eq!(g6.status, Status::Fail);
    assert!(g6.fails("live_statement_observations.2025-11", "count_changed"));
    assert_counts_only(&render_text(&report));
}

fn ya(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ya"))
        .env("YA_DATA_DIR", dir)
        .args(args)
        .output()
        .expect("run ya");
    (
        out.status.code().expect("exit code"),
        String::from_utf8(out.stdout).expect("utf8"),
        String::from_utf8(out.stderr).expect("utf8"),
    )
}

#[test]
fn ya_review_gate_cli_prints_counts_only() {
    let tmp = Tmp::new("cli");
    setup(&tmp.0);
    let key = aligned("key.json");
    let key = key.to_str().expect("path");
    let baseline_path = tmp.0.join("gate-baseline.json");
    let baseline_arg = baseline_path.to_str().expect("path");

    let (code, text, err) = ya(
        &tmp.0,
        &["review-gate", "--key", key, "--baseline-out", baseline_arg],
    );
    assert_eq!(code, 1, "{err}");
    assert!(text.contains("G0 correspondence fail"));
    assert!(text.contains("  G0 g04 ambiguous"));
    assert!(text.contains("G1 imported pass"));
    assert!(text.ends_with("verdict=fail\n"));
    assert_counts_only(&text);
    assert_counts_only(&err);
    let saved = fs::read_to_string(&baseline_path).expect("baseline");
    assert!(saved.contains("ya-review-gate-baseline/1"));
    assert_counts_only(&saved);

    let (code, json, _) = ya(
        &tmp.0,
        &[
            "review-gate",
            "--key",
            key,
            "--json",
            "--after-reimport",
            baseline_arg,
            "--after-next-month",
            baseline_arg,
        ],
    );
    assert_eq!(code, 1);
    assert_counts_only(&json);
    let value: serde_json::Value = serde_json::from_str(&json).expect("json");
    assert_eq!(value["schema"], "ya-review-gate/1");
    assert_eq!(value["verdict"], "fail");
    assert_eq!(value["synthetic"], true);
    let gates = value["gates"].as_array().expect("gates");
    assert_eq!(gates.len(), 9);
    assert_eq!(gates[6]["id"], "G6");
    assert_eq!(gates[6]["status"], "pass");
    assert_eq!(gates[8]["status"], "pass");

    let (code, _, err) = ya(&tmp.0, &["review-gate"]);
    assert_eq!(code, 1);
    assert!(err.starts_with("usage:"));
    let bad = tmp.0.join("bad-key.json");
    fs::write(
        &bad,
        key_text().replace("ya-review-key/1", "ya-review-key/2"),
    )
    .expect("write");
    let (code, _, err) = ya(
        &tmp.0,
        &["review-gate", "--key", bad.to_str().expect("path")],
    );
    assert_eq!(code, 1);
    assert_eq!(err.trim(), "column=key: schema must be ya-review-key/1");
}
