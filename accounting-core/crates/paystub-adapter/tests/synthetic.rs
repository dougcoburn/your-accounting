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
    // The earlier stub's remainder leg is printed with `$` and a masked
    // account: still this period's amount and last 4.
    let legs: Vec<(Option<&str>, i64, Option<i64>)> = earlier_recipe
        .deposits
        .iter()
        .map(|d| (d.account_last4.as_deref(), d.amount_minor, d.ytd_minor))
        .collect();
    assert_eq!(
        legs,
        [
            (Some("1111"), 655_00, Some(3_855_00)),
            (Some("2222"), 2_400_00, Some(24_000_00)),
            (Some("3333"), 1_800_00, Some(18_000_00))
        ]
    );
}

/// Two fixed legs plus a remainder tie to Current Period net pay, while the
/// Year To Date legs do not tie to Year To Date net pay (a leg changed or an
/// earlier paper check). Checks use the Current Period column only, so both
/// stubs pass; the Year To Date values are carried, never checked.
#[test]
fn deposits_tie_on_current_period_even_when_year_to_date_does_not() {
    let doc = parse_document(&text(), &LabelMap::defaults()).unwrap();
    for stub in &doc.stubs {
        let recipe = stub.recipe_input.as_ref().expect("recipe-ready");
        let current: i64 = recipe.deposits.iter().map(|d| d.amount_minor).sum();
        assert_eq!(current, recipe.net_pay_minor, "current legs tie to net");
        let ytd: i64 = recipe.deposits.iter().filter_map(|d| d.ytd_minor).sum();
        let ytd_net = recipe.ytd.net_pay_minor.unwrap();
        assert_ne!(ytd, ytd_net, "the fixture's YTD legs deliberately differ");
        assert_eq!(ytd_net - ytd, 2_000_00);
        assert!(stub.issues.is_empty(), "{:?}", stub.issues);
        assert!(
            stub.issues
                .iter()
                .chain(&stub.warnings)
                .all(|f| f.column != Some("ytd")),
            "no check reads Year To Date"
        );
    }
    // A misprinted Year To Date anywhere is still never an issue.
    let text = text()
        .replacen("53410.00", "99999.00", 1)
        .replacen("94400.00", "11111.00", 1)
        .replacen("26400.00", "1.00", 1);
    let doc = parse_document(&text, &LabelMap::defaults()).unwrap();
    assert!(doc.warnings.is_empty());
    assert!(doc
        .stubs
        .iter()
        .all(|s| s.issues.is_empty() && s.recipe_ready()));
}

/// The later stub's distribution block replaced with `block`.
fn with_distribution(block: &str) -> String {
    let text = text();
    let start = text.find("  Direct Deposit Net Check").unwrap();
    let end = text[start..].find("\n\n").unwrap() + start;
    format!("{}{}{}", &text[..start], block, &text[end..])
}

/// This period's legs (last 4, amount), issue codes and warning codes.
type Legs = (
    Vec<(Option<String>, i64)>,
    Vec<&'static str>,
    Vec<&'static str>,
);

fn current_legs(text: &str) -> Legs {
    let doc = parse_document(text, &LabelMap::defaults()).unwrap();
    let stub = &doc.stubs[0];
    let legs = stub
        .lines
        .iter()
        .filter(|l| l.line.section == Section::Distribution && l.line.current_minor.is_some())
        .map(|l| (l.line.account_last4.clone(), l.line.current_minor.unwrap()))
        .collect();
    (
        legs,
        stub.issues.iter().map(|f| f.code).collect(),
        stub.warnings.iter().map(|f| f.code).collect(),
    )
}

fn expected_legs() -> Vec<(Option<String>, i64)> {
    vec![
        (Some("1111".to_string()), 1_355_00),
        (Some("2222".to_string()), 2_400_00),
        (Some("3333".to_string()), 1_800_00),
    ]
}

