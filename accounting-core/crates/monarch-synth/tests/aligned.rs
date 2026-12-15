//! The aligned September–November pair stays byte-for-byte with the generator,
//! and the paystubs are recipe-ready or blocked as the key's notes say.

use std::fs;

use paystub_adapter::{parse_document, LabelMap, DEFAULT_LABELS};
use serde_json::Value;

use monarch_synth::{aligned_files, default_aligned_dir, execute, row_ref};

#[test]
fn aligned_files_match_the_generator_and_the_key_schema() {
    assert_eq!(
        execute(["--aligned", "--check"]).expect("check"),
        0,
        "run monarch-synth --aligned to refresh fixtures/review/aligned"
    );
    let dir = default_aligned_dir();
    for (name, body) in aligned_files() {
        let found = fs::read_to_string(dir.join(&name)).unwrap_or_default();
        assert_eq!(found, body, "{name}");
    }

    let csv = fs::read_to_string(dir.join("monarch.csv")).expect("csv");
    assert!(csv.starts_with("# synthetic\n"));
    let mut ids = Vec::new();
    for line in csv.lines().skip(2) {
        let id = line.rsplit(',').next().expect("id");
        ids.push(id.to_string());
        let reference = row_ref(id);
        assert_eq!(reference.len(), 16);
        assert!(reference.chars().all(|ch| ch.is_ascii_hexdigit()));
    }
    assert_eq!(ids.len(), 19);

    let key: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("key.json")).unwrap()).unwrap();
    assert_eq!(key["_synthetic"], true);
    assert_eq!(key["schema"], "ya-review-key/1");
    assert_eq!(key["month"], "2025-10");
    assert_eq!(key["totals"]["monarch_rows"], 15);
    assert_eq!(key["totals"]["grouped_rows"], 12);
    assert_eq!(key["totals"]["ungrouped_rows"], 1);
    assert_eq!(key["totals"]["groups"], 8);
    assert_eq!(key["totals"]["expected_unmatched_rows"], 3);
    assert_eq!(key["totals"]["statement_lines"], 11);
    let groups = key["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 8);
    assert_eq!(groups[2]["ambiguous_ok"], true);
    assert_eq!(groups[3]["ambiguous_ok"], false);
    assert_eq!(groups[0]["partial"]["direction"], "prior");
    assert_eq!(groups[5]["partial"]["direction"], "later");
    assert_eq!(groups[6]["deferred"], true);
    assert_eq!(groups[6]["recipe"], "reimbursement");
    // g08 declares its three rows as one split hint; the others omit splits.
    assert_eq!(groups[7]["recipe"], "card_purchase");
    assert_eq!(
        groups[7]["splits"],
        Value::Array(vec![groups[7]["rows"].clone()])
    );
    assert_eq!(groups[7]["rows"].as_array().unwrap().len(), 3);
    assert!(groups[..7]
        .iter()
        .all(|group| group.get("splits").is_none()));

    let mut refs = Vec::new();
    for group in groups {
        for reference in group["rows"].as_array().unwrap() {
            refs.push(reference.as_str().unwrap().to_string());
        }
    }
    for row in key["rows"].as_array().unwrap() {
        refs.push(row["ref"].as_str().unwrap().to_string());
        assert!(matches!(
            row["expected_unmatched"].as_str(),
            Some("pending" | "outside_period" | "no_statement")
        ));
    }
    for row in key["ungrouped"].as_array().unwrap() {
        refs.push(row["ref"].as_str().unwrap().to_string());
        assert_eq!(row["expect"], "unassigned");
    }
    let computed: Vec<String> = ids.iter().map(|id| row_ref(id)).collect();
    // The September purchase that the refund links later is imported and is
    // not an October key row.
    let outside_key = computed
        .iter()
        .filter(|reference| !refs.contains(reference))
        .count();
    assert_eq!(outside_key, 1);
    for reference in &refs {
        assert!(computed.contains(reference), "{reference}");
    }

    for name in ["september.json", "october.json", "november.json"] {
        let doc: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("statements").join(name)).unwrap())
                .unwrap();
        assert_eq!(doc["_synthetic"], true);
        assert_eq!(doc["schema_version"], "1.1.0");
        for account in doc["accounts"].as_array().unwrap() {
            let kind = account["account"]["kind"].as_str().unwrap();
            let opening = minor(account["summary"]["beginning_balance"].as_str().unwrap());
            let closing = minor(account["summary"]["ending_balance"].as_str().unwrap());
            let mut movement = 0;
            for txn in account["transactions"].as_array().unwrap() {
                let amount = minor(txn["amount"].as_str().unwrap());
                movement += if txn["direction"] == "credit" {
                    amount
                } else {
                    -amount
                };
                let id = txn["transaction_id"].as_str().unwrap();
                assert_eq!(id.len(), 32);
            }
            let expected = match kind {
                "deposit" => opening + movement,
                "card" => opening - movement,
                _ => panic!("kind"),
            };
            assert_eq!(closing, expected, "{name} {kind}");
        }
    }

    let map = LabelMap::parse(DEFAULT_LABELS).expect("labels");
    let mapped = parse_document(
        &fs::read_to_string(dir.join("paystubs/mapped.txt")).unwrap(),
        &map,
    )
    .expect("mapped");
    assert_eq!(mapped.stubs.len(), 1);
    assert!(mapped.stubs[0].recipe_ready());
    assert_eq!(
        mapped.stubs[0]
            .recipe_input
            .as_ref()
            .unwrap()
            .deposits
            .len(),
        3
    );
    let unmapped = parse_document(
        &fs::read_to_string(dir.join("paystubs/unmapped.txt")).unwrap(),
        &map,
    )
    .expect("unmapped");
    assert!(!unmapped.stubs[0].recipe_ready());
    assert!(unmapped.stubs[0]
        .warnings
        .iter()
        .any(|finding| finding.code == "unmapped_label"));
}

fn minor(text: &str) -> i64 {
    let (dollars, cents) = text.split_once('.').unwrap();
    dollars.parse::<i64>().unwrap() * 100 + cents.parse::<i64>().unwrap()
}
