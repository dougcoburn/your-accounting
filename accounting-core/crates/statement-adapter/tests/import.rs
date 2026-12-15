//! Synthetic statement imports. No real statement text is asserted in errors.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use accounting_kernel::v2::{
    FinancialKind, FixedClock, Kernel, NewEntity, NewFinancialAccount, ObservationImport,
    SequenceIds, TrackingMode,
};
use statement_adapter::{
    extract_statement_files, import_statement_json, import_statement_paths, AccountBinding,
    ImportConfig, ImportRequest,
};

const WHEN: &str = "2026-01-02T03:04:05Z";
const FEED: &str = "01ARZ3NDEKTSV4RRFFQ69GFEED";
const PAYROLL_ID: &str = "55d5e10bdc12c7b70e0b365cea91277e";
const PURCHASE_ID: &str = "cad99505ced7876148d8779ac4ff8128";

struct Tmp {
    dir: PathBuf,
}

impl Tmp {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("ya-stmt-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn open(dir: &Path) -> Kernel {
    let evidence = dir.join("evidence");
    fs::create_dir_all(&evidence).expect("evidence");
    let import = ObservationImport::new(&evidence);
    let mut kernel = Kernel::open_with(
        dir.join("entity.sqlite"),
        Box::new(FixedClock {
            timestamp: WHEN.to_string(),
        }),
        Box::new(SequenceIds::new()),
        "u45",
        vec![import.participant()],
    )
    .expect("open");
    import.register_doctor_checks(&mut kernel);
    kernel
}

struct Book {
    name: &'static str,
    kind: FinancialKind,
    last4: Option<&'static str>,
    currency: &'static str,
}

fn create_accounts(kernel: &mut Kernel, books: &[Book]) -> (i64, Vec<String>) {
    let mut tx = kernel.begin_transaction(Some(0)).expect("begin");
    tx.create_entity(NewEntity {
        id: None,
        party_id: None,
        name: "Household".to_string(),
    })
    .expect("entity");
    let mut ids = Vec::new();
    for book in books {
        ids.push(
            tx.create_financial_account(NewFinancialAccount {
                id: None,
                name: book.name.to_string(),
                kind: book.kind,
                currency: book.currency.to_string(),
                tracking_mode: TrackingMode::Transparent,
                institution: None,
                last4: book.last4.map(str::to_string),
            })
            .expect("account"),
        );
    }
    let seq = tx.commit().expect("commit").seq;
    (seq, ids)
}

struct MapRow {
    bank: &'static str,
    kind: &'static str,
    key: &'static str,
    id: String,
}

fn bindings(rows: &[MapRow]) -> Vec<AccountBinding<'_>> {
    rows.iter()
        .map(|row| AccountBinding {
            bank: row.bank,
            kind: row.kind,
            key: row.key,
            financial_account_id: &row.id,
        })
        .collect()
}

fn fixture(name: &str) -> String {
    fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../../fixtures/statements/{name}")),
    )
    .expect("fixture")
}

fn import(
    kernel: &mut Kernel,
    revision: i64,
    json: &str,
    rows: &[MapRow],
) -> Result<statement_adapter::ImportReport, statement_adapter::ImportError> {
    let bound = bindings(rows);
    import_statement_json(
        kernel,
        &ImportRequest {
            json,
            feed_id: FEED,
            feed_name: "Synthetic statements",
            expected_revision: revision,
            accounts: &bound,
        },
    )
}

fn checking(id: String) -> MapRow {
    MapRow {
        bank: "example",
        kind: "deposit",
        key: "1234",
        id,
    }
}

#[test]
fn fixtures_match_the_vendored_schemas() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let schema_dir = root.join("schema");
    let fixture_dir = root.join("../../../fixtures/statements");
    for entry in fs::read_dir(&fixture_dir).expect("fixtures") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let instance: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("json");
        let version = instance["schema_version"].as_str().expect("version");
        let schema_name = format!("bank-statement-{version}.schema.json");
        let schema: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(schema_dir.join(schema_name)).expect("schema"),
        )
        .expect("schema json");
        if let Err(err) = validate_schema(&schema, &instance) {
            panic!("{} failed schema: {err}", path.display());
        }
    }
}

fn validate_schema(schema: &serde_json::Value, instance: &serde_json::Value) -> Result<(), String> {
    check_node(schema, schema, instance, "$")
}

fn check_node(
    root: &serde_json::Value,
    schema: &serde_json::Value,
    instance: &serde_json::Value,
    path: &str,
) -> Result<(), String> {
    if let Some(reference) = schema.get("$ref").and_then(|value| value.as_str()) {
        let target = resolve_ref(root, reference)?;
        return check_node(root, target, instance, path);
    }
    if let Some(expected) = schema.get("const") {
        if expected != instance {
            return Err(format!("{path} const"));
        }
    }
    if let Some(choices) = schema.get("enum").and_then(|value| value.as_array()) {
        if !choices.iter().any(|choice| choice == instance) {
            return Err(format!("{path} enum"));
        }
    }
    let Some(kind) = schema.get("type").and_then(|value| value.as_str()) else {
        return Ok(());
    };
    match kind {
        "object" => check_object(root, schema, instance, path),
        "array" => check_array(root, schema, instance, path),
        "string" => check_string(schema, instance, path),
        "integer" => check_integer(schema, instance, path),
        other => Err(format!("{path} unsupported type {other}")),
    }
}

fn check_object(
    root: &serde_json::Value,
    schema: &serde_json::Value,
    instance: &serde_json::Value,
    path: &str,
) -> Result<(), String> {
    let Some(object) = instance.as_object() else {
        return Err(format!("{path} object"));
    };
    if let Some(required) = schema.get("required").and_then(|value| value.as_array()) {
        for key in required {
            let Some(name) = key.as_str() else {
                continue;
            };
            if !object.contains_key(name) {
                return Err(format!("{path}.{name} required"));
            }
        }
    }
    if let Some(names) = schema.get("propertyNames") {
        for name in object.keys() {
            check_node(root, names, &serde_json::Value::String(name.clone()), path)?;
        }
    }
    let properties = schema.get("properties").and_then(|value| value.as_object());
    let patterns = schema
        .get("patternProperties")
        .and_then(|value| value.as_object());
    for (name, value) in object {
        let mut matched = false;
        if let Some(properties) = properties {
            if let Some(child) = properties.get(name) {
                check_node(root, child, value, &format!("{path}.{name}"))?;
                matched = true;
            }
        }
        if let Some(patterns) = patterns {
            for (pattern, child) in patterns {
                if pattern_match(pattern, name)? {
                    check_node(root, child, value, &format!("{path}.{name}"))?;
                    matched = true;
                }
            }
        }
        if !matched
            && schema
                .get("additionalProperties")
                .and_then(|value| value.as_bool())
                == Some(false)
        {
            return Err(format!("{path}.{name} additional"));
        }
    }
    Ok(())
}

