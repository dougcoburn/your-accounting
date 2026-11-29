//! The adapter's schema copies must match the vendored extractor's schemas.
//! tools/bankstmt is a copy of the extractor; re-copy both when it changes.

#[test]
fn schema_1_0_0_matches_vendored_extractor() {
    assert_eq!(
        include_str!("../schema/bank-statement-1.0.0.schema.json"),
        include_str!("../../../../tools/bankstmt/schema/bank-statement-1.0.0.schema.json"),
        "schema/bank-statement-1.0.0.schema.json differs from tools/bankstmt/schema"
    );
}

#[test]
fn schema_1_1_0_matches_vendored_extractor() {
    assert_eq!(
        include_str!("../schema/bank-statement-1.1.0.schema.json"),
        include_str!("../../../../tools/bankstmt/schema/bank-statement-1.1.0.schema.json"),
        "schema/bank-statement-1.1.0.schema.json differs from tools/bankstmt/schema"
    );
}
