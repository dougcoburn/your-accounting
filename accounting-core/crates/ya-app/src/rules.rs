//! Minimal saved rules (slice 8, recipe-review-loop-plan item 8).
//!
//! A saved rule is made from one committed group. It remembers the recipe type,
//! the scope (this account with a description pattern, this account, or this
//! account pair from the outflow account to the inflow account), and the
//! category the group posted to, if the recipe has a Category slot. The
//! description condition is a case-insensitive regular expression the reviewer
//! types; it is matched in memory against the normalized description (lowercase,
//! single spaces) and only the pattern is stored, never a description. A later
//! suggestion of the same recipe type in the same scope is proposed with the
//! rule: the category is pre-filled and the tier can reach T1 (UX H3). A rule
//! only pre-fills; it never commits. A narrower matching rule overrides a
//! broader one. Rules at the same specificity that name different categories
//! conflict: the group is flagged, nothing is pre-filled, and the categories
//! those rules name are offered first in the category picker. Hit counts grow
//! when a group a rule proposed is committed with the rule's category.
//!
//! Everything here is pure; registry.rs stores rules, review.rs applies them.
//! Rules hold ids and typed patterns only: no descriptions, no amounts.

use accounting_recipes::v2::{contract, PAYCHECK};
use paystub_adapter::parse::sha256_hex;
use regex::{Regex, RegexBuilder};

use crate::paycheck::instance_id;

/// A description pattern is at most this many characters.
pub const MAX_PATTERN_CHARS: usize = 200;

/// Compiled-program size cap for a pattern (bytes). Matching is linear time.
pub const PATTERN_SIZE_LIMIT: usize = 100_000;

/// Where a rule applies. Narrowest first: this account with a description
/// pattern, this account, or (for two-account groups) this account pair.
/// Recipe-type and global scopes are later work (UX 4.8).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Every member is on this account and its description matches the pattern.
    AccountRegex {
        account_id: String,
        description_regex: String,
    },
    /// Every member is on this financial account.
    Account { account_id: String },
    /// One outflow member on from, one inflow member on to.
    AccountPair { from: String, to: String },
}

impl Scope {
    /// The scope code used in forms and on the Rules list.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::AccountRegex { .. } => "account_regex",
            Self::Account { .. } => "account",
            Self::AccountPair { .. } => "account_pair",
        }
    }

    pub fn accounts(&self) -> Vec<&str> {
        match self {
            Self::AccountRegex { account_id, .. } | Self::Account { account_id } => {
                vec![account_id.as_str()]
            }
            Self::AccountPair { from, to } => vec![from.as_str(), to.as_str()],
        }
    }

    pub fn description_regex(&self) -> Option<&str> {
        match self {
            Self::AccountRegex {
                description_regex, ..
            } => Some(description_regex),
            _ => None,
        }
    }

    /// Higher is narrower. A narrower matching rule overrides a broader one.
    pub fn specificity(&self) -> u8 {
        match self {
            Self::Account { .. } => 1,
            Self::AccountRegex { .. } | Self::AccountPair { .. } => 2,
        }
    }
}

/// The text a description pattern is matched against: lowercase, whitespace
/// collapsed to single spaces, trimmed.
pub fn normalize_description(raw: &str) -> String {
    raw.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Validate and compile a typed pattern. Case-insensitive, linear-time, at most
/// MAX_PATTERN_CHARS characters, and a bounded program size. The error is a
/// code for the form: rule_regex_empty, rule_regex_long or rule_regex_invalid.
pub fn compile_pattern(raw: &str) -> Result<Regex, &'static str> {
    let pattern = raw.trim();
    if pattern.is_empty() {
        return Err("rule_regex_empty");
    }
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        return Err("rule_regex_long");
    }
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(PATTERN_SIZE_LIMIT)
        .dfa_size_limit(PATTERN_SIZE_LIMIT * 10)
        .build()
        .map_err(|_| "rule_regex_invalid")
}

/// A group member as a rule sees it: account, direction and the normalized
/// description (in memory only; it is never stored, logged or rendered).
#[derive(Clone, PartialEq, Eq)]
pub struct RuleMember {
    pub account_id: String,
    pub direction: String,
    pub description: Option<String>,
}

