//! Minimal saved rules (slice 8, recipe-review-loop-plan item 8).
//!
//! A saved rule is made from one committed group. It remembers the recipe type,
//! the narrowest scope that explains the verdict (this account with the same
//! merchant, this account, or this account pair from the outflow account to the
//! inflow account), and the category the group posted to, if the recipe has a
//! Category slot. The merchant condition is a hash of the normalized
//! description; the description itself is never stored. A later suggestion of the
//! same recipe type in the same scope is proposed with the rule: the category is
//! pre-filled and the tier can reach T1 (UX H3). A rule only pre-fills; it never
//! commits. A narrower matching rule overrides a broader one. Rules at the same
//! specificity that name different categories conflict: the group is flagged
//! and nothing is pre-filled. Hit counts grow when a group
//! the rule proposed is committed with the rule's effect.
//!
//! Everything here is pure; registry.rs stores rules, review.rs applies them.
//! Rules hold ids only: no descriptions, no amounts.

use accounting_recipes::v2::{contract, PAYCHECK};
use paystub_adapter::parse::sha256_hex;

use crate::paycheck::instance_id;

/// Where a rule applies. Narrowest first: this account with this merchant,
/// this account, or (for two-account groups) this account pair. Recipe-type
/// and global scopes are later work (UX 4.8).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Every member is on this account and carries this merchant hash.
    AccountMerchant {
        account_id: String,
        merchant_hash: String,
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
            Self::AccountMerchant { .. } => "account_merchant",
            Self::Account { .. } => "account",
            Self::AccountPair { .. } => "account_pair",
        }
    }

    pub fn accounts(&self) -> Vec<&str> {
        match self {
            Self::AccountMerchant { account_id, .. } | Self::Account { account_id } => {
                vec![account_id.as_str()]
            }
            Self::AccountPair { from, to } => vec![from.as_str(), to.as_str()],
        }
    }

    pub fn merchant_hash(&self) -> Option<&str> {
        match self {
            Self::AccountMerchant { merchant_hash, .. } => Some(merchant_hash),
            _ => None,
        }
    }

    /// Higher is narrower. A narrower matching rule overrides a broader one.
    pub fn specificity(&self) -> u8 {
        match self {
            Self::Account { .. } => 1,
            Self::AccountMerchant { .. } | Self::AccountPair { .. } => 2,
        }
    }
}

/// Length of the merchant hash prefix shown on pages.
pub const SHORT_HASH: usize = 8;

/// The text a merchant hash is made from: lowercase, whitespace collapsed to
/// single spaces, trimmed. Case and spacing never split a merchant.
pub fn normalize_description(raw: &str) -> String {
    raw.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A one-way hash of the normalized description (SHA-256, hex), or None when
/// nothing is left after normalizing. Only this hash is ever stored or shown.
pub fn merchant_hash(raw: &str) -> Option<String> {
    let normalized = normalize_description(raw);
    if normalized.is_empty() {
        return None;
    }
    Some(sha256_hex(
        format!("ya-merchant/1\0{normalized}").as_bytes(),
    ))
}

/// A hash is 64 lowercase hex digits.
pub fn valid_merchant_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A group member as a rule sees it: account, direction and the merchant hash
/// of its description (never the description).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleMember {
    pub account_id: String,
    pub direction: String,
    pub merchant_hash: Option<String>,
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

/// The scopes that explain a group, narrowest first: one account with one
/// shared merchant hash, then that account; or one outflow and one inflow on
/// two different accounts. Anything else has no rule scope yet.
pub fn candidate_scopes(members: &[RuleMember]) -> Vec<Scope> {
    let mut accounts: Vec<&str> = members.iter().map(|m| m.account_id.as_str()).collect();
    accounts.sort();
    accounts.dedup();
    if members.is_empty() || accounts.iter().any(|a| a.is_empty()) {
        return Vec::new();
    }
    match (accounts.as_slice(), members) {
        ([one], _) => {
            let mut out = Vec::new();
            let first = members[0].merchant_hash.as_deref();
            if let Some(hash) =
                first.filter(|_| members.iter().all(|m| m.merchant_hash.as_deref() == first))
            {
                out.push(Scope::AccountMerchant {
                    account_id: one.to_string(),
                    merchant_hash: hash.to_string(),
                });
            }
            out.push(Scope::Account {
                account_id: one.to_string(),
            });
            out
        }
        ([_, _], [a, b]) => {
            let (out, inn) = match (a.direction.as_str(), b.direction.as_str()) {
                ("outflow", "inflow") => (a, b),
                ("inflow", "outflow") => (b, a),
                _ => return Vec::new(),
            };
            vec![Scope::AccountPair {
                from: out.account_id.clone(),
                to: inn.account_id.clone(),
            }]
        }
        _ => Vec::new(),
    }
}

/// The narrowest scope that explains a group.
pub fn narrowest_scope(members: &[RuleMember]) -> Result<Scope, &'static str> {
    candidate_scopes(members)
        .into_iter()
        .next()
        .ok_or("rule_scope")
}