fn check_array(
    root: &serde_json::Value,
    schema: &serde_json::Value,
    instance: &serde_json::Value,
    path: &str,
) -> Result<(), String> {
    let Some(items) = instance.as_array() else {
        return Err(format!("{path} array"));
    };
    if let Some(min) = schema.get("minItems").and_then(|value| value.as_u64()) {
        if (items.len() as u64) < min {
            return Err(format!("{path} minItems"));
        }
    }
    if let Some(item_schema) = schema.get("items") {
        for (index, item) in items.iter().enumerate() {
            check_node(root, item_schema, item, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

fn check_string(
    schema: &serde_json::Value,
    instance: &serde_json::Value,
    path: &str,
) -> Result<(), String> {
    let Some(text) = instance.as_str() else {
        return Err(format!("{path} string"));
    };
    if let Some(min) = schema.get("minLength").and_then(|value| value.as_u64()) {
        if (text.chars().count() as u64) < min {
            return Err(format!("{path} minLength"));
        }
    }
    if let Some(pattern) = schema.get("pattern").and_then(|value| value.as_str()) {
        if !pattern_match(pattern, text)? {
            return Err(format!("{path} pattern"));
        }
    }
    if schema.get("format").and_then(|value| value.as_str()) == Some("date") && !calendar_date(text)
    {
        return Err(format!("{path} date"));
    }
    Ok(())
}

fn check_integer(
    schema: &serde_json::Value,
    instance: &serde_json::Value,
    path: &str,
) -> Result<(), String> {
    let Some(number) = instance.as_i64() else {
        return Err(format!("{path} integer"));
    };
    if let Some(min) = schema.get("minimum").and_then(|value| value.as_i64()) {
        if number < min {
            return Err(format!("{path} minimum"));
        }
    }
    Ok(())
}

fn resolve_ref<'a>(
    root: &'a serde_json::Value,
    reference: &str,
) -> Result<&'a serde_json::Value, String> {
    let rest = reference
        .strip_prefix("#/")
        .ok_or_else(|| reference.to_string())?;
    let mut node = root;
    for part in rest.split('/') {
        node = node.get(part).ok_or_else(|| reference.to_string())?;
    }
    Ok(node)
}

fn pattern_match(pattern: &str, text: &str) -> Result<bool, String> {
    let expression = format!("^(?:{pattern})$");
    let compiled = fancy_regex::Regex::new(&expression).map_err(|err| err.to_string())?;
    compiled.is_match(text).map_err(|err| err.to_string())
}

fn calendar_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let Ok(year) = value[0..4].parse::<i32>() else {
        return false;
    };
    let Ok(month) = value[5..7].parse::<usize>() else {
        return false;
    };
    let Ok(day) = value[8..10].parse::<u32>() else {
        return false;
    };
    if !(1..=12).contains(&month) {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        0,
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    day >= 1 && day <= days[month]
}

#[test]
fn consecutive_statements_chain_and_reimport_is_a_noop() {
    let tmp = Tmp::new("chain");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let rows = vec![checking(ids[0].clone())];
    let first = import(&mut kernel, revision, &fixture("september.json"), &rows).expect("sept");
    assert_eq!(first.inserted, 1);
    assert!(!first.noop);
    assert_eq!(kernel.observation_count().expect("count"), 1);
    assert_eq!(
        kernel
            .statement_closing(&ids[0], "2026-09-01", "2026-09-30")
            .expect("closing"),
        Some(110_000)
    );

    let second = import(&mut kernel, first.seq, &fixture("october.json"), &rows).expect("oct");
    assert_eq!(second.inserted, 1);
    assert_eq!(second.unchanged, 1);
    assert_eq!(kernel.observation_count().expect("count"), 2);
    assert_eq!(
        kernel
            .statement_closing(&ids[0], "2026-10-01", "2026-10-31")
            .expect("closing"),
        Some(116_000)
    );
    let purchase = kernel
        .observation_by_external_id(FEED, PURCHASE_ID)
        .expect("read")
        .expect("purchase");
    assert_eq!(purchase.occurred_date, "2026-10-01");
    assert_eq!(purchase.posted_date.as_deref(), Some("2026-10-03"));
    assert_eq!(purchase.direction, "outflow");
    assert_eq!(purchase.amount_minor, 4_000);
    assert!(purchase.payload_json.contains("transaction_date"));

    let again = import(&mut kernel, second.seq, &fixture("october.json"), &rows).expect("again");
    assert!(again.noop);
    assert_eq!(again.inserted, 0);
    assert_eq!(again.revised, 0);
    assert_eq!(kernel.observation_count().expect("count"), 2);
    assert_eq!(kernel.statement_count().expect("statements"), 2);

    let payroll = kernel
        .observation_by_external_id(FEED, PAYROLL_ID)
        .expect("read")
        .expect("payroll");
    assert_eq!(payroll.occurred_date, "2026-09-02");
    assert_eq!(payroll.posted_date.as_deref(), Some("2026-09-02"));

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
    let third = import(&mut kernel, again.seq, november, &rows).expect("nov");
    assert_eq!(third.inserted, 0);
    assert_eq!(kernel.observation_count().expect("count"), 2);
    assert_eq!(kernel.statement_count().expect("statements"), 3);

    let doctor = kernel.doctor(None).expect("doctor");
    assert_eq!(doctor.exit_status, 0);
}

#[test]
fn a_changed_row_appends_a_revision() {
    let tmp = Tmp::new("revise");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let rows = vec![checking(ids[0].clone())];
    let first = import(&mut kernel, revision, &fixture("september.json"), &rows).expect("sept");
    let original = fixture("october.json");
    let second = import(&mut kernel, first.seq, &original, &rows).expect("oct");
    let mut october: serde_json::Value = serde_json::from_str(&original).expect("json");
    october["accounts"][0]["transactions"][1]["description"] = serde_json::json!("Example Market");
    october["accounts"][0]["transactions"][1]["description_lines"][0] =
        serde_json::json!("Example Market");
    let third = import(&mut kernel, second.seq, &october.to_string(), &rows).expect("revise");
    let fact = kernel
        .observation_by_external_id(FEED, PURCHASE_ID)
        .expect("read")
        .expect("row");
    let base = kernel
        .observation_base_row_hash(&fact.id)
        .expect("base")
        .expect("hash");
    assert_ne!(base, fact.row_hash);
    assert_eq!(
        kernel
            .observation_revision_count(&fact.id)
            .expect("revisions"),
        1
    );
    assert!(fact.payload_json.contains("Example Market"));
    assert_eq!(third.revised, 1);
    assert_eq!(kernel.observation_count().expect("count"), 2);
}

#[test]
fn mortgage_opening_is_computed_and_pass_through_must_net_to_zero() {
    let tmp = Tmp::new("special");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[
            Book {
                name: "Example Mortgage ...4321",
                kind: FinancialKind::Loan,
                last4: Some("4321"),
                currency: "USD",
            },
            Book {
                name: "Example Clearing ...7770",
                kind: FinancialKind::Checking,
                last4: Some("7770"),
                currency: "USD",
            },
        ],
    );
    let rows = vec![
        MapRow {
            bank: "example",
            kind: "loan",
            key: "4321",
            id: ids[0].clone(),
        },
        MapRow {
            bank: "example",
            kind: "deposit",
            key: "7770",
            id: ids[1].clone(),
        },
    ];
    let mortgage = import(&mut kernel, revision, &fixture("mortgage.json"), &rows).expect("loan");
    assert_eq!(mortgage.computed_opening, 1);
    assert_eq!(
        kernel
            .statement_closing(&ids[0], "2026-09-01", "2026-09-30")
            .expect("close"),
        Some(90_000)
    );
    let clearing = import(
        &mut kernel,
        mortgage.seq,
        &fixture("passthrough.json"),
        &rows,
    )
    .expect("pass");
    assert_eq!(clearing.pass_through, 1);
    assert_eq!(
        kernel
            .statement_closing(&ids[1], "2026-09-01", "2026-09-30")
            .expect("close"),
        Some(0)
    );

    let broken = r#"{
        "schema_version": "1.0.0",
        "bank": "example",
        "layout": "example.passthrough",
        "accounts": [{
            "account": {"product": "Example Clearing", "kind": "deposit", "account_key": "7770", "number_last4": "7770"},
            "period": {"start": "2026-10-01", "end": "2026-10-31"},
            "summary": {},
            "transactions": [{
                "index": 0,
                "transaction_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "section": "deposits",
                "date": "2026-10-02",
                "description": "Acme Corp inflow",
                "description_lines": ["Acme Corp inflow"],
                "amount": "20.00",
                "direction": "credit"
            }]
        }]
    }"#;
    let err = import(&mut kernel, clearing.seq, broken, &rows).expect_err("net");
    let text = err.to_string();
    assert!(text.contains("account_key=7770"));
    assert!(text.contains("column=summary"));
    assert!(!text.contains("Acme"));
    assert!(!text.contains("20.00"));
    assert_eq!(kernel.observation_count().expect("count"), 3);
}