impl std::fmt::Debug for RuleMember {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuleMember")
            .field("account_id", &self.account_id)
            .field("direction", &self.direction)
            .field(
                "description",
                &self.description.as_ref().map(|_| "(hidden)"),
            )
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRule {
    pub id: String,
    pub recipe_id: String,
    pub scope: Scope,
    /// The category the rule pre-fills, for a recipe with a Category slot.
    pub category_id: Option<String>,
    /// The committed settlement group the rule was made from.
    pub source_group_id: String,
    pub created_at: String,
    pub hits: i64,
    pub last_used_at: Option<String>,
}

/// The scope a group has by default: its one account, or the directed pair.
/// Anything else has no rule scope yet.
pub fn default_scope(members: &[RuleMember]) -> Result<Scope, &'static str> {
    let mut accounts: Vec<&str> = members.iter().map(|m| m.account_id.as_str()).collect();
    accounts.sort();
    accounts.dedup();
    if members.is_empty() || accounts.iter().any(|a| a.is_empty()) {
        return Err("rule_scope");
    }
    match (accounts.as_slice(), members) {
        ([one], _) => Ok(Scope::Account {
            account_id: one.to_string(),
        }),
        ([_, _], [a, b]) => {
            let (out, inn) = match (a.direction.as_str(), b.direction.as_str()) {
                ("outflow", "inflow") => (a, b),
                ("inflow", "outflow") => (b, a),
                _ => return Err("rule_scope"),
            };
            Ok(Scope::AccountPair {
                from: out.account_id.clone(),
                to: inn.account_id.clone(),
            })
        }
        _ => Err("rule_scope"),
    }
}

/// A stable rule id from what the rule says, so the same rule is never saved
/// twice and two patterns on one account get two ids. Rules without a pattern
/// keep the ids they had before description patterns existed.
pub fn rule_id(
    entity_id: &str,
    recipe_id: &str,
    scope: &Scope,
    category_id: Option<&str>,
) -> String {
    let mut accounts = scope.accounts().join(">");
    if let Some(pattern) = scope.description_regex() {
        accounts.push('\0');
        accounts.push_str(pattern);
    }
    instance_id(&sha256_hex(
        format!(
            "ya-rule/1\0{entity_id}\0{recipe_id}\0{}\0{accounts}\0{}",
            scope.kind(),
            category_id.unwrap_or("")
        )
        .as_bytes(),
    ))
}

/// How the reviewer scoped a rule on the Make a rule form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeChoice<'a> {
    /// The group's own account, or its account pair.
    Default,
    /// This account + a description pattern (single-account groups only).
    Regex(&'a str),
}

/// The rule a committed group explains, at the chosen scope. A pattern must be
/// valid and must match every member of the group it was made from, so the rule
/// explains the verdict. Paychecks use recipe defaults instead.
pub fn rule_from_group(
    entity_id: &str,
    recipe_id: &str,
    members: &[RuleMember],
    choice: ScopeChoice<'_>,
    category_id: Option<&str>,
    needs_category: bool,
    source_group_id: &str,
) -> Result<SavedRule, &'static str> {
    if recipe_id == PAYCHECK || contract(recipe_id).is_none() {
        return Err("rule_recipe");
    }
    let category_id = category_id.filter(|c| !c.is_empty());
    if needs_category && category_id.is_none() {
        return Err("rule_category");
    }
    let category_id = if needs_category { category_id } else { None };
    let scope = match (choice, default_scope(members)?) {
        (ScopeChoice::Default, scope) => scope,
        (ScopeChoice::Regex(raw), Scope::Account { account_id }) => {
            let regex = compile_pattern(raw)?;
            if !members
                .iter()
                .all(|m| m.description.as_deref().is_some_and(|d| regex.is_match(d)))
            {
                return Err("rule_regex_nomatch");
            }
            Scope::AccountRegex {
                account_id,
                description_regex: raw.trim().to_string(),
            }
        }
        (ScopeChoice::Regex(_), _) => return Err("rule_scope"),
    };
    Ok(SavedRule {
        id: rule_id(entity_id, recipe_id, &scope, category_id),
        recipe_id: recipe_id.to_string(),
        scope,
        category_id: category_id.map(str::to_string),
        source_group_id: source_group_id.to_string(),
        created_at: String::new(),
        hits: 0,
        last_used_at: None,
    })
}

