//! Minimal saved rules (slice 8, recipe-review-loop-plan item 8).
//!
//! A saved rule is made from one committed group. It remembers the recipe type,
//! the narrowest scope that explains the verdict (this account, or this account
//! pair from the outflow account to the inflow account), and the category the
//! group posted to, if the recipe has a Category slot. A later suggestion of the
//! same recipe type in the same scope is proposed with the rule: the category is
//! pre-filled and the tier can reach T1 (UX H3). A rule only pre-fills; it never
//! commits. Rules that match one group but name different categories conflict:
//! the group is flagged and nothing is pre-filled. Hit counts grow when a group
//! the rule proposed is committed with the rule's effect.
//!
//! Everything here is pure; registry.rs stores rules, review.rs applies them.
//! Rules hold ids only: no descriptions, no amounts.

use accounting_recipes::v2::{contract, PAYCHECK};
use paystub_adapter::parse::sha256_hex;

use crate::paycheck::instance_id;

/// Where a rule applies. Narrowest first; recipe-type and global scopes are
/// later work (UX 4.8) and are not offered.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Every member is on this financial account.
    Account { account_id: String },
    /// One outflow member on from, one inflow member on to.
    AccountPair { from: String, to: String },
}

impl Scope {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Account { .. } => "account",
            Self::AccountPair { .. } => "account_pair",
        }
    }

    pub fn accounts(&self) -> Vec<&str> {
        match self {
            Self::Account { account_id } => vec![account_id.as_str()],
            Self::AccountPair { from, to } => vec![from.as_str(), to.as_str()],
        }
    }
}

/// A group member as a rule sees it: account and direction only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleMember {
    pub account_id: String,
    pub direction: String,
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

/// The narrowest scope that explains a group: one account, or one outflow and
/// one inflow on two different accounts. Anything else has no rule scope yet.
pub fn narrowest_scope(members: &[RuleMember]) -> Result<Scope, &'static str> {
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

/// A stable rule id from what the rule says, so the same rule is never saved twice.
pub fn rule_id(
    entity_id: &str,
    recipe_id: &str,
    scope: &Scope,
    category_id: Option<&str>,
) -> String {
    let accounts = scope.accounts().join(">");
    instance_id(&sha256_hex(
        format!(
            "ya-rule/1\0{entity_id}\0{recipe_id}\0{}\0{accounts}\0{}",
            scope.kind(),
            category_id.unwrap_or("")
        )
        .as_bytes(),
    ))
}

/// The rule a committed group explains. ReviewInputs use recipe defaults instead.
pub fn rule_from_group(
    entity_id: &str,
    recipe_id: &str,
    members: &[RuleMember],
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
    let scope = narrowest_scope(members)?;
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

/// Rules of the same recipe type whose scope is exactly the group's narrowest scope.
pub fn evaluate(rules: &[SavedRule], recipe_id: &str, members: &[RuleMember]) -> RuleHit {
    let Ok(scope) = narrowest_scope(members) else {
        return RuleHit::None;
    };
    let mut matching: Vec<&SavedRule> = rules
        .iter()
        .filter(|rule| rule.recipe_id == recipe_id && rule.scope == scope)
        .collect();
    if matching.is_empty() {
        return RuleHit::None;
    }
    matching.sort_by(|a, b| a.id.cmp(&b.id));
    let rule_ids: Vec<String> = matching.iter().map(|rule| rule.id.clone()).collect();
    let mut categories: Vec<Option<&str>> = matching
        .iter()
        .map(|rule| rule.category_id.as_deref())
        .collect();
    categories.sort();
    categories.dedup();
    match categories.as_slice() {
        [one] => RuleHit::One {
            rule_ids,
            category_id: one.map(str::to_string),
        },
        _ => RuleHit::Conflict { rule_ids },
    }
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
        }
    }

    fn rule(recipe: &str, members: &[RuleMember], category: Option<&str>) -> SavedRule {
        rule_from_group("E", recipe, members, category, category.is_some(), "G").expect("rule")
    }

    #[test]
    fn narrowest_scope_is_the_account_or_the_directed_pair() {
        assert_eq!(
            narrowest_scope(&[m("CARD", "outflow")]),
            Ok(Scope::Account {
                account_id: "CARD".into()
            })
        );
        assert_eq!(
            narrowest_scope(&[m("SAV", "inflow"), m("CHK", "outflow")]),
            Ok(Scope::AccountPair {
                from: "CHK".into(),
                to: "SAV".into()
            })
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
    }

    #[test]
    fn a_rule_comes_from_a_committed_group_with_its_category() {
        let made = rule(CARD_PURCHASE, &[m("CARD", "outflow")], Some("GROC"));
        assert!(is_ulid(&made.id), "{}", made.id);
        assert_eq!(made.category_id.as_deref(), Some("GROC"));
        assert_eq!(made.hits, 0);
        assert_eq!(
            made.id,
            rule(CARD_PURCHASE, &[m("CARD", "outflow")], Some("GROC")).id
        );
        assert_ne!(
            made.id,
            rule(CARD_PURCHASE, &[m("CARD", "outflow")], Some("DINE")).id
        );
        assert_eq!(
            rule_from_group("E", CARD_PURCHASE, &[m("CARD", "outflow")], None, true, "G"),
            Err("rule_category")
        );
        assert_eq!(
            rule_from_group("E", PAYCHECK, &[m("CHK", "inflow")], None, false, "G"),
            Err("rule_recipe")
        );
        assert_eq!(
            rule_from_group(
                "E",
                "no_such_recipe",
                &[m("CHK", "inflow")],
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
            Some("IGNORED"),
            false,
            "G",
        )
        .expect("transfer rule");
        assert_eq!(transfer.category_id, None, "no Category slot, no category");
    }

    #[test]
    fn evaluate_matches_recipe_and_exact_scope_only() {
        let rules = vec![
            rule(CARD_PURCHASE, &[m("CARD", "outflow")], Some("GROC")),
            rule(TRANSFER, &[m("CHK", "outflow"), m("SAV", "inflow")], None),
        ];
        assert_eq!(
            evaluate(&rules, CARD_PURCHASE, &[m("CARD", "outflow")]),
            RuleHit::One {
                rule_ids: vec![rules[0].id.clone()],
                category_id: Some("GROC".into())
            }
        );
        assert_eq!(
            evaluate(&rules, CARD_PURCHASE, &[m("CARD2", "outflow")]),
            RuleHit::None
        );
        assert_eq!(
            evaluate(&rules, "recurring_bill", &[m("CARD", "outflow")]),
            RuleHit::None
        );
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
    fn rules_that_disagree_conflict_and_agreeing_rules_do_not() {
        let groc = rule(CARD_PURCHASE, &[m("CARD", "outflow")], Some("GROC"));
        let dine = rule(CARD_PURCHASE, &[m("CARD", "outflow")], Some("DINE"));
        let mut ids = vec![groc.id.clone(), dine.id.clone()];
        ids.sort();
        assert_eq!(
            evaluate(
                &[groc.clone(), dine],
                CARD_PURCHASE,
                &[m("CARD", "outflow")]
            ),
            RuleHit::Conflict { rule_ids: ids }
        );
        let mut again = groc.clone();
        again.id = "01ARZ3NDEKTSV4RRFFQ69G5FAV".into();
        assert!(matches!(
            evaluate(&[groc, again], CARD_PURCHASE, &[m("CARD", "outflow")]),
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