#[test]
fn a_card_chain_passes_and_a_mismatch_imports_with_an_open_issue() {
    let tmp = Tmp::new("card");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Card ...5588",
            kind: FinancialKind::CreditCard,
            last4: Some("5588"),
            currency: "USD",
        }],
    );
    let rows = vec![MapRow {
        bank: "example",
        kind: "card",
        key: "5588",
        id: ids[0].clone(),
    }];
    let first = import(
        &mut kernel,
        revision,
        &fixture("card-september.json"),
        &rows,
    )
    .expect("sept");
    assert_eq!(first.inserted, 3);
    assert_eq!(
        kernel
            .statement_closing(&ids[0], "2026-09-01", "2026-09-30")
            .expect("close"),
        Some(21_200)
    );
    let second = import(&mut kernel, first.seq, &fixture("card-october.json"), &rows).expect("oct");
    assert_eq!(second.inserted, 1);
    assert_eq!(
        kernel
            .statement_closing(&ids[0], "2026-10-01", "2026-10-31")
            .expect("close"),
        Some(22_200)
    );
    assert!(second.issues[0].as_ref().unwrap().open.is_empty());
    // A different October statement: it replaces the stored closing and its
    // opening does not continue September's. It imports anyway.
    let third = import(
        &mut kernel,
        second.seq,
        &fixture("card-mismatch.json"),
        &rows,
    )
    .expect("imports with an issue");
    let sync = third.issues[0].as_ref().expect("synced");
    assert_eq!(sync.open.len(), 1);
    let issue = &sync.open[0];
    assert_eq!(issue.kind, "balance_mismatch");
    assert_eq!(issue.prior_closing_minor, 21_200);
    assert_eq!(issue.opening_minor, 100);
    assert_eq!(issue.opening_source, "printed");
    assert_eq!(kernel.statement_count().expect("statements"), 2);
}

#[test]
fn a_loan_chain_passes_after_a_computed_opening() {
    let tmp = Tmp::new("loan");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Mortgage ...4321",
            kind: FinancialKind::Loan,
            last4: Some("4321"),
            currency: "USD",
        }],
    );
    let rows = vec![MapRow {
        bank: "example",
        kind: "loan",
        key: "4321",
        id: ids[0].clone(),
    }];
    let first = import(&mut kernel, revision, &fixture("mortgage.json"), &rows).expect("loan");
    assert_eq!(first.computed_opening, 1);
    assert_eq!(
        kernel
            .statement_closing(&ids[0], "2026-09-01", "2026-09-30")
            .expect("close"),
        Some(90_000)
    );
    let second = import(&mut kernel, first.seq, &fixture("loan-october.json"), &rows).expect("oct");
    assert_eq!(second.inserted, 2);
    assert_eq!(
        kernel
            .statement_closing(&ids[0], "2026-10-01", "2026-10-31")
            .expect("close"),
        Some(85_500)
    );
    assert_eq!(kernel.observation_count().expect("count"), 3);
}

#[test]
fn shared_last4_stays_two_accounts_and_an_unmapped_file_writes_nothing() {
    let tmp = Tmp::new("map");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[
            Book {
                name: "Example Checking ...2468",
                kind: FinancialKind::Checking,
                last4: Some("2468"),
                currency: "USD",
            },
            Book {
                name: "Example Card ...2468",
                kind: FinancialKind::CreditCard,
                last4: Some("2468"),
                currency: "USD",
            },
        ],
    );
    let rows = vec![
        MapRow {
            bank: "example",
            kind: "deposit",
            key: "2468",
            id: ids[0].clone(),
        },
        MapRow {
            bank: "example",
            kind: "card",
            key: "2468",
            id: ids[1].clone(),
        },
    ];
    let shared =
        import(&mut kernel, revision, &fixture("shared-last4.json"), &rows).expect("shared");
    assert_eq!(shared.inserted, 2);
    assert_eq!(
        kernel
            .statement_closing(&ids[1], "2026-09-01", "2026-09-30")
            .expect("card"),
        Some(500)
    );
    let before = kernel.observation_count().expect("count");
    let err = import(&mut kernel, shared.seq, &fixture("unmapped.json"), &rows).expect_err("map");
    let text = err.to_string();
    assert!(text.contains("account_key=9999"));
    assert!(text.contains("map this account to an existing financial account or create one"));
    assert!(!text.contains("Example"));
    assert_eq!(kernel.observation_count().expect("count"), before);
    assert_eq!(kernel.statement_count().expect("statements"), 2);
}

#[test]
fn account_key_maps_when_no_last4_is_printed() {
    let tmp = Tmp::new("key");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Share",
            kind: FinancialKind::Checking,
            last4: None,
            currency: "USD",
        }],
    );
    let rows = vec![MapRow {
        bank: "example",
        kind: "deposit",
        key: "share",
        id: ids[0].clone(),
    }];
    let imported = import(&mut kernel, revision, &fixture("no-last4.json"), &rows).expect("key");
    assert_eq!(imported.inserted, 1);
}

#[test]
fn a_non_usd_account_fails_the_file() {
    let tmp = Tmp::new("eur");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "EUR",
        }],
    );
    let rows = vec![checking(ids[0].clone())];
    let err = import(&mut kernel, revision, &fixture("september.json"), &rows).expect_err("eur");
    assert!(err.to_string().contains("column=account"));
    assert_eq!(kernel.observation_count().expect("count"), 0);
}

#[test]
fn a_chain_mismatch_imports_and_a_duplicate_id_writes_nothing() {
    let tmp = Tmp::new("bad");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let rows = vec![checking(ids[0].clone())];
    let first = import(&mut kernel, revision, &fixture("september.json"), &rows).expect("sept");
    let second = import(
        &mut kernel,
        first.seq,
        &fixture("chain-mismatch.json"),
        &rows,
    )
    .expect("a chain break does not block");
    assert!(!second.noop);
    assert_eq!(kernel.statement_count().expect("statements"), 2);
    let issue = &second.issues[0].as_ref().expect("synced").open[0];
    assert_eq!(issue.kind, "balance_mismatch");
    assert_eq!(issue.prior_period_end, "2026-09-30");
    assert_eq!(issue.prior_closing_minor, 110_000);
    assert_eq!(issue.period_start, "2026-10-01");
    assert_eq!(issue.opening_minor, 100);
    assert_eq!(issue.opening_source, "printed");
    let first = second;

    let duplicate = r#"{
        "schema_version": "1.0.0",
        "bank": "example",
        "layout": "example.checking",
        "accounts": [{
            "account": {"product": "Example Checking", "kind": "deposit", "account_key": "1234", "number_last4": "1234"},
            "period": {"start": "2026-12-01", "end": "2026-12-31"},
            "summary": {"beginning_balance": "0.00", "ending_balance": "0.00"},
            "transactions": [
                {
                    "index": 0,
                    "transaction_id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "section": "deposits",
                    "date": "2026-12-02",
                    "description": "Acme Corp inflow",
                    "description_lines": ["Acme Corp inflow"],
                    "amount": "4.00",
                    "direction": "credit"
                },
                {
                    "index": 1,
                    "transaction_id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "section": "purchases",
                    "date": "2026-12-03",
                    "description": "Example Hardware",
                    "description_lines": ["Example Hardware"],
                    "amount": "4.00",
                    "direction": "debit"
                }
            ]
        }]
    }"#;
    let err = import(&mut kernel, first.seq, duplicate, &rows).expect_err("dup");
    assert!(err.to_string().contains("column=transaction_id"));
    assert!(!err.to_string().contains("Example Hardware"));
    assert_eq!(kernel.observation_count().expect("count"), 2);
    assert_eq!(kernel.statement_count().expect("statements"), 2);
}