/// What the saved rules say about one suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleHit {
    None,
    /// Every matching rule agrees; category is the pre-fill, if any.
    One {
        rule_ids: Vec<String>,
        category_id: Option<String>,
    },
    /// Matching rules name different categories. Nothing is pre-filled; the
    /// categories they name are offered first in the picker.
    Conflict {
        rule_ids: Vec<String>,
        categories: Vec<String>,
    },
}

/// The saved rules with their patterns compiled once. A stored pattern that no
/// longer compiles never matches.
pub struct RuleSet<'a> {
    rules: Vec<(&'a SavedRule, Option<Regex>)>,
}

impl<'a> RuleSet<'a> {
    pub fn new(rules: &'a [SavedRule]) -> Self {
        Self {
            rules: rules
                .iter()
                .map(|rule| {
                    let regex = rule
                        .scope
                        .description_regex()
                        .and_then(|pattern| compile_pattern(pattern).ok());
                    (rule, regex)
                })
                .collect(),
        }
    }

    /// Rules of the same recipe type that apply to the group. The narrowest
    /// specificity with any matching rule decides: a pattern rule overrides an
    /// account rule even when they disagree. Rules at that specificity that
    /// name different categories conflict.
    pub fn evaluate(&self, recipe_id: &str, members: &[RuleMember]) -> RuleHit {
        let Ok(default) = default_scope(members) else {
            return RuleHit::None;
        };
        let applies = |rule: &SavedRule, regex: &Option<Regex>| -> bool {
            rule.recipe_id == recipe_id
                && match (&rule.scope, &default) {
                    (Scope::AccountPair { .. }, Scope::AccountPair { .. })
                    | (Scope::Account { .. }, Scope::Account { .. }) => rule.scope == default,
                    (
                        Scope::AccountRegex { account_id, .. },
                        Scope::Account {
                            account_id: group_account,
                        },
                    ) => {
                        account_id == group_account
                            && regex.as_ref().is_some_and(|re| {
                                members.iter().all(|m| {
                                    m.description.as_deref().is_some_and(|d| re.is_match(d))
                                })
                            })
                    }
                    _ => false,
                }
        };
        let matching: Vec<&SavedRule> = self
            .rules
            .iter()
            .filter(|(rule, regex)| applies(rule, regex))
            .map(|(rule, _)| *rule)
            .collect();
        let Some(best) = matching.iter().map(|r| r.scope.specificity()).max() else {
            return RuleHit::None;
        };
        // A pair group only ever meets pair rules, so equal specificity means one kind.
        let mut winners: Vec<&SavedRule> = matching
            .into_iter()
            .filter(|rule| rule.scope.specificity() == best)
            .collect();
        winners.sort_by(|a, b| a.id.cmp(&b.id));
        decide(&winners)
    }
}

/// One category (or none) is agreement; different ones are a conflict that
/// lists each named category once, in rule id order.
fn decide(winners: &[&SavedRule]) -> RuleHit {
    let rule_ids: Vec<String> = winners.iter().map(|rule| rule.id.clone()).collect();
    let mut distinct: Vec<Option<&str>> = Vec::new();
    for rule in winners {
        if !distinct.contains(&rule.category_id.as_deref()) {
            distinct.push(rule.category_id.as_deref());
        }
    }
    match distinct.as_slice() {
        [one] => RuleHit::One {
            rule_ids,
            category_id: one.map(str::to_string),
        },
        _ => RuleHit::Conflict {
            rule_ids,
            categories: distinct
                .iter()
                .filter_map(|c| c.map(str::to_string))
                .collect(),
        },
    }
}

/// Did a Commit use the rule's effect? Only then does it count as a hit.
pub fn counts_as_hit(rule_category: Option<&str>, used_category: Option<&str>) -> bool {
    rule_category.is_none() || rule_category == used_category
}