#[test]
fn a_wrapped_remainder_row_is_read_whole() {
    // Label alone on one line, its amounts on the next.
    let (legs, issues, warnings) = current_legs(&with_distribution(
        "  Direct Deposit\n  Net Check\n                     1355.00     5210.00 A/C:1111\n  Direct Dep. Distribution 1      2400.00    26400.00 A/C:2222\n  Direct Dep. Distribution 2      1800.00    19800.00 A/C:3333",
    ));
    assert_eq!(legs, expected_legs());
    assert!(
        issues.is_empty() && warnings.is_empty(),
        "{issues:?} {warnings:?}"
    );
    // Amounts first, label after.
    let (legs, issues, warnings) = current_legs(&with_distribution(
        "                     1355.00     5210.00 A/C:1111\n  Direct Deposit Net Check\n  Direct Dep. Distribution 1      2400.00    26400.00 A/C:2222\n  Direct Dep. Distribution 2      1800.00    19800.00 A/C:3333",
    ));
    assert_eq!(legs, expected_legs());
    assert!(
        issues.is_empty() && warnings.is_empty(),
        "{issues:?} {warnings:?}"
    );
    // The small-font A/C pushed onto its own line.
    let (legs, issues, warnings) = current_legs(&with_distribution(
        "  Direct Deposit Net Check        1355.00     5210.00\n                                                   A/C:1111\n  Direct Dep. Distribution 1      2400.00    26400.00 A/C:2222\n  Direct Dep. Distribution 2      1800.00    19800.00 A/C:3333",
    ));
    assert_eq!(legs, expected_legs());
    assert!(
        issues.is_empty() && warnings.is_empty(),
        "{issues:?} {warnings:?}"
    );
}

#[test]
fn remainder_label_and_amount_variants_still_tie() {
    for remainder in [
        "  Net Check                       1355.00     5210.00 A/C:1111",
        "  Balance                       $1,355.00   $5,210.00 A/C:****1111",
        "  Checking 2                    $ 1355.00   $ 5210.00 A/C: xxxx1111",
        "  Direct Deposit Net Check        1355.00     5210.00   100% A/C:...1111",
    ] {
        let block = format!(
            "{remainder}\n  Direct Dep. Distribution 1      2400.00    26400.00 A/C:2222\n  Direct Dep. Distribution 2      1800.00    19800.00 A/C:3333"
        );
        let (legs, issues, warnings) = current_legs(&with_distribution(&block));
        assert_eq!(legs, expected_legs(), "{remainder}");
        assert!(
            issues.is_empty() && warnings.is_empty(),
            "{remainder}: {issues:?} {warnings:?}"
        );
    }
}

#[test]
fn a_year_to_date_only_distribution_row_is_not_a_leg() {
    // An account that received deposits earlier in the year shows a Year To
    // Date amount only. It is not part of this paycheck.
    let (legs, issues, warnings) = current_legs(&with_distribution(
        "  Direct Deposit Net Check        1355.00     5210.00 A/C:1111\n  Direct Dep. Distribution 1      2400.00    26400.00 A/C:2222\n  Direct Dep. Distribution 2      1800.00    19800.00 A/C:3333\n  Direct Dep. Distribution 3                  2000.00 A/C:4444",
    ));
    assert_eq!(legs, expected_legs());
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(warnings, ["ytd_only_distribution_row"]);
}

#[test]
fn a_leg_read_from_the_wrong_column_fails_the_check() {
    // If a fixed leg's Year To Date were taken as its current amount, the
    // legs would not tie: the check catches it.
    let (_, issues, _) = current_legs(&with_distribution(
        "  Direct Deposit Net Check        1355.00     5210.00 A/C:1111\n  Direct Dep. Distribution 1     26400.00    26400.00 A/C:2222\n  Direct Dep. Distribution 2      1800.00    19800.00 A/C:3333",
    ));
    assert_eq!(issues, ["deposits_do_not_sum_to_net"]);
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
    // The earlier stub is unaffected.
    assert!(doc.stubs[1].recipe_ready());

    // A deposit leg off by itself.
    let text = self::text().replacen("2400.00    26400.00", "2300.00    26400.00", 1);
    let doc = parse_document(&text, &LabelMap::defaults()).unwrap();
    assert_eq!(doc.stubs[0].issues[0].code, "deposits_do_not_sum_to_net");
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