#[test]
fn unparsed_sections_reject_the_file() {
    let tmp = Tmp::new("unparsed");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let mut body: serde_json::Value =
        serde_json::from_str(&fixture("september.json")).expect("json");
    body["unparsed_sections"] = serde_json::json!(["page"]);
    let rows = vec![checking(ids[0].clone())];
    let err = import(&mut kernel, revision, &body.to_string(), &rows).expect_err("unparsed");
    assert_eq!(err.to_string(), "column=unparsed_sections");
    assert_eq!(kernel.observation_count().expect("count"), 0);
}

#[test]
fn importing_the_later_statement_first_checks_the_chain_on_the_next_pull() {
    let tmp = Tmp::new("order");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let rows = vec![checking(ids[0].clone())];
    let later = import(&mut kernel, revision, &fixture("october.json"), &rows).expect("oct");
    let earlier = import(&mut kernel, later.seq, &fixture("september.json"), &rows).expect("sept");
    let checked = import(&mut kernel, earlier.seq, &fixture("october.json"), &rows).expect("again");
    assert!(checked.noop);
    assert_eq!(kernel.observation_count().expect("count"), 2);
}

#[test]
fn extractor_failures_are_per_file_and_a_missing_tool_names_the_setup() {
    let tmp = Tmp::new("local");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    assert!(revision >= 1);
    let data = tmp.path().join("data");
    fs::create_dir_all(data.join("inbox")).expect("inbox");
    let stub = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../fixtures/statements/fake-bankstmt");
    let mut perms = fs::metadata(&stub).expect("stub").permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(0o755);
        fs::set_permissions(&stub, perms).expect("chmod");
    }
    let good_pdf = data.join("good.pdf");
    let bad_pdf = data.join("one-reconcile-fail.pdf");
    fs::write(&good_pdf, b"%PDF-1.4 synthetic\n").expect("pdf");
    fs::write(&bad_pdf, b"%PDF-1.4 synthetic\n").expect("pdf");
    fs::write(
        data.join("inbox").join("stub-output.json"),
        fixture("september.json"),
    )
    .expect("stub json");
    let config = ImportConfig {
        feed_id: FEED.to_string(),
        feed_name: "Synthetic statements".to_string(),
        bankstmt_cmd: None,
        bankstmt_debug: false,
        hint_feed_id: None,
        hint_feed_name: None,
        hint_account: Vec::new(),
        account: vec![statement_adapter::ConfigAccount {
            bank: "example".to_string(),
            kind: "deposit".to_string(),
            key: "1234".to_string(),
            financial_account_id: ids[0].clone(),
            entity: None,
        }],
    };
    let outcome = import_statement_paths(
        &mut kernel,
        &config,
        &data,
        &[bad_pdf, good_pdf.clone()],
        Some(stub.to_str().expect("utf8")),
    )
    .expect("local");
    assert_eq!(outcome.imported, 1);
    assert_eq!(outcome.errors.len(), 1);
    assert!(outcome.errors[0].contains("file=1"));
    assert!(outcome.errors[0].contains("column=reconciliation"));
    assert!(!outcome.errors[0].contains("Acme"));
    assert_eq!(kernel.observation_count().expect("count"), 1);

    let unsupported = data.join("two-unsupported.pdf");
    fs::write(&unsupported, b"%PDF-1.4 synthetic\n").expect("pdf");
    let json = data.join("already.json");
    fs::write(&json, fixture("october.json")).expect("json");
    let again = import_statement_paths(
        &mut kernel,
        &config,
        &data,
        &[unsupported, json],
        Some(stub.to_str().expect("utf8")),
    )
    .expect("continue");
    assert_eq!(again.imported, 1);
    assert!(again.errors[0].contains("column=unsupported"));
    assert_eq!(kernel.observation_count().expect("count"), 2);

    let third = import_statement_paths(
        &mut kernel,
        &config,
        &data,
        &[good_pdf],
        Some(stub.to_str().expect("utf8")),
    )
    .expect("rerun");
    assert_eq!(third.imported, 1);
    assert!(third.errors.is_empty());
    assert_eq!(kernel.observation_count().expect("count"), 2);

    let missing = import_statement_paths(
        &mut kernel,
        &config,
        &data,
        &[data.join("good.pdf")],
        Some("ya-bankstmt-missing"),
    )
    .expect("missing");
    assert_eq!(missing.imported, 0);
    let hint = &missing.errors[0];
    assert!(hint.contains("uv tool install"));
    assert!(hint.contains("./tools/bankstmt"));
    assert!(hint.contains("docs/LOCAL_SETUP.md"));
    assert!(!hint.contains("Acme"));
}

#[test]
fn example_config_parses() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../fixtures/statements/accounts.example.toml");
    let config = statement_adapter::load_config(&path).expect("config");
    assert_eq!(config.account.len(), 1);
    assert_eq!(config.account[0].key, "1234");
    assert!(!config.bankstmt_debug);
    assert!(config.hint_feed_id.is_none());
    assert!(config.hint_account.is_empty());
}

#[test]
fn hint_feed_config_round_trips_and_repoint_moves_only_account_hint_rows() {
    let tmp = Tmp::new("hint-config");
    let path = tmp.path().join("accounts.toml");
    let row = statement_adapter::ConfigAccount {
        bank: "example".to_string(),
        kind: "deposit".to_string(),
        key: "2210".to_string(),
        financial_account_id: "01ARZ3NDEKTSV4RRFFQ69GACCT".to_string(),
        entity: Some("example-household".to_string()),
    };
    statement_adapter::append_config_account(&path, &row, FEED).expect("create");
    let hint = statement_adapter::ensure_hint_feed(&path, "01ARZ3NDEKTSV4RRFFQ69GFE02")
        .expect("hint feed");
    assert_eq!(hint, "01ARZ3NDEKTSV4RRFFQ69GFE02");
    let again = statement_adapter::ensure_hint_feed(&path, FEED).expect("same");
    assert_eq!(again, hint);
    statement_adapter::append_hint_account(
        &path,
        &statement_adapter::HintAccount {
            last4: Some("2210".to_string()),
            name: None,
            financial_account_id: Some("01ARZ3NDEKTSV4RRFFQ69GACCT".to_string()),
            entity: Some("example-household".to_string()),
            payroll: false,
            ..Default::default()
        },
    )
    .expect("last4");
    statement_adapter::append_hint_account(
        &path,
        &statement_adapter::HintAccount {
            last4: None,
            name: Some("Payroll Tracking".to_string()),
            financial_account_id: None,
            entity: Some("example-household".to_string()),
            payroll: true,
            ..Default::default()
        },
    )
    .expect("payroll");
    let duplicate = statement_adapter::append_hint_account(
        &path,
        &statement_adapter::HintAccount {
            last4: Some("2210".to_string()),
            name: None,
            financial_account_id: Some("01ARZ3NDEKTSV4RRFFQ69GACCT".to_string()),
            entity: Some("other".to_string()),
            payroll: false,
            ..Default::default()
        },
    );
    assert!(duplicate.is_err());
    let config = statement_adapter::load_config(&path).expect("load");
    assert_eq!(config.hint_feed_name.as_deref(), Some("Monarch hints"));
    assert_eq!(config.hint_account.len(), 2);
    assert_eq!(config.account.len(), 1);
    let text = fs::read_to_string(&path).expect("text");
    let (repointed, changed) =
        statement_adapter::repoint_config_text(&text, "01ARZ3NDEKTSV4RRFFQ69GACCT", "moved")
            .expect("repoint");
    assert_eq!(changed, 2, "the account row and its hint row");
    assert!(repointed.contains("hint_feed_id"));
    assert!(repointed.contains("payroll = true"));
    fs::write(&path, &repointed).expect("write");
    let parsed = statement_adapter::load_config(&path).expect("repoint parses");
    assert_eq!(parsed.hint_account.len(), 2);
    assert_eq!(parsed.account[0].entity.as_deref(), Some("moved"));
    // The hint row for the moved account follows it; the payroll row stays.
    assert_eq!(parsed.hint_account[0].entity.as_deref(), Some("moved"));
    assert_eq!(
        parsed.hint_account[1].entity.as_deref(),
        Some("example-household")
    );
}