/// The rules a Commit counts a hit for: of the rules that proposed the group,
/// those whose category the reviewer used (a rule with no category effect
/// always counts).
pub fn hit_rule_ids(proposed: &[&SavedRule], used_category: Option<&str>) -> Vec<String> {
    proposed
        .iter()
        .filter(|rule| counts_as_hit(rule.category_id.as_deref(), used_category))
        .map(|rule| rule.id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use accounting_kernel::v2::is_ulid;
    use accounting_recipes::v2::{CARD_PURCHASE, TRANSFER};

    fn m(account: &str, direction: &str) -> RuleMember {
        RuleMember {
            account_id: account.to_string(),
            direction: direction.to_string(),
            description: None,
        }
    }

    fn shop(account: &str, description: &str) -> RuleMember {
        RuleMember {
            description: Some(normalize_description(description)),
            ..m(account, "outflow")
        }
    }

    fn regex_rule(members: &[RuleMember], pattern: &str, category: &str) -> SavedRule {
        rule_from_group(
            "E",
            CARD_PURCHASE,
            members,
            ScopeChoice::Regex(pattern),
            Some(category),
            true,
            "G",
        )
        .expect("rule")
    }

    fn whole(members: &[RuleMember], category: &str) -> SavedRule {
        rule_from_group(
            "E",
            CARD_PURCHASE,
            members,
            ScopeChoice::Default,
            Some(category),
            true,
            "G",
        )
        .expect("rule")
    }

    fn hit(rules: &[SavedRule], recipe: &str, members: &[RuleMember]) -> RuleHit {
        RuleSet::new(rules).evaluate(recipe, members)
    }

    fn category_of(hit: &RuleHit) -> Option<&str> {
        match hit {
            RuleHit::One { category_id, .. } => category_id.as_deref(),
            _ => None,
        }
    }

    #[test]
    fn normalization_ignores_case_and_spacing() {
        assert_eq!(
            normalize_description("  Acme  FUEL\t#12 \n"),
            "acme fuel #12"
        );
        assert_eq!(normalize_description("Acme\u{a0}Fuel"), "acme fuel");
        assert_eq!(normalize_description(" \t "), "");
    }

    #[test]
    fn patterns_are_validated_and_bounded() {
        assert!(compile_pattern("^acme fuel").is_ok());
        assert!(compile_pattern("  ^ACME FUEL  ")
            .expect("trimmed")
            .is_match("acme fuel 77"));
        assert_eq!(compile_pattern("").err(), Some("rule_regex_empty"));
        assert_eq!(compile_pattern(" \t\n").err(), Some("rule_regex_empty"));
        assert_eq!(
            compile_pattern("(unclosed").err(),
            Some("rule_regex_invalid")
        );
        assert_eq!(compile_pattern("a{2,1}").err(), Some("rule_regex_invalid"));
        assert_eq!(
            compile_pattern("(?<=back)look").err(),
            Some("rule_regex_invalid"),
            "no look-around: linear time"
        );
        let at_cap = "a".repeat(MAX_PATTERN_CHARS);
        assert!(compile_pattern(&at_cap).is_ok());
        assert_eq!(
            compile_pattern(&"a".repeat(MAX_PATTERN_CHARS + 1)).err(),
            Some("rule_regex_long")
        );
        assert_eq!(
            compile_pattern("(\\w{50}){50}").err(),
            Some("rule_regex_invalid"),
            "a pattern that compiles too large is refused"
        );
    }

    #[test]
    fn a_pattern_matches_across_store_numbers_without_case() {
        let re = compile_pattern("^acme fuel").expect("regex");
        for text in ["ACME FUEL 77", "Acme  Fuel 81", "acme fuel #9 anytown"] {
            assert!(re.is_match(&normalize_description(text)), "{text}");
        }
        assert!(!re.is_match(&normalize_description("Acme Grocer 77")));
    }

    #[test]
    fn the_default_scope_is_the_account_or_the_directed_pair() {
        assert_eq!(
            default_scope(&[m("CARD", "outflow")]),
            Ok(Scope::Account {
                account_id: "CARD".into()
            })
        );
        assert_eq!(
            default_scope(&[m("SAV", "inflow"), m("CHK", "outflow")]),
            Ok(Scope::AccountPair {
                from: "CHK".into(),
                to: "SAV".into()
            })
        );
        assert_eq!(default_scope(&[]), Err("rule_scope"));
        assert_eq!(
            default_scope(&[m("A", "outflow"), m("B", "outflow")]),
            Err("rule_scope")
        );
        assert_eq!(
            default_scope(&[m("A", "outflow"), m("B", "inflow"), m("C", "inflow")]),
            Err("rule_scope")
        );
        assert_eq!(default_scope(&[m("", "outflow")]), Err("rule_scope"));
        let pattern = Scope::AccountRegex {
            account_id: "A".into(),
            description_regex: "x".into(),
        };
        assert!(
            pattern.specificity()
                > Scope::Account {
                    account_id: "A".into()
                }
                .specificity()
        );
    }

    #[test]
    fn a_rule_comes_from_a_committed_group_at_a_chosen_scope() {
        let group = [shop("CARD", "Acme Fuel 77")];
        let by_pattern = regex_rule(&group, "^acme fuel", "FUEL");
        assert!(is_ulid(&by_pattern.id), "{}", by_pattern.id);
        assert_eq!(by_pattern.scope.kind(), "account_regex");
        assert_eq!(by_pattern.scope.description_regex(), Some("^acme fuel"));
        let broad = whole(&group, "FUEL");
        assert_eq!(broad.scope.kind(), "account");
        assert_ne!(by_pattern.id, broad.id);
        let stored = regex_rule(&group, "  ^acme fuel ", "FUEL");
        assert_eq!(stored.id, by_pattern.id, "the pattern is stored trimmed");
        assert_eq!(by_pattern.hits, 0);
        // The pattern must explain the group it was made from, and be valid.
        let err = |pattern: &str| {
            rule_from_group(
                "E",
                CARD_PURCHASE,
                &group,
                ScopeChoice::Regex(pattern),
                Some("C"),
                true,
                "G",
            )
            .err()
        };
        assert_eq!(err("^acme grocer"), Some("rule_regex_nomatch"));
        assert_eq!(err(""), Some("rule_regex_empty"));
        assert_eq!(err("("), Some("rule_regex_invalid"));
        assert_eq!(err(&"a".repeat(201)), Some("rule_regex_long"));
        assert_eq!(
            rule_from_group(
                "E",
                CARD_PURCHASE,
                &[m("CARD", "outflow")],
                ScopeChoice::Regex("x"),
                Some("C"),
                true,
                "G"
            )
            .err(),
            Some("rule_regex_nomatch"),
            "a group with no description cannot take a pattern"
        );
        assert_eq!(
            rule_from_group(
                "E",
                TRANSFER,
                &[m("CHK", "outflow"), m("SAV", "inflow")],
                ScopeChoice::Regex("x"),
                None,
                false,
                "G"
            )
            .err(),
            Some("rule_scope"),
            "a pair takes no pattern"
        );
        assert_eq!(
            rule_from_group(
                "E",
                CARD_PURCHASE,
                &group,
                ScopeChoice::Default,
                None,
                true,
                "G"
            )
            .err(),
            Some("rule_category")
        );
        assert_eq!(
            rule_from_group(
                "E",
                PAYCHECK,
                &[m("CHK", "inflow")],
                ScopeChoice::Default,
                None,
                false,
                "G"
            )
            .err(),
            Some("rule_recipe")
        );
        let transfer = rule_from_group(
            "E",
            TRANSFER,
            &[m("CHK", "outflow"), m("SAV", "inflow")],
            ScopeChoice::Default,
            Some("IGNORED"),
            false,
            "G",
        )
        .expect("transfer rule");
        assert_eq!(transfer.category_id, None, "no Category slot, no category");
    }

    #[test]
    fn rule_ids_differ_by_pattern_and_category_and_old_ids_hold() {
        let group = [shop("CARD", "Acme Fuel 77")];
        let a = regex_rule(&group, "^acme fuel", "FUEL");
        let b = regex_rule(&group, "acme", "FUEL");
        let c = regex_rule(&group, "^acme fuel", "AUTO");
        assert_ne!(a.id, b.id, "two patterns on one account");
        assert_ne!(a.id, c.id);
        // Account and pair rules keep the ids they had in the first saved-rules slice.
        let old = whole(&[m("CARD", "outflow")], "GROC");
        assert_eq!(
            old.id,
            instance_id(&sha256_hex(
                b"ya-rule/1\0E\0card_purchase\0account\0CARD\0GROC"
            ))
        );
        let pair = rule_from_group(
            "E",
            TRANSFER,
            &[m("CHK", "outflow"), m("SAV", "inflow")],
            ScopeChoice::Default,
            None,
            false,
            "G",
        )
        .expect("pair");
        assert_eq!(
            pair.id,
            instance_id(&sha256_hex(
                b"ya-rule/1\0E\0transfer\0account_pair\0CHK>SAV\0"
            ))
        );
    }

    #[test]
    fn evaluate_matches_recipe_account_and_pattern_only() {
        let fuel = [shop("CARD", "Acme Fuel 77")];
        let rules = vec![
            regex_rule(&fuel, "^acme fuel", "FUEL"),
            rule_from_group(
                "E",
                TRANSFER,
                &[m("CHK", "outflow"), m("SAV", "inflow")],
                ScopeChoice::Default,
                None,
                false,
                "G",
            )
            .expect("pair"),
        ];
        assert_eq!(
            category_of(&hit(&rules, CARD_PURCHASE, &[shop("CARD", "ACME FUEL 81")])),
            Some("FUEL")
        );
        assert_eq!(
            hit(&rules, CARD_PURCHASE, &[shop("CARD", "Acme Grocer")]),
            RuleHit::None
        );
        assert_eq!(
            hit(&rules, CARD_PURCHASE, &[m("CARD", "outflow")]),
            RuleHit::None,
            "no description"
        );
        assert_eq!(
            hit(&rules, CARD_PURCHASE, &[shop("CARD2", "Acme Fuel 77")]),
            RuleHit::None
        );
        assert_eq!(hit(&rules, "recurring_bill", &fuel), RuleHit::None);
        assert!(matches!(
            hit(&rules, TRANSFER, &[m("SAV", "inflow"), m("CHK", "outflow")]),
            RuleHit::One {
                category_id: None,
                ..
            }
        ));
        assert_eq!(
            hit(&rules, TRANSFER, &[m("SAV", "outflow"), m("CHK", "inflow")]),
            RuleHit::None
        );
        // A group matches only when every member does.
        let mixed = [shop("CARD", "Acme Fuel 77"), shop("CARD", "Acme Grocer")];
        assert_eq!(hit(&rules, CARD_PURCHASE, &mixed), RuleHit::None);
    }

    #[test]
    fn two_patterns_on_one_card_each_get_their_own_category() {
        let rules = vec![
            regex_rule(&[shop("CARD", "Acme Fuel 77")], "^acme fuel", "FUEL"),
            regex_rule(&[shop("CARD", "Acme Grocer 12")], "^acme grocer", "GROC"),
        ];
        assert_eq!(
            category_of(&hit(&rules, CARD_PURCHASE, &[shop("CARD", "ACME FUEL 81")])),
            Some("FUEL")
        );
        assert_eq!(
            category_of(&hit(
                &rules,
                CARD_PURCHASE,
                &[shop("CARD", "acme grocer 3")]
            )),
            Some("GROC")
        );
    }

    #[test]
    fn a_narrower_pattern_rule_overrides_a_broader_account_rule() {
        let fuel = [shop("CARD", "Acme Fuel 77")];
        let broad = whole(&fuel, "DINE");
        let narrow = regex_rule(&fuel, "^acme fuel", "FUEL");
        let rules = vec![broad, narrow.clone()];
        assert_eq!(
            hit(&rules, CARD_PURCHASE, &[shop("CARD", "Acme Fuel 81")]),
            RuleHit::One {
                rule_ids: vec![narrow.id],
                category_id: Some("FUEL".into())
            },
            "the pattern rule wins and the broader rule does not conflict"
        );
        assert_eq!(
            category_of(&hit(&rules, CARD_PURCHASE, &[shop("CARD", "Acme Bakery")])),
            Some("DINE"),
            "another store falls back to the whole-account rule"
        );
    }

    #[test]
    fn rules_at_the_same_specificity_that_disagree_conflict_with_preferred_categories() {
        let store = [shop("CARD", "Acme Store 12")];
        let a = regex_rule(&store, "^acme store", "HOME");
        let b = regex_rule(&store, "acme", "FOOD");
        let c = regex_rule(&store, "store", "HOME");
        let mut ids = vec![a.id.clone(), b.id.clone()];
        ids.sort();
        let RuleHit::Conflict {
            rule_ids,
            categories,
        } = hit(
            &[a.clone(), b.clone()],
            CARD_PURCHASE,
            &[shop("CARD", "ACME STORE 99")],
        )
        else {
            panic!("expected a conflict");
        };
        assert_eq!(rule_ids, ids);
        assert_eq!(categories.len(), 2);
        assert!(
            categories.contains(&"HOME".to_string()) && categories.contains(&"FOOD".to_string())
        );
        // Three rules, two categories: each category is listed once.
        let RuleHit::Conflict {
            categories,
            rule_ids,
        } = hit(
            &[a.clone(), b.clone(), c],
            CARD_PURCHASE,
            &[shop("CARD", "Acme Store 1")],
        )
        else {
            panic!("expected a conflict");
        };
        assert_eq!((categories.len(), rule_ids.len()), (2, 3));
        // The same at account level.
        let w1 = whole(&store, "HOME");
        let w2 = whole(&store, "FOOD");
        assert!(matches!(
            hit(&[w1, w2], CARD_PURCHASE, &store),
            RuleHit::Conflict { .. }
        ));
        // Agreeing rules are one hit; a narrower agreeing rule is not mixed with a broader one.
        let agree = hit(
            &[a.clone(), regex_rule(&store, "store", "HOME")],
            CARD_PURCHASE,
            &store,
        );
        assert!(matches!(agree, RuleHit::One { ref rule_ids, .. } if rule_ids.len() == 2));
        let narrow_wins = hit(&[a, b, whole(&store, "ZZZ")], CARD_PURCHASE, &store);
        assert!(
            matches!(narrow_wins, RuleHit::Conflict { ref rule_ids, .. } if rule_ids.len() == 2),
            "the account rule is not at the winning specificity"
        );
    }

    #[test]
    fn a_hit_goes_to_the_rules_that_proposed_the_category_used() {
        let store = [shop("CARD", "Acme Store 12")];
        let home = regex_rule(&store, "^acme store", "HOME");
        let food = regex_rule(&store, "acme", "FOOD");
        let other_home = regex_rule(&store, "store", "HOME");
        let proposed = [&home, &food, &other_home];
        let mut got = hit_rule_ids(&proposed, Some("HOME"));
        got.sort();
        let mut want = vec![home.id.clone(), other_home.id.clone()];
        want.sort();
        assert_eq!(got, want);
        assert_eq!(hit_rule_ids(&proposed, Some("FOOD")), vec![food.id.clone()]);
        assert!(hit_rule_ids(&proposed, Some("OTHER")).is_empty());
        assert!(hit_rule_ids(&proposed, None).is_empty());
        let pair = rule_from_group(
            "E",
            TRANSFER,
            &[m("CHK", "outflow"), m("SAV", "inflow")],
            ScopeChoice::Default,
            None,
            false,
            "G",
        )
        .expect("pair");
        assert_eq!(
            hit_rule_ids(&[&pair], None),
            vec![pair.id.clone()],
            "no category effect always counts"
        );
    }

    #[test]
    fn a_hit_needs_the_rules_effect() {
        assert!(counts_as_hit(None, None));
        assert!(counts_as_hit(None, Some("X")));
        assert!(counts_as_hit(Some("X"), Some("X")));
        assert!(!counts_as_hit(Some("X"), Some("Y")));
        assert!(!counts_as_hit(Some("X"), None));
    }

    #[test]
    fn debug_output_hides_descriptions() {
        let shown = format!("{:?}", shop("CARD", "Acme Fuel 77"));
        assert!(
            !shown.contains("acme") && !shown.contains("fuel"),
            "{shown}"
        );
    }
}
