//! The synthetic two-stub fixture (fixtures/paystubs) parsed end to end.
//! Synthetic data only.

use std::fs;
use std::path::PathBuf;

use paystub_adapter::{
    extract_text, looks_like_paystub, parse_document, parse_stubs, LabelMap, Section,
};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/paystubs")
}

fn text() -> String {
    fs::read_to_string(fixtures().join("synthetic-paystub.txt")).unwrap()
}

#[test]
fn both_stubs_parse_newest_first_and_add_up() {
    let text = text();
    assert!(looks_like_paystub(&text));
    let doc = parse_document(&text, &LabelMap::defaults()).unwrap();
    assert_eq!(doc.stubs.len(), 2);
    assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
    let later = &doc.stubs[0];
    let earlier = &doc.stubs[1];
    assert_eq!(later.printed.page, 1);
    assert_eq!(later.printed.pay_date, "2024-06-28");
    assert_eq!(later.printed.period_start, "2024-06-16");
    assert_eq!(later.printed.period_end, "2024-06-30");
    assert_eq!(
        later.printed.processed_on.as_deref(),
        Some("2024-06-26T08:00:00")
    );
    assert_eq!(
        earlier.printed.processed_on.as_deref(),
        Some("2024-06-12T08:00:00")
    );
    assert_eq!(later.printed.voucher.as_deref(), Some("1002DD"));
    assert_eq!(later.printed.pay_basis.as_deref(), Some("Salary"));
    assert_eq!(earlier.printed.pay_date, "2024-06-14");
    assert_ne!(later.printed.identity, earlier.printed.identity);
    for stub in &doc.stubs {
        assert!(stub.issues.is_empty(), "{:?}", stub.issues);
        assert!(stub.warnings.is_empty(), "{:?}", stub.warnings);
        assert!(stub.recipe_ready());
    }

    let recipe = later.recipe_input.as_ref().unwrap();
    assert_eq!(recipe.recipe, "paycheck_gross_to_net");
    assert_eq!(recipe.effective_date, "2024-06-28");
    assert_eq!(recipe.gross_minor, 8_400_00);
    assert_eq!(recipe.net_pay_minor, 5_555_00);
    assert_eq!(recipe.pre_tax_401k_minor, 800_00);
    assert_eq!(recipe.roth_401k_minor, 200_00);
    assert_eq!(recipe.hsa_employee_minor, 100_00);
    // The employer HSA memo is captured in its own slot ...
    assert_eq!(recipe.hsa_employer_minor, 350_00);
    // ... and is not among the other employer-paid items.
    let employer: Vec<&str> = recipe
        .employer_paid
        .iter()
        .map(|a| a.label.as_str())
        .collect();
    assert_eq!(
        employer,
        [
            "ER AD&D Life Memo",
            "ER Dental Memo",
            "ER Long Term Disability",
            "ER Medical Memo",
            "ER Short Term Disability"
        ]
    );
    let taxes: Vec<(&str, Option<&str>, i64)> = recipe
        .taxes
        .iter()
        .map(|t| {
            (
                t.role.as_deref().unwrap(),
                t.filing_status.as_deref(),
                t.amount_minor,
            )
        })
        .collect();
    assert_eq!(
        taxes,
        [
            ("tax_federal", Some("M"), 1_200_00),
            ("tax_medicare", None, 120_00),
            // A 0.00 Social Security line stays, with its year to date.
            ("tax_social_security", None, 0),
            ("tax_state", Some("S/0"), 400_00),
        ]
    );
    assert_eq!(recipe.taxes[2].ytd_minor, Some(10_000_00));
    let benefits: Vec<(&str, i64)> = recipe
        .benefit_deductions
        .iter()
        .map(|b| (b.label.as_str(), b.amount_minor))
        .collect();
    assert_eq!(
        benefits,
        [
            ("Accident High EE", 0),
            ("Vision", 10_00),
            ("Voluntary Life", 15_00)
        ]
    );
    let legs: Vec<(Option<&str>, i64)> = recipe
        .deposits
        .iter()
        .map(|d| (d.account_last4.as_deref(), d.amount_minor))
        .collect();
    assert_eq!(
        legs,
        [
            (Some("1111"), 1_355_00),
            (Some("2222"), 2_400_00),
            (Some("3333"), 1_800_00)
        ]
    );
    assert_eq!(recipe.ytd.gross_minor, Some(94_400_00));
    assert_eq!(recipe.ytd.net_pay_minor, Some(53_410_00));
    assert_eq!(recipe.ytd.hsa_employer_minor, 3_850_00);
    assert_eq!(recipe.ytd.taxes_minor, Some(28_980_00));

    let pto = later
        .lines
        .iter()
        .find(|l| l.line.section == Section::Accrual)
        .unwrap();
    assert_eq!(pto.line.current_minor, None);
    assert_eq!(pto.line.ytd_minor, Some(-40_00));
    assert_eq!(pto.line.extra, vec![0, -40_00]);
    assert_eq!(pto.role.as_deref(), Some("accrual_hours"));

    let earlier_recipe = earlier.recipe_input.as_ref().unwrap();
    assert_eq!(earlier_recipe.net_pay_minor, 4_855_00);
    assert_eq!(earlier_recipe.taxes[2].amount_minor, 500_00);
}