#[test]
fn append_config_account_round_trips_and_refuses_duplicates() {
    let tmp = Tmp::new("append-config");
    let path = tmp.path().join("accounts.toml");
    let row = |key: &str, entity: Option<&str>| statement_adapter::ConfigAccount {
        bank: "example".to_string(),
        kind: "deposit".to_string(),
        key: key.to_string(),
        financial_account_id: "01ARZ3NDEKTSV4RRFFQ69GACCT".to_string(),
        entity: entity.map(str::to_string),
    };
    statement_adapter::append_config_account(&path, &row("1234", Some("example-household")), FEED)
        .expect("create");
    statement_adapter::append_config_account(&path, &row("1234", Some("acme-llc")), FEED)
        .expect("other entity");
    let config = statement_adapter::load_config(&path).expect("load");
    assert_eq!(config.feed_id, FEED);
    assert_eq!(config.account.len(), 2);
    assert_eq!(
        config.account[0].entity.as_deref(),
        Some("example-household")
    );
    let dup = statement_adapter::append_config_account(
        &path,
        &row("1234", Some("example-household")),
        FEED,
    )
    .expect_err("duplicate");
    assert_eq!(dup.to_string(), "column=duplicate");
    let legacy = statement_adapter::append_config_account(&path, &row("1234", None), FEED)
        .expect_err("a row without an entity collides with every entity");
    assert_eq!(legacy.to_string(), "column=duplicate");
    let bad =
        statement_adapter::append_config_account(&path, &row("12\"34", Some("acme-llc")), FEED)
            .expect_err("quote");
    assert_eq!(bad.to_string(), "column=config_value");
    assert_eq!(
        statement_adapter::load_config(&path)
            .expect("load")
            .account
            .len(),
        2
    );
}

#[test]
fn statement_accounts_lists_map_keys_only() {
    let accounts = statement_adapter::statement_accounts(&fixture("unmapped.json")).expect("parse");
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].bank, "example");
    assert_eq!(accounts[0].kind, "deposit");
    assert_eq!(accounts[0].key, "9999");
    assert_eq!(accounts[0].last4.as_deref(), Some("9999"));
    assert!(!format!("{accounts:?}").contains("Acme Corp inflow"));
}

#[test]
fn import_statement_sections_imports_only_the_chosen_sections() {
    let tmp = Tmp::new("sections");
    let mut kernel = open(tmp.path());
    let (seq, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let json = fixture("multi-account.json");
    let rows = [checking(ids[0].clone())];
    let bound = bindings(&rows);
    let request = |revision| ImportRequest {
        json: &json,
        feed_id: FEED,
        feed_name: "Synthetic statements",
        expected_revision: revision,
        accounts: &bound,
    };
    // The whole document fails: the card section has no binding here.
    let err = import_statement_json(&mut kernel, &request(seq)).expect_err("card unmapped");
    assert!(err.to_string().contains("account_key=5588"));
    let err = statement_adapter::import_statement_sections(&mut kernel, &request(seq), Some(&[2]))
        .expect_err("out of range");
    assert_eq!(err.to_string(), "column=section");
    let report =
        statement_adapter::import_statement_sections(&mut kernel, &request(seq), Some(&[0]))
            .expect("checking only");
    assert_eq!(report.inserted, 2);
    assert_eq!(kernel.observation_count().expect("count"), 2);
}

#[test]
fn repoint_config_text_changes_only_that_accounts_entity_lines() {
    let text = "# local mapping\nfeed_id = \"01M8M07KSVA7BFX8QBENV0AE14\"\nfeed_name = \"Bank statements\"\n\n\
[[account]]\nbank = \"example\"\nkind = \"deposit\"\nkey = \"1234\" # printed last 4\n\
financial_account_id = \"01M8M07KSMJXR9M4MB33Y9V39M\"\nentity = \"example-household\"\n\n\
[[account]]\nbank = \"example\"\nkind = \"card\"\nkey = \"5588\"\n\
financial_account_id = \"01M8M07KT6RXKFDZQ9PEQDSKQQ\"\n\n\
[[account]]\nbank = \"other\"\nkind = \"deposit\"\nkey = \"acct-a\"\n\
financial_account_id = \"01M8M07KSMJXR9M4MB33Y9V39M\"\n";
    let (out, changed) =
        statement_adapter::repoint_config_text(text, "01M8M07KSMJXR9M4MB33Y9V39M", "acme-llc")
            .expect("repoint");
    assert_eq!(changed, 2);
    let expected = text
        .replace("entity = \"example-household\"", "entity = \"acme-llc\"")
        .replace(
            "key = \"acct-a\"\nfinancial_account_id = \"01M8M07KSMJXR9M4MB33Y9V39M\"\n",
            "key = \"acct-a\"\nfinancial_account_id = \"01M8M07KSMJXR9M4MB33Y9V39M\"\nentity = \"acme-llc\"\n",
        );
    assert_eq!(out, expected);
    let (same, none) =
        statement_adapter::repoint_config_text(text, "01M8M07KSMJXR9M4MB33Y9V39Z", "acme-llc")
            .expect("no rows");
    assert_eq!((same.as_str(), none), (text, 0));
    assert!(statement_adapter::repoint_config_text(text, "x", "bad\"slug").is_err());
}

#[test]
fn repoint_config_text_moves_hint_rows_but_not_payroll_rows() {
    let text = "feed_id = \"01M8M07KSVA7BFX8QBENV0AE14\"\nfeed_name = \"Bank statements\"\n\
hint_feed_id = \"01M8M07KSVA7BFX8QBENV0AE15\"\nhint_feed_name = \"Monarch hints\"\n\n\
[[account]]\nbank = \"example\"\nkind = \"deposit\"\nkey = \"1234\"\n\
financial_account_id = \"01M8M07KSMJXR9M4MB33Y9V39M\"\nentity = \"example-household\"\n\n\
# Monarch names this account twice\n\
[[hint_account]]\nlast4 = \"1234\" # printed last 4\n\
financial_account_id = \"01M8M07KSMJXR9M4MB33Y9V39M\"\nentity = \"example-household\"\n\n\
[[hint_account]]\nlast4 = \"5678\"\nfinancial_account_id = \"01M8M07KSMJXR9M4MB33Y9V39M\"\nentity = \"example-household\"\n\n\
[[hint_account]]\nlast4 = \"9999\"\nfinancial_account_id = \"01M8M07KT6RXKFDZQ9PEQDSKQQ\"\n\
entity = \"example-household\"\n\n\
[[hint_account]]\nname = \"Acme Corp Payroll\"\npayroll = true\nentity = \"example-household\"\n";
    let (out, changed) =
        statement_adapter::repoint_config_text(text, "01M8M07KSMJXR9M4MB33Y9V39M", "acme-llc")
            .expect("repoint");
    assert_eq!(changed, 3, "one account row and two hint rows");
    let expected = text.replacen("entity = \"example-household\"", "entity = \"acme-llc\"", 3);
    assert_eq!(out, expected);
    // Another account's hint row and the payroll row keep their entity.
    assert_eq!(out.matches("entity = \"example-household\"").count(), 2);
    assert!(out.ends_with("payroll = true\nentity = \"example-household\"\n"));
}

/// October's statement moved to November (synthetic): September is on file,
/// so October is the missing month.
fn november() -> String {
    fixture("october.json")
        .replace("2026-10-31", "2026-11-30")
        .replace("2026-10-", "2026-11-")
        .replace("2026-09-", "2026-11-")
        // New transaction ids: November's activity is not October's.
        .replace("55d5e10b", "75d5e10b")
        .replace("cad99505", "ead99505")
}

#[test]
fn an_out_of_order_import_fills_a_coverage_gap() {
    let tmp = Tmp::new("gap");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let rows = vec![checking(ids[0].clone())];
    let first = import(&mut kernel, revision, &fixture("september.json"), &rows).expect("sept");
    // November continues October (opening = October's closing), but October
    // is not imported yet: more than 7 days apart, so a coverage gap, never
    // an issue.
    let november = november()
        .replace("1160.00", "1220.00")
        .replace("1100.00", "1160.00");
    let second = import(&mut kernel, first.seq, &november, &rows).expect("nov imports");
    let sync = second.issues[0].as_ref().expect("synced");
    assert!(sync.opened.is_empty() && sync.open.is_empty(), "{sync:?}");
    assert_eq!(sync.gaps.len(), 1);
    let gap = &sync.gaps[0];
    assert_eq!(gap.prior_period_end, "2026-09-30");
    assert_eq!(gap.period_start, "2026-11-01");
    assert_eq!(
        (gap.gap_start.as_str(), gap.gap_end.as_str()),
        ("2026-10-01", "2026-10-31")
    );
    assert_eq!(gap.days_apart, 32);
    assert_eq!(gap.prior_closing_minor, 110_000);
    assert_eq!(gap.opening_minor, 116_000);
    assert_eq!(gap.movement_minor, 6_000, "October's net movement to fill");
    assert!(sync.gaps_filled.is_empty());
    assert_eq!(kernel.coverage_gaps(&ids[0]).expect("gaps"), sync.gaps);
    assert_eq!(kernel.statement_count().expect("statements"), 2);
    // October arrives last: both neighbours tie and the gap is gone.
    let third = import(&mut kernel, second.seq, &fixture("october.json"), &rows).expect("oct");
    let sync = third.issues[0].as_ref().expect("synced");
    assert!(sync.open.is_empty() && sync.opened.is_empty(), "{sync:?}");
    assert!(sync.gaps.is_empty());
    assert_eq!(sync.gaps_filled.len(), 1);
    assert_eq!(sync.gaps_filled[0].gap_start, "2026-10-01");
    assert!(kernel.coverage_gaps(&ids[0]).expect("gaps").is_empty());
    assert!(kernel
        .account_issues(Some(&ids[0]), false)
        .expect("issues")
        .is_empty());
}

/// A no-activity deposit statement (opening = closing) for the adjacency tests.
fn quiet(start: &str, end: &str, balance: &str) -> String {
    format!(
        r#"{{
        "schema_version": "1.0.0",
        "bank": "example",
        "layout": "example.checking",
        "accounts": [{{
            "account": {{"product": "Example Checking", "kind": "deposit", "account_key": "1234", "number_last4": "1234"}},
            "period": {{"start": "{start}", "end": "{end}"}},
            "summary": {{"beginning_balance": "{balance}", "ending_balance": "{balance}"}},
            "transactions": []
        }}]
    }}"#
    )
}