/// A stable rule id from what the rule says, so the same rule is never saved
/// twice and two merchants on one card get two ids. Rules without a merchant
/// keep the ids they had before merchant scopes existed.
pub fn rule_id(
    entity_id: &str,
    recipe_id: &str,
    scope: &Scope,
    category_id: Option<&str>,
) -> String {
    let mut accounts = scope.accounts().join(">");
    if let Some(hash) = scope.merchant_hash() {
        accounts.push('\0');
        accounts.push_str(hash);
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

/// The rule a committed group explains, at the chosen scope (None: narrowest).
/// A chosen scope must be one of the group's candidate scopes. Paychecks use
/// recipe defaults instead.
pub fn rule_from_group(
    entity_id: &str,
    recipe_id: &str,
    members: &[RuleMember],
    scope: Option<&Scope>,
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
    let candidates = candidate_scopes(members);
    let scope = match scope {
        Some(wanted) if candidates.contains(wanted) => wanted.clone(),
        Some(_) => return Err("rule_scope"),
        None => candidates.into_iter().next().ok_or("rule_scope")?,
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
    /// Matching rules name different categories. Nothing is pre-filled.
    Conflict {
        rule_ids: Vec<String>,
    },
}

/// Rules of the same recipe type whose scope is one of the group's candidate
/// scopes. The narrowest scope with any matching rule decides: a narrower rule
/// overrides a broader one even when they disagree. Rules at that same
/// specificity that name different categories conflict.
pub fn evaluate(rules: &[SavedRule], recipe_id: &str, members: &[RuleMember]) -> RuleHit {
    for scope in candidate_scopes(members) {
        let mut matching: Vec<&SavedRule> = rules
            .iter()
            .filter(|rule| rule.recipe_id == recipe_id && rule.scope == scope)
            .collect();
        if matching.is_empty() {
            continue;
        }
        matching.sort_by(|a, b| a.id.cmp(&b.id));
        let rule_ids: Vec<String> = matching.iter().map(|rule| rule.id.clone()).collect();
        let mut categories: Vec<Option<&str>> = matching
            .iter()
            .map(|rule| rule.category_id.as_deref())
            .collect();
        categories.sort();
        categories.dedup();
        return match categories.as_slice() {
            [one] => RuleHit::One {
                rule_ids,
                category_id: one.map(str::to_string),
            },
            _ => RuleHit::Conflict { rule_ids },
        };
    }
    RuleHit::None
}

/// Did a Commit use the rule's effect? Only then does it count as a hit.
pub fn counts_as_hit(rule_category: Option<&str>, used_category: Option<&str>) -> bool {
    rule_category.is_none() || rule_category == used_category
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
            merchant_hash: None,
        }
    }

    fn shop(account: &str, description: &str) -> RuleMember {
        RuleMember {
            merchant_hash: merchant_hash(description),
            ..m(account, "outflow")
        }
    }

    fn rule(recipe: &str, members: &[RuleMember], category: Option<&str>) -> SavedRule {
        rule_from_group(
            "E",
            recipe,
            members,
            None,
            category,
            category.is_some(),
            "G",
        )
        .expect("rule")
    }

    fn at(recipe: &str, members: &[RuleMember], scope: Scope, category: &str) -> SavedRule {
        rule_from_group(
            "E",
            recipe,
            members,
            Some(&scope),
            Some(category),
            true,
            "G",
        )
        .expect("rule")
    }

    fn whole(account: &str) -> Scope {
        Scope::Account {
            account_id: account.into(),
        }
    }

    #[test]
    fn normalization_ignores_case_and_spacing_and_hashes_one_way() {
        assert_eq!(
            normalize_description("  Acme  GROCER\t#12 \n"),
            "acme grocer #12"
        );
        let one = merchant_hash("ACME Grocer  #12").expect("hash");
        assert_eq!(Some(one.clone()), merchant_hash("acme grocer #12"));
        assert_eq!(Some(one.clone()), merchant_hash("\tAcme\u{a0}Grocer #12  "));
        assert_ne!(Some(one.clone()), merchant_hash("acme grocer #13"));
        assert!(valid_merchant_hash(&one));
        assert!(!one.contains("acme") && !one.contains("grocer"));
        assert_eq!(merchant_hash(" \t\n"), None);
        assert_eq!(merchant_hash(""), None);
        assert!(!valid_merchant_hash("ABC"));
        assert!(!valid_merchant_hash(&one.to_uppercase()));
    }

    #[test]
    fn narrowest_scope_is_merchant_then_account_or_the_directed_pair() {
        let hash = merchant_hash("Acme Grocer").expect("hash");
        assert_eq!(
            candidate_scopes(&[shop("CARD", "ACME GROCER")]),
            vec![
                Scope::AccountMerchant {
                    account_id: "CARD".into(),
                    merchant_hash: hash
                },
                whole("CARD")
            ]
        );
        assert_eq!(
            narrowest_scope(&[m("CARD", "outflow")]),
            Ok(whole("CARD")),
            "no description, whole account"
        );
        assert_eq!(
            candidate_scopes(&[shop("CARD", "Acme Grocer"), shop("CARD", "Acme Fuel")]),
            vec![whole("CARD")],
            "members of two merchants share only the account"
        );
        assert_eq!(
            narrowest_scope(&[m("SAV", "inflow"), m("CHK", "outflow")]),
            Ok(Scope::AccountPair {
                from: "CHK".into(),
                to: "SAV".into()
            })
        );
        assert_eq!(
            candidate_scopes(&[
                RuleMember {
                    merchant_hash: merchant_hash("x"),
                    ..m("CHK", "outflow")
                },
                m("SAV", "inflow")
            ])
            .len(),
            1,
            "a pair never carries a merchant"
        );
        assert_eq!(narrowest_scope(&[]), Err("rule_scope"));
        assert_eq!(
            narrowest_scope(&[m("A", "outflow"), m("B", "outflow")]),
            Err("rule_scope")
        );
        assert_eq!(
            narrowest_scope(&[m("A", "outflow"), m("B", "inflow"), m("C", "inflow")]),
            Err("rule_scope")
        );
        assert_eq!(narrowest_scope(&[m("", "outflow")]), Err("rule_scope"));
        assert!(
            Scope::AccountMerchant {
                account_id: "A".into(),
                merchant_hash: "h".into()
            }
            .specificity()
                > whole("A").specificity()
        );
    }

    #[test]
    fn a_rule_comes_from_a_committed_group_at_a_chosen_scope() {
        let group = [shop("CARD", "Acme Grocer")];
        let narrow = rule(CARD_PURCHASE, &group, Some("GROC"));
        assert!(is_ulid(&narrow.id), "{}", narrow.id);
        assert_eq!(
            narrow.scope.kind(),
            "account_merchant",
            "the default is the narrowest"
        );
        let broad = at(CARD_PURCHASE, &group, whole("CARD"), "GROC");
        assert_eq!(broad.scope, whole("CARD"));
        assert_ne!(narrow.id, broad.id);
        assert_eq!(
            rule_from_group(
                "E",
                CARD_PURCHASE,
                &group,
                Some(&whole("OTHER")),
                Some("GROC"),
                true,
                "G"
            ),
            Err("rule_scope"),
            "a scope the group does not have"
        );
        assert_eq!(
            rule_from_group(
                "E",
                CARD_PURCHASE,
                &[m("CARD", "outflow")],
                Some(&narrow.scope),
                Some("GROC"),
                true,
                "G"
            ),
            Err("rule_scope"),
            "no description, no merchant scope"
        );
        assert_eq!(narrow.category_id.as_deref(), Some("GROC"));
        assert_eq!(narrow.hits, 0);
        assert_eq!(
            rule_from_group("E", CARD_PURCHASE, &group, None, None, true, "G"),
            Err("rule_category")
        );
        assert_eq!(
            rule_from_group("E", PAYCHECK, &[m("CHK", "inflow")], None, None, false, "G"),
            Err("rule_recipe")
        );
        assert_eq!(
            rule_from_group(
                "E",
                "no_such_recipe",
                &[m("CHK", "inflow")],
                None,
                None,
                false,
                "G"
            ),
            Err("rule_recipe")
        );
        let transfer = rule_from_group(
            "E",
            TRANSFER,
            &[m("CHK", "outflow"), m("SAV", "inflow")],
            None,
            Some("IGNORED"),
            false,
            "G",
        )
        .expect("transfer rule");
        assert_eq!(transfer.category_id, None, "no Category slot, no category");
    }

    #[test]
    fn rule_ids_differ_by_merchant_and_category_and_old_ids_hold() {
        let a = rule(CARD_PURCHASE, &[shop("CARD", "Acme Grocer")], Some("GROC"));
        let again = rule(
            CARD_PURCHASE,
            &[shop("CARD", "ACME   grocer")],
            Some("GROC"),
        );
        let b = rule(CARD_PURCHASE, &[shop("CARD", "Acme Fuel")], Some("GROC"));
        let c = rule(CARD_PURCHASE, &[shop("CARD", "Acme Grocer")], Some("DINE"));
        assert_eq!(a.id, again.id, "same merchant, same rule");
        assert_ne!(a.id, b.id, "two merchants on one card");
        assert_ne!(a.id, c.id);
        // An account-only rule keeps the id it had before merchant scopes.
        let old = rule(CARD_PURCHASE, &[m("CARD", "outflow")], Some("GROC"));
        assert_eq!(
            old.id,
            rule_id("E", CARD_PURCHASE, &whole("CARD"), Some("GROC"))
        );
        assert_eq!(
            old.id,
            instance_id(&sha256_hex(
                b"ya-rule/1\0E\0card_purchase\0account\0CARD\0GROC"
            ))
        );
    }

    #[test]
    fn evaluate_matches_recipe_and_exact_scope_only() {
        let grocer = [shop("CARD", "Acme Grocer")];
        let rules = vec![
            rule(CARD_PURCHASE, &grocer, Some("GROC")),
            rule(TRANSFER, &[m("CHK", "outflow"), m("SAV", "inflow")], None),
        ];
        assert_eq!(
            evaluate(&rules, CARD_PURCHASE, &[shop("CARD", "acme  GROCER")]),
            RuleHit::One {
                rule_ids: vec![rules[0].id.clone()],
                category_id: Some("GROC".into())
            }
        );
        assert_eq!(
            evaluate(&rules, CARD_PURCHASE, &[shop("CARD", "Acme Fuel")]),
            RuleHit::None
        );
        assert_eq!(
            evaluate(&rules, CARD_PURCHASE, &[m("CARD", "outflow")]),
            RuleHit::None
        );
        assert_eq!(
            evaluate(&rules, CARD_PURCHASE, &[shop("CARD2", "Acme Grocer")]),
            RuleHit::None
        );
        assert_eq!(evaluate(&rules, "recurring_bill", &grocer), RuleHit::None);
        assert!(matches!(
            evaluate(&rules, TRANSFER, &[m("SAV", "inflow"), m("CHK", "outflow")]),
            RuleHit::One {
                category_id: None,
                ..
            }
        ));
        assert_eq!(
            evaluate(&rules, TRANSFER, &[m("SAV", "outflow"), m("CHK", "inflow")]),
            RuleHit::None,
            "the reverse direction is another pair"
        );
    }

    #[test]
    fn two_merchants_on_one_card_each_get_their_own_category() {
        let grocer = [shop("CARD", "Acme Grocer")];
        let fuel = [shop("CARD", "Acme Fuel")];
        let rules = vec![
            rule(CARD_PURCHASE, &grocer, Some("GROC")),
            rule(CARD_PURCHASE, &fuel, Some("FUEL")),
        ];
        assert!(matches!(
            evaluate(&rules, CARD_PURCHASE, &grocer),
            RuleHit::One { category_id: Some(ref c), .. } if c == "GROC"
        ));
        assert!(matches!(
            evaluate(&rules, CARD_PURCHASE, &fuel),
            RuleHit::One { category_id: Some(ref c), .. } if c == "FUEL"
        ));
    }

    #[test]
    fn a_narrower_rule_overrides_a_broader_one() {
        let grocer = [shop("CARD", "Acme Grocer")];
        let broad = at(CARD_PURCHASE, &grocer, whole("CARD"), "DINE");
        let narrow = rule(CARD_PURCHASE, &grocer, Some("GROC"));
        let hit = evaluate(&[broad.clone(), narrow.clone()], CARD_PURCHASE, &grocer);
        assert_eq!(
            hit,
            RuleHit::One {
                rule_ids: vec![narrow.id.clone()],
                category_id: Some("GROC".into())
            },
            "the merchant rule wins and the broader rule does not conflict"
        );
        // Another merchant on the card falls back to the whole-account rule.
        assert!(matches!(
            evaluate(&[broad, narrow], CARD_PURCHASE, &[shop("CARD", "Acme Fuel")]),
            RuleHit::One { category_id: Some(ref c), .. } if c == "DINE"
        ));
    }

    #[test]
    fn rules_at_the_same_specificity_that_disagree_conflict() {
        let grocer = [shop("CARD", "Acme Grocer")];
        let groc = rule(CARD_PURCHASE, &grocer, Some("GROC"));
        let dine = rule(CARD_PURCHASE, &grocer, Some("DINE"));
        let mut ids = vec![groc.id.clone(), dine.id.clone()];
        ids.sort();
        assert_eq!(
            evaluate(&[groc.clone(), dine], CARD_PURCHASE, &grocer),
            RuleHit::Conflict { rule_ids: ids }
        );
        let whole_a = at(CARD_PURCHASE, &grocer, whole("CARD"), "GROC");
        let whole_b = at(CARD_PURCHASE, &grocer, whole("CARD"), "DINE");
        assert!(matches!(
            evaluate(&[whole_a, whole_b], CARD_PURCHASE, &grocer),
            RuleHit::Conflict { .. }
        ));
        let mut again = groc.clone();
        again.id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".into();
        assert!(matches!(
            evaluate(&[groc, again], CARD_PURCHASE, &grocer),
            RuleHit::One { ref rule_ids, .. } if rule_ids.len() == 2
        ));
    }

    #[test]
    fn a_hit_needs_the_rules_effect() {
        assert!(counts_as_hit(None, None));
        assert!(counts_as_hit(None, Some("X")));
        assert!(counts_as_hit(Some("X"), Some("X")));
        assert!(!counts_as_hit(Some("X"), Some("Y")));
        assert!(!counts_as_hit(Some("X"), None));
    }
}