#[test]
fn the_printed_stub_keeps_no_identity_text() {
    let stubs = parse_stubs(&text()).unwrap();
    let json = serde_json::to_string(&stubs).unwrap();
    for word in [
        "ACME",
        "Acme",
        "EMPLOYEE",
        "Example Employee",
        "E100",
        "Z9Y88",
        "MAIN STREET",
        "ENG",
    ] {
        assert!(!json.contains(word), "{word} kept");
    }
    // Content hashes are stable and differ per stub.
    assert_eq!(
        stubs[0].content_hash(),
        parse_stubs(&text()).unwrap()[0].content_hash()
    );
    assert_ne!(stubs[0].content_hash(), stubs[1].content_hash());
}

#[test]
fn a_remapped_label_and_an_unknown_label() {
    // The employer's real Roth label differs from the hypothesized one.
    let text = text().replace("Roth 401k %", "401k Roth Pct");
    let doc = parse_document(&text, &LabelMap::defaults()).unwrap();
    let stub = &doc.stubs[0];
    assert!(stub.issues.is_empty());
    assert!(!stub.recipe_ready());
    let warning = &stub.warnings[0];
    assert_eq!(warning.code, "unmapped_label");
    assert_eq!(warning.section, Some("deductions"));
    assert_eq!(warning.label.as_deref(), Some("401k Roth Pct"));

    let dir = std::env::temp_dir().join(format!("paystub-map-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("paystub-labels.toml");
    fs::write(&path, "[deductions]\n\"401k Roth Pct\" = \"roth_401k\"\n").unwrap();
    let map = LabelMap::load(&path).unwrap();
    let doc = parse_document(&text, &map).unwrap();
    assert!(doc.stubs[0].recipe_ready());
    assert_eq!(
        doc.stubs[0].recipe_input.as_ref().unwrap().roth_401k_minor,
        200_00
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn failures_are_issues_not_silence() {
    // Net pay misprinted: gross - taxes - deductions and the deposit legs
    // both disagree with it.
    let text = text().replacen("5555.00", "5550.00", 1);
    let doc = parse_document(&text, &LabelMap::defaults()).unwrap();
    let stub = &doc.stubs[0];
    let codes: Vec<(&str, Option<&str>)> = stub.issues.iter().map(|i| (i.code, i.column)).collect();
    assert_eq!(
        codes,
        [
            ("net_pay_mismatch", Some("current")),
            ("deposits_do_not_sum_to_net", Some("current"))
        ]
    );
    assert_eq!(stub.issues[0].expected_minor, Some(5_555_00));
    assert_eq!(stub.issues[0].printed_minor, Some(5_550_00));
    assert!(!stub.recipe_ready());
    // The earlier stub is unaffected; the YTD continuity check notices
    // nothing because only the current column changed.
    assert!(doc.stubs[1].recipe_ready());

    // A deposit leg off by itself.
    let text = self::text().replacen("2400.00    26400.00", "2300.00    26400.00", 1);
    let doc = parse_document(&text, &LabelMap::defaults()).unwrap();
    assert_eq!(doc.stubs[0].issues[0].code, "deposits_do_not_sum_to_net");

    // A missing stub between two in the file shows as a YTD gap warning.
    let text = self::text().replacen("94400.00", "94500.00", 1);
    let doc = parse_document(&text, &LabelMap::defaults()).unwrap();
    assert!(doc.warnings.iter().any(|w| w.code == "ytd_gap"));
}

#[test]
fn not_a_paystub_and_missing_fields() {
    assert!(parse_stubs("Statement period\n").is_err());
    let text = text().replace("Pay Date:          06/28/2024", "Pay Date:");
    let err = parse_stubs(&text).unwrap_err();
    assert_eq!(
        err.to_string(),
        "column=paystub_field page=1 field=pay_date missing or unreadable"
    );
}

/// The committed PDF through the real pdftotext, when it is installed.
#[test]
fn real_pdftotext_matches_the_committed_text() {
    let command = vec!["pdftotext".to_string()];
    match extract_text(&command, &fixtures().join("synthetic-paystub.pdf")) {
        Ok(text) => {
            let doc = parse_document(&text, &LabelMap::defaults()).unwrap();
            assert_eq!(doc.stubs.len(), 2);
            assert!(doc.stubs.iter().all(|s| s.recipe_ready()));
        }
        Err(paystub_adapter::PaystubError::MissingTool) => {
            eprintln!("pdftotext not installed; skipped");
        }
        Err(other) => panic!("{other}"),
    }
}