fn one_checking(name: &str) -> (Tmp, Kernel, i64, Vec<MapRow>, String) {
    let tmp = Tmp::new(name);
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let id = ids[0].clone();
    (tmp, kernel, revision, vec![checking(id.clone())], id)
}

#[test]
fn exactly_seven_days_apart_is_adjacent_and_a_mismatch_is_an_issue() {
    let (_tmp, mut kernel, revision, rows, id) = one_checking("adj7");
    let first = import(
        &mut kernel,
        revision,
        &quiet("2026-09-01", "2026-09-30", "1100.00"),
        &rows,
    )
    .expect("sept");
    // Starts 7 days after September ends: adjacent, so checked.
    let second = import(
        &mut kernel,
        first.seq,
        &quiet("2026-10-07", "2026-11-06", "1200.00"),
        &rows,
    )
    .expect("imports with an issue");
    let sync = second.issues[0].as_ref().expect("synced");
    assert_eq!(sync.opened.len(), 1);
    assert_eq!(sync.opened[0].kind, "balance_mismatch");
    assert_eq!(sync.opened[0].prior_closing_minor, 110_000);
    assert_eq!(sync.opened[0].opening_minor, 120_000);
    assert!(sync.gaps.is_empty(), "7 days apart is not a coverage gap");
    assert_eq!(kernel.account_issues(Some(&id), true).unwrap().len(), 1);
}

#[test]
fn eight_days_apart_is_a_coverage_gap_not_an_issue() {
    let (_tmp, mut kernel, revision, rows, id) = one_checking("gap8");
    let first = import(
        &mut kernel,
        revision,
        &quiet("2026-09-01", "2026-09-30", "1100.00"),
        &rows,
    )
    .expect("sept");
    let bound = bindings(&rows);
    let later = quiet("2026-10-08", "2026-11-07", "1200.00");
    let preview = statement_adapter::preview_statement_sections(
        &kernel,
        &ImportRequest {
            json: &later,
            feed_id: FEED,
            feed_name: "Synthetic statements",
            expected_revision: 0,
            accounts: &bound,
        },
        None,
    )
    .expect("preview");
    assert_eq!(preview.chain.len(), 1);
    assert_eq!(
        preview.chain[0].kind,
        statement_adapter::ChainKind::CoverageGap
    );
    assert_eq!(preview.chain[0].days_apart, 8);
    let second = import(&mut kernel, first.seq, &later, &rows).expect("imports");
    let sync = second.issues[0].as_ref().expect("synced");
    assert!(sync.opened.is_empty() && sync.open.is_empty(), "{sync:?}");
    assert_eq!(sync.gaps.len(), 1);
    let gap = &sync.gaps[0];
    assert_eq!(
        (gap.gap_start.as_str(), gap.gap_end.as_str()),
        ("2026-10-01", "2026-10-07")
    );
    assert_eq!(gap.days_apart, 8);
    assert_eq!(gap.movement_minor, 10_000);
    assert!(kernel.account_issues(Some(&id), false).unwrap().is_empty());
}

#[test]
fn seven_days_apart_with_tying_balances_is_neither_an_issue_nor_a_gap() {
    let (_tmp, mut kernel, revision, rows, id) = one_checking("between");
    let first = import(
        &mut kernel,
        revision,
        &quiet("2026-09-01", "2026-09-30", "1100.00"),
        &rows,
    )
    .expect("sept");
    let second = import(
        &mut kernel,
        first.seq,
        &quiet("2026-10-07", "2026-11-06", "1100.00"),
        &rows,
    )
    .expect("later");
    assert!(second.issues[0].as_ref().unwrap().open.is_empty());
    assert!(kernel.coverage_gaps(&id).unwrap().is_empty());
}

