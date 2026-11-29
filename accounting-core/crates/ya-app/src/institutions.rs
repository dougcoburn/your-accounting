//! Public display names for the `bank` slugs the statement extractor
//! (`tools/bankstmt`) emits. Used to pre-fill `institution` when an agent
//! creates an account from a statement section; the owner still confirms
//! it. Public institution names only.

/// `(bank slug, display name)`, sorted by slug.
pub const INSTITUTIONS: &[(&str, &str)] = &[
    ("afcu", "America First Credit Union"),
    ("amex", "American Express"),
    ("chase", "Chase"),
    ("citi", "Citi"),
    ("elan", "Elan Financial Services"),
    // The synthetic fixtures' bank.
    ("example", "Example Bank"),
    ("fidelity", "Fidelity Investments"),
    ("healthequity", "HealthEquity"),
    ("kasteel", "Kasteel Property Management"),
    ("morgan_stanley", "Morgan Stanley"),
    ("mrcooper", "Mr. Cooper"),
    ("paypal", "PayPal"),
    ("phh", "PHH Mortgage"),
];

/// The display name for a statement's `bank` slug, if known.
pub fn institution_for(bank: &str) -> Option<&'static str> {
    INSTITUTIONS
        .iter()
        .find(|(slug, _)| *slug == bank)
        .map(|(_, name)| *name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_and_unknown_slugs() {
        assert_eq!(institution_for("afcu"), Some("America First Credit Union"));
        assert_eq!(institution_for("nope"), None);
        let mut slugs: Vec<&str> = INSTITUTIONS.iter().map(|(slug, _)| *slug).collect();
        let sorted = {
            let mut copy = slugs.clone();
            copy.sort_unstable();
            copy
        };
        assert_eq!(slugs, sorted);
        slugs.dedup();
        assert_eq!(slugs.len(), INSTITUTIONS.len());
    }

    /// Every parser in the vendored extractor has a display name here.
    #[test]
    fn covers_every_extractor_bank() {
        let parsers = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tools/bankstmt/src/bankstmt/parsers");
        let Ok(entries) = std::fs::read_dir(&parsers) else {
            return;
        };
        for entry in entries.flatten() {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            for line in text.lines() {
                if let Some(rest) = line.trim().strip_prefix("BANK = \"") {
                    let slug = rest.trim_end_matches('"');
                    assert!(
                        institution_for(slug).is_some(),
                        "no display name for {slug}"
                    );
                }
            }
        }
    }
}