#[test]
fn the_derived_opening_moves_back_when_an_older_statement_is_imported() {
    let (tmp, mut kernel, revision, rows, id) = one_checking("opening");
    let oct = import(&mut kernel, revision, &fixture("october.json"), &rows).expect("oct");
    let opening = oct.issues[0]
        .as_ref()
        .and_then(|sync| sync.opening.clone())
        .expect("opening");
    assert_eq!(opening.period_start, "2026-10-01");
    assert_eq!(opening.opening_minor, 110_000);
    assert_eq!(opening.opening_source, "printed");
    // September arrives later: the account's opening moves back to it.
    let sept = import(&mut kernel, oct.seq, &fixture("september.json"), &rows).expect("sept");
    let opening = sept.issues[0]
        .as_ref()
        .and_then(|sync| sync.opening.clone())
        .expect("opening");
    assert_eq!(opening.period_start, "2026-09-01");
    assert_eq!(opening.opening_minor, 100_000);
    assert_eq!(
        kernel.account_chain(&id).expect("chain").opening,
        Some(opening.clone())
    );
    // Statements imported before the movement cache existed: the opening is
    // derived from the closing and the stored transactions dated in the period.
    drop(kernel);
    {
        let conn = rusqlite::Connection::open(tmp.path().join("entity.sqlite")).expect("db");
        conn.execute("DELETE FROM statement_movements", [])
            .expect("clear cache");
    }
    let kernel = open(tmp.path());
    let chain = kernel.account_chain(&id).expect("chain");
    let first = chain.opening.expect("opening");
    assert_eq!(first.period_start, "2026-09-01");
    assert_eq!(first.opening_source, "derived");
    assert_eq!(first.opening_minor, 100_000);
    assert_eq!(chain.statements.len(), 2);
    assert!(chain.gaps.is_empty());
}

#[test]
fn a_mismatch_stays_open_until_the_owner_resolves_it() {
    let tmp = Tmp::new("resolve");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let rows = vec![checking(ids[0].clone())];
    // The later statement first, then the earlier one: the break is found
    // when September (the earlier neighbour) is imported.
    let first = import(
        &mut kernel,
        revision,
        &fixture("chain-mismatch.json"),
        &rows,
    )
    .expect("oct");
    assert!(first.issues[0].as_ref().unwrap().open.is_empty());
    let second = import(&mut kernel, first.seq, &fixture("september.json"), &rows).expect("sept");
    let open = &second.issues[0].as_ref().unwrap().open;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].kind, "balance_mismatch");
    let id = open[0].id.clone();
    // Re-importing does not duplicate or clear it.
    let again = import(
        &mut kernel,
        second.seq,
        &fixture("chain-mismatch.json"),
        &rows,
    )
    .expect("again");
    let sync = again.issues[0].as_ref().unwrap();
    assert!(sync.opened.is_empty() && sync.cleared.is_empty());
    assert_eq!(sync.open.len(), 1);
    // Resolving needs a note.
    assert!(kernel.resolve_account_issue(&id, "  ").is_err());
    let resolved = kernel
        .resolve_account_issue(&id, "bank corrected the October statement")
        .expect("resolve");
    assert_eq!(resolved.status, "resolved");
    assert_eq!(
        resolved.resolution_note.as_deref(),
        Some("bank corrected the October statement")
    );
    assert!(kernel.resolve_account_issue(&id, "twice").is_err());
    // The same break with the same balances is not reopened.
    let later = import(
        &mut kernel,
        again.seq,
        &fixture("chain-mismatch.json"),
        &rows,
    )
    .expect("later");
    assert!(later.issues[0].as_ref().unwrap().open.is_empty());
    assert!(kernel
        .account_issues(Some(&ids[0]), true)
        .unwrap()
        .is_empty());
}

#[test]
fn a_preview_reports_breaks_on_both_sides() {
    let tmp = Tmp::new("preview");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[Book {
            name: "Example Checking ...1234",
            kind: FinancialKind::Checking,
            last4: Some("1234"),
            currency: "USD",
        }],
    );
    let rows = vec![checking(ids[0].clone())];
    import(
        &mut kernel,
        revision,
        &fixture("chain-mismatch.json"),
        &rows,
    )
    .expect("oct");
    let bound = bindings(&rows);
    let json = fixture("september.json");
    let preview = statement_adapter::preview_statement_sections(
        &kernel,
        &ImportRequest {
            json: &json,
            feed_id: FEED,
            feed_name: "Synthetic statements",
            expected_revision: 0,
            accounts: &bound,
        },
        None,
    )
    .expect("preview");
    assert_eq!(preview.chain.len(), 1);
    let after = &preview.chain[0];
    assert_eq!(after.side, statement_adapter::ChainSide::After);
    assert_eq!(after.prior_period_end, "2026-09-30");
    assert_eq!(after.prior_closing_minor, 110_000);
    assert_eq!(after.period_start, "2026-10-01");
    assert_eq!(after.opening_minor, 100);
    assert_eq!(after.kind, statement_adapter::ChainKind::BalanceMismatch);
    assert_eq!(after.days_apart, 1);
    assert_eq!(after.gap, None);
}

#[test]
fn same_named_pdfs_from_two_folders_are_both_kept() {
    let tmp = Tmp::new("collide");
    let data = tmp.path().join("data");
    let first_dir = tmp.path().join("acme-jan");
    let second_dir = tmp.path().join("acme-feb");
    fs::create_dir_all(&first_dir).expect("first dir");
    fs::create_dir_all(&second_dir).expect("second dir");
    let first = first_dir.join("statement.pdf");
    let second = second_dir.join("statement.pdf");
    fs::write(&first, b"%PDF-1.4 synthetic Acme Corp January\n").expect("first pdf");
    fs::write(&second, b"%PDF-1.4 synthetic Acme Corp February\n").expect("second pdf");

    // An extractor that echoes its input, so each output names its source.
    let script = tmp.path().join("echo-extractor");
    fs::write(&script, "#!/bin/sh\nset -eu\ncp \"$2\" \"$4\"\n").expect("script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let command = script.to_str().expect("utf8");
    let config = ImportConfig {
        feed_id: FEED.to_string(),
        feed_name: "Synthetic statements".to_string(),
        bankstmt_cmd: None,
        bankstmt_debug: false,
        hint_feed_id: None,
        hint_feed_name: None,
        hint_account: Vec::new(),
        account: Vec::new(),
    };
    let scan = |paths: &[PathBuf]| {
        extract_statement_files(&config, &data, paths, Some(command)).expect("extract")
    };
    let listing = |dir: &str| {
        let mut names: Vec<String> = fs::read_dir(data.join(dir))
            .expect("dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    };

    let results = scan(&[first.clone(), second.clone()]);
    assert_eq!(
        results[0].json.as_deref().expect("first json"),
        "%PDF-1.4 synthetic Acme Corp January\n"
    );
    assert_eq!(
        results[1].json.as_deref().expect("second json"),
        "%PDF-1.4 synthetic Acme Corp February\n"
    );
    let inbox = listing("inbox");
    let extracted = listing("extracted");
    assert_eq!(inbox.len(), 2, "{inbox:?}");
    assert_eq!(extracted.len(), 2, "{extracted:?}");
    assert!(inbox.contains(&"statement.pdf".to_string()));
    let mut contents: Vec<Vec<u8>> = inbox
        .iter()
        .map(|name| fs::read(data.join("inbox").join(name)).expect("stored"))
        .collect();
    contents.sort();
    assert_eq!(
        contents,
        vec![
            b"%PDF-1.4 synthetic Acme Corp February\n".to_vec(),
            b"%PDF-1.4 synthetic Acme Corp January\n".to_vec(),
        ]
    );
    // Each stored PDF has its own extraction, named from the stored file.
    for name in &inbox {
        let stem = name.trim_end_matches(".pdf");
        let json = fs::read(data.join("extracted").join(format!("{stem}.json")))
            .expect("extraction beside stored pdf");
        assert_eq!(json, fs::read(data.join("inbox").join(name)).expect("pdf"));
    }

    // Scanning the same files again reuses both copies.
    let again = scan(&[second.clone(), first.clone()]);
    assert_eq!(again.len(), 2);
    assert_eq!(listing("inbox"), inbox);
    assert_eq!(listing("extracted"), extracted);

    // A stored copy is reused only when its bytes match: a third, different
    // file with the same name gets a third copy and the others stay intact.
    let third_dir = tmp.path().join("acme-mar");
    fs::create_dir_all(&third_dir).expect("third dir");
    let third = third_dir.join("statement.pdf");
    fs::write(&third, b"%PDF-1.4 synthetic Acme Corp March\n").expect("third pdf");
    scan(&[third]);
    assert_eq!(listing("inbox").len(), 3);
    assert_eq!(listing("extracted").len(), 3);
    assert_eq!(
        fs::read(data.join("inbox").join("statement.pdf")).expect("plain"),
        b"%PDF-1.4 synthetic Acme Corp January\n"
    );
}

fn preview_of(kernel: &Kernel, json: &str, rows: &[MapRow]) -> statement_adapter::ImportPreview {
    let bound = bindings(rows);
    statement_adapter::preview_statement_sections(
        kernel,
        &ImportRequest {
            json,
            feed_id: FEED,
            feed_name: "Synthetic statements",
            expected_revision: 0,
            accounts: &bound,
        },
        None,
    )
    .expect("preview")
}

/// Regression: the preview looked rows up by (feed, transaction id) only, so a
/// statement already stored for one account looked imported when the same
/// section was remapped to another account, while the import inserts it there.
#[test]
fn a_preview_after_a_remap_counts_the_rows_the_import_inserts() {
    let tmp = Tmp::new("remap");
    let mut kernel = open(tmp.path());
    let (revision, ids) = create_accounts(
        &mut kernel,
        &[
            Book {
                name: "Example Checking ...1234",
                kind: FinancialKind::Checking,
                last4: Some("1234"),
                currency: "USD",
            },
            Book {
                name: "Example Checking ...5678",
                kind: FinancialKind::Checking,
                last4: Some("5678"),
                currency: "USD",
            },
        ],
    );
    let original = vec![checking(ids[0].clone())];
    let remapped = vec![checking(ids[1].clone())];
    let json = fixture("september.json");
    let first = import(&mut kernel, revision, &json, &original).expect("first");
    assert_eq!(first.inserted, 1);

    let same_account = preview_of(&kernel, &json, &original);
    assert_eq!((same_account.new, same_account.unchanged), (0, 1));
    assert!(same_account.already_imported());

    let preview = preview_of(&kernel, &json, &remapped);
    assert_eq!(
        (preview.new, preview.revised, preview.unchanged),
        (1, 0, 0),
        "the other account has no observation for this transaction id"
    );
    assert!(!preview.already_imported());

    let second = import(&mut kernel, first.seq, &json, &remapped).expect("remapped");
    assert_eq!(
        (second.inserted, second.revised, second.unchanged),
        (preview.new, preview.revised, preview.unchanged)
    );
    assert_eq!(kernel.observation_count().expect("count"), 2);
    assert!(preview_of(&kernel, &json, &remapped).already_imported());
}

/// Regression: a voided observation is left as it is by an import, even when
/// the file's row changed. The preview must not call that row revised.
#[test]
fn a_preview_leaves_a_voided_row_alone_like_the_import() {
    let (_tmp, mut kernel, revision, rows, _id) = one_checking("void-preview");
    let original = fixture("september.json");
    let first = import(&mut kernel, revision, &original, &rows).expect("first");
    let observation = kernel
        .observation_by_external_id(FEED, PAYROLL_ID)
        .expect("read")
        .expect("payroll");
    let mut tx = kernel.begin_transaction(Some(first.seq)).expect("begin");
    tx.void_observation(&observation.id, "duplicate")
        .expect("void");
    let voided = tx.commit().expect("commit");

    let mut september: serde_json::Value = serde_json::from_str(&original).expect("json");
    september["accounts"][0]["transactions"][0]["description"] =
        serde_json::json!("Example Payroll Corrected");
    september["accounts"][0]["transactions"][0]["description_lines"][0] =
        serde_json::json!("Example Payroll Corrected");
    let changed = september.to_string();

    let preview = preview_of(&kernel, &changed, &rows);
    assert_eq!(
        (preview.new, preview.revised, preview.unchanged),
        (0, 0, 1),
        "a voided observation is neither new nor revised"
    );
    let again = import(&mut kernel, voided.seq, &changed, &rows).expect("again");
    assert_eq!(
        (again.inserted, again.revised, again.unchanged),
        (preview.new, preview.revised, preview.unchanged)
    );
    assert_eq!(kernel.observation_count().expect("count"), 1);
}

#[test]
fn explicit_hint_rows_share_a_last_4_and_refuse_a_repeated_monarch_account() {
    let dir = std::env::temp_dir().join(format!("ya-explicit-hints-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("accounts.toml");
    std::fs::write(
        &path,
        "feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFEED\"\nfeed_name = \"Bank statements\"\n\n[[account]]\nbank = \"cinder\"\nkind = \"card\"\nkey = \"5582\"\nfinancial_account_id = \"01ARZ3NDEKTSV4RRFFQ69GCRD1\"\n",
    )
    .expect("write");
    statement_adapter::ensure_hint_feed(&path, "01ARZ3NDEKTSV4RRFFQ69GFE02").expect("hint feed");
    let explicit = |name: &str, id: &str| statement_adapter::HintAccount {
        last4: Some("5582".to_string()),
        financial_account_id: Some(id.to_string()),
        entity: Some("example-household".to_string()),
        monarch_account: Some(name.to_string()),
        ..Default::default()
    };
    let mut first = explicit("Cinder Visa (...5582)", "01ARZ3NDEKTSV4RRFFQ69GCRD1");
    first.institution = Some("cinder".to_string());
    first.kind = Some("card".to_string());
    statement_adapter::append_hint_account(&path, &first).expect("first explicit");
    statement_adapter::append_hint_account(
        &path,
        &explicit("Ember Rewards (...5582)", "01ARZ3NDEKTSV4RRFFQ69GCRD2"),
    )
    .expect("second explicit shares the last 4");
    // A plain last-4 row may sit beside explicit rows; a second one may not.
    statement_adapter::append_hint_account(
        &path,
        &statement_adapter::HintAccount {
            last4: Some("5582".to_string()),
            financial_account_id: Some("01ARZ3NDEKTSV4RRFFQ69GCRD3".to_string()),
            entity: Some("example-household".to_string()),
            ..Default::default()
        },
    )
    .expect("plain last 4");
    let repeated = statement_adapter::append_hint_account(
        &path,
        &explicit("  cinder visa   (...5582) ", "01ARZ3NDEKTSV4RRFFQ69GCRD2"),
    );
    assert_eq!(repeated.unwrap_err().to_string(), "column=duplicate");
    let config = statement_adapter::load_config(&path).expect("load");
    assert_eq!(config.hint_account.len(), 3);
    assert_eq!(
        config.hint_account[0].monarch_account.as_deref(),
        Some("Cinder Visa (...5582)")
    );
    assert_eq!(
        config.hint_account[0].institution.as_deref(),
        Some("cinder")
    );
    // institution or kind that disagree with the [[account]] row are refused.
    let text = std::fs::read_to_string(&path).expect("read");
    let wrong = text.replace("institution = \"cinder\"", "institution = \"harbor\"");
    std::fs::write(&path, wrong).expect("write wrong");
    assert!(statement_adapter::load_config(&path).is_err());
    // institution without monarch_account is refused.
    std::fs::write(
        &path,
        format!("{text}\n[[hint_account]]\nlast4 = \"3340\"\nfinancial_account_id = \"01ARZ3NDEKTSV4RRFFQ69GSAV1\"\ninstitution = \"harbor\"\nentity = \"example-household\"\n"),
    )
    .expect("write");
    assert!(statement_adapter::load_config(&path).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
