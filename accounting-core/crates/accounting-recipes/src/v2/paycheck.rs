//! Paycheck gross-to-net (U28). Each non-zero line is its own group.
//! A group balances without a clearing account, so a missing HSA does not
//! hold the other lines. Earnings are checked against gross and are not
//! posted again: wage credits on the destination lines are the gross.
//! The payroll cross-check comparison is not this slice.

use std::collections::BTreeMap;

use accounting_kernel::v2::{MatchObservation, Side};
use paystub_adapter::check::{Amount, CheckedStub, PaycheckGrossToNet};

use crate::v2::contract::{self, fault, N_SUM_MAX, PAYCHECK, PAYCHECK_WINDOW_DAYS};
use crate::v2::model::{
    postings_balance, ChangeSet, PlanState, PlannedGroup, PlannedLink, PlannedMember,
    PlannedPosting, RecipeFault,
};

/// Where a deposit leg posts. `last4` is the only account number used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepositAccount {
    pub last4: String,
    pub financial_account_id: String,
    pub ledger_account_id: String,
}

/// A deferral or HSA destination. `None` on the paycheck accounts means the
/// account is not in the books, so the line stays an expected slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferralAccount {
    pub financial_account_id: String,
    pub ledger_account_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaycheckAccounts {
    pub wages_income_id: String,
    pub fringe_income_id: String,
    pub fringe_expense_id: String,
    pub tax_expense_id: String,
    pub benefit_expense_id: String,
    pub deposits: Vec<DepositAccount>,
    pub pre_tax_401k: Option<DeferralAccount>,
    pub roth_401k: Option<DeferralAccount>,
    pub hsa: Option<DeferralAccount>,
}

#[derive(Clone)]
struct LegPlan {
    key: String,
    account_id: String,
    ledger_account_id: String,
    amount_minor: i64,
}

/// Current-period checks: earnings sum to gross, gross minus taxes minus
/// deductions is net, and the deposit legs sum to net. Year to date is ignored.
pub fn gross_to_net_ok(input: &PaycheckGrossToNet) -> Result<(), RecipeFault> {
    if !currency_ok(input.currency) || input.effective_date.len() < 10 {
        return Err(fault("shape"));
    }
    let earnings = sum_amounts(&input.earnings)?;
    if input.gross_minor < 0 || earnings != input.gross_minor {
        return Err(fault("earnings_do_not_sum_to_gross"));
    }
    let taxes = sum_amounts(&input.taxes)?;
    let benefits = sum_amounts(&input.benefit_deductions)?;
    if taxes < 0
        || benefits < 0
        || input.pre_tax_401k_minor < 0
        || input.roth_401k_minor < 0
        || input.hsa_employee_minor < 0
        || input.hsa_employer_minor < 0
    {
        return Err(fault("shape"));
    }
    let deducted = fold(&[
        input.pre_tax_401k_minor,
        input.roth_401k_minor,
        input.hsa_employee_minor,
        benefits,
    ])?;
    let net = input
        .gross_minor
        .checked_sub(taxes)
        .and_then(|left| left.checked_sub(deducted))
        .ok_or(fault("shape"))?;
    if net != input.net_pay_minor {
        return Err(fault("net_pay_mismatch"));
    }
    let deposits = input
        .deposits
        .iter()
        .try_fold(0i64, |acc, leg| acc.checked_add(leg.amount_minor))
        .ok_or(fault("shape"))?;
    if deposits != input.net_pay_minor {
        return Err(fault("deposits_do_not_sum_to_net"));
    }
    sum_amounts(&input.employer_paid)?;
    Ok(())
}

/// Refuse a stub that is not recipe-ready, then compile it.
/// An unmapped label blocks the whole paycheck until the label map has a role.
pub fn compile_paycheck_stub(
    stub: &CheckedStub,
    accounts: &PaycheckAccounts,
    observations: &[MatchObservation],
) -> Result<ChangeSet, RecipeFault> {
    if let Some(issue) = stub.issues.first() {
        return Err(fault(issue.code));
    }
    if stub
        .warnings
        .iter()
        .any(|warning| warning.code == "unmapped_label")
    {
        return Err(fault("unmapped_label"));
    }
    let Some(input) = stub.recipe_input.as_ref() else {
        return Err(fault("not_ready"));
    };
    compile_paycheck(input, accounts, observations)
}

pub fn compile_paycheck(
    input: &PaycheckGrossToNet,
    accounts: &PaycheckAccounts,
    observations: &[MatchObservation],
) -> Result<ChangeSet, RecipeFault> {
    gross_to_net_ok(input)?;
    let deposits = deposit_legs(input, accounts)?;
    let slots = slots(input, accounts, &deposits)?;
    let assigned = assign(observations, input, &slots);

    let mut groups = Vec::new();
    if input.net_pay_minor > 0 {
        groups.push(net_group(input, accounts, &deposits, &assigned)?);
    }
    push_labeled(
        &mut groups,
        input,
        &input.taxes,
        &accounts.tax_expense_id,
        &accounts.wages_income_id,
    )?;
    push_deferral(
        &mut groups,
        input,
        "pre_tax_401k",
        input.pre_tax_401k_minor,
        accounts.pre_tax_401k.as_ref(),
        assigned.get("pre_tax_401k").cloned().flatten(),
        &accounts.wages_income_id,
    )?;
    push_deferral(
        &mut groups,
        input,
        "roth_401k",
        input.roth_401k_minor,
        accounts.roth_401k.as_ref(),
        assigned.get("roth_401k").cloned().flatten(),
        &accounts.wages_income_id,
    )?;
    push_deferral(
        &mut groups,
        input,
        "hsa_employee",
        input.hsa_employee_minor,
        accounts.hsa.as_ref(),
        assigned.get("hsa_employee").cloned().flatten(),
        &accounts.wages_income_id,
    )?;
    push_labeled(
        &mut groups,
        input,
        &input.benefit_deductions,
        &accounts.benefit_expense_id,
        &accounts.wages_income_id,
    )?;
    push_deferral(
        &mut groups,
        input,
        "hsa_employer",
        input.hsa_employer_minor,
        accounts.hsa.as_ref(),
        assigned.get("hsa_employer").cloned().flatten(),
        &accounts.fringe_income_id,
    )?;
    push_labeled(
        &mut groups,
        input,
        &input.employer_paid,
        &accounts.fringe_expense_id,
        &accounts.fringe_income_id,
    )?;

    for group in &groups {
        match group.state {
            PlanState::Reconcile if !postings_balance(&group.postings) => {
                return Err(fault("unbalanced"))
            }
            PlanState::Draft if !group.postings.is_empty() || group.members.is_empty() => {
                return Err(fault("shape"))
            }
            _ => {}
        }
    }
    Ok(ChangeSet {
        recipe_id: PAYCHECK,
        recipe_version: contract::VERSION,
        settlement_instance_id: None,
        half: None,
        groups,
    })
}

fn deposit_legs(
    input: &PaycheckGrossToNet,
    accounts: &PaycheckAccounts,
) -> Result<Vec<LegPlan>, RecipeFault> {
    let mut legs = Vec::new();
    for (index, deposit) in input.deposits.iter().enumerate() {
        if deposit.amount_minor == 0 {
            continue;
        }
        if deposit.amount_minor < 0 {
            return Err(fault("shape"));
        }
        let last4 = deposit.account_last4.as_deref().unwrap_or("");
        let matched: Vec<_> = accounts
            .deposits
            .iter()
            .filter(|account| account.last4 == last4)
            .collect();
        let (account_id, ledger_account_id) = match matched.as_slice() {
            [] => (String::new(), String::new()),
            [one] => (
                one.financial_account_id.clone(),
                one.ledger_account_id.clone(),
            ),
            _ => return Err(fault("shape")),
        };
        legs.push(LegPlan {
            key: format!("net-{index}"),
            account_id,
            ledger_account_id,
            amount_minor: deposit.amount_minor,
        });
    }
    if legs.len() > N_SUM_MAX {
        return Err(fault("too_many_deposits"));
    }
    Ok(legs)
}

fn slots(
    input: &PaycheckGrossToNet,
    accounts: &PaycheckAccounts,
    deposits: &[LegPlan],
) -> Result<Vec<LegPlan>, RecipeFault> {
    let mut out = deposits.to_vec();
    for (key, amount, account) in [
        (
            "pre_tax_401k",
            input.pre_tax_401k_minor,
            accounts.pre_tax_401k.as_ref(),
        ),
        (
            "roth_401k",
            input.roth_401k_minor,
            accounts.roth_401k.as_ref(),
        ),
        (
            "hsa_employee",
            input.hsa_employee_minor,
            accounts.hsa.as_ref(),
        ),
        (
            "hsa_employer",
            input.hsa_employer_minor,
            accounts.hsa.as_ref(),
        ),
    ] {
        if amount <= 0 {
            continue;
        }
        out.push(LegPlan {
            key: key.to_string(),
            account_id: account
                .map(|slot| slot.financial_account_id.clone())
                .unwrap_or_default(),
            ledger_account_id: account
                .map(|slot| slot.ledger_account_id.clone())
                .unwrap_or_default(),
            amount_minor: amount,
        });
    }
    Ok(out)
}

fn assign(
    observations: &[MatchObservation],
    input: &PaycheckGrossToNet,
    slots: &[LegPlan],
) -> BTreeMap<String, Option<String>> {
    let lists: Vec<Vec<String>> = slots
        .iter()
        .map(|slot| {
            matching_ids(
                observations,
                &slot.account_id,
                slot.amount_minor,
                input.currency,
                &input.effective_date,
            )
        })
        .collect();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for list in &lists {
        for id in list {
            *counts.entry(id.clone()).or_insert(0) += 1;
        }
    }
    slots
        .iter()
        .zip(lists)
        .map(|(slot, list)| {
            let id = match list.as_slice() {
                [only] if counts.get(only) == Some(&1) => Some(only.clone()),
                _ => None,
            };
            (slot.key.clone(), id)
        })
        .collect()
}

fn matching_ids(
    observations: &[MatchObservation],
    account_id: &str,
    amount: i64,
    currency: &str,
    pay_date: &str,
) -> Vec<String> {
    if account_id.is_empty() || amount <= 0 {
        return Vec::new();
    }
    let mut ids: Vec<String> = observations
        .iter()
        .filter(|row| {
            row.financial_account_id == account_id
                && row.direction == "inflow"
                && row.amount_minor == amount
                && row.currency == currency
                && contract::within_window(pay_date, &row.occurred_date, PAYCHECK_WINDOW_DAYS)
        })
        .map(|row| row.id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

fn net_group(
    input: &PaycheckGrossToNet,
    accounts: &PaycheckAccounts,
    deposits: &[LegPlan],
    assigned: &BTreeMap<String, Option<String>>,
) -> Result<PlannedGroup, RecipeFault> {
    let complete = deposits.iter().all(|leg| {
        !leg.ledger_account_id.is_empty()
            && assigned.get(&leg.key).and_then(|id| id.as_ref()).is_some()
    });
    if complete {
        let mut postings = Vec::new();
        let mut links = Vec::new();
        for (index, leg) in deposits.iter().enumerate() {
            postings.push(line(
                &leg.ledger_account_id,
                input.currency,
                Side::Debit,
                leg.amount_minor,
            )?);
            links.push(PlannedLink {
                line_index: index,
                observation_id: assigned
                    .get(&leg.key)
                    .and_then(|id| id.clone())
                    .unwrap_or_default(),
            });
        }
        postings.push(line(
            &accounts.wages_income_id,
            input.currency,
            Side::Credit,
            input.net_pay_minor,
        )?);
        Ok(reconcile("net_pay", &input.effective_date, postings, links))
    } else {
        let members = deposits
            .iter()
            .map(
                |leg| match assigned.get(&leg.key).and_then(|id| id.clone()) {
                    Some(observation_id) if !leg.account_id.is_empty() => {
                        PlannedMember::Observation {
                            role: "net_pay".to_string(),
                            observation_id,
                        }
                    }
                    _ => PlannedMember::Expected {
                        role: "net_pay".to_string(),
                    },
                },
            )
            .collect();
        Ok(draft("net_pay", &input.effective_date, members))
    }
}

fn push_deferral(
    groups: &mut Vec<PlannedGroup>,
    input: &PaycheckGrossToNet,
    role: &str,
    amount: i64,
    account: Option<&DeferralAccount>,
    observation_id: Option<String>,
    credit_ledger: &str,
) -> Result<(), RecipeFault> {
    if amount == 0 {
        return Ok(());
    }
    let group = match (account, observation_id) {
        (Some(account), Some(observation_id)) => {
            let postings = vec![
                line(
                    &account.ledger_account_id,
                    input.currency,
                    Side::Debit,
                    amount,
                )?,
                line(credit_ledger, input.currency, Side::Credit, amount)?,
            ];
            reconcile(
                role,
                &input.effective_date,
                postings,
                vec![PlannedLink {
                    line_index: 0,
                    observation_id,
                }],
            )
        }
        _ => draft(
            role,
            &input.effective_date,
            vec![PlannedMember::Expected {
                role: role.to_string(),
            }],
        ),
    };
    groups.push(group);
    Ok(())
}

fn push_labeled(
    groups: &mut Vec<PlannedGroup>,
    input: &PaycheckGrossToNet,
    lines: &[Amount],
    debit_ledger: &str,
    credit_ledger: &str,
) -> Result<(), RecipeFault> {
    let mut indexed: Vec<(usize, &Amount)> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.amount_minor != 0)
        .collect();
    indexed.sort_by(|a, b| a.1.role.cmp(&b.1.role).then(a.0.cmp(&b.0)));
    for (_, line_amount) in indexed {
        if line_amount.amount_minor < 0 {
            return Err(fault("shape"));
        }
        let Some(role) = line_amount.role.as_deref() else {
            return Err(fault("shape"));
        };
        let postings = vec![
            line(
                debit_ledger,
                input.currency,
                Side::Debit,
                line_amount.amount_minor,
            )?,
            line(
                credit_ledger,
                input.currency,
                Side::Credit,
                line_amount.amount_minor,
            )?,
        ];
        groups.push(reconcile(role, &input.effective_date, postings, Vec::new()));
    }
    Ok(())
}

fn reconcile(
    role: &str,
    date: &str,
    postings: Vec<PlannedPosting>,
    links: Vec<PlannedLink>,
) -> PlannedGroup {
    PlannedGroup {
        role: role.to_string(),
        state: PlanState::Reconcile,
        effective_date: date.to_string(),
        description: role.to_string(),
        postings,
        links,
        refund: None,
        members: Vec::new(),
    }
}

fn draft(role: &str, date: &str, members: Vec<PlannedMember>) -> PlannedGroup {
    PlannedGroup {
        role: role.to_string(),
        state: PlanState::Draft,
        effective_date: date.to_string(),
        description: role.to_string(),
        postings: Vec::new(),
        links: Vec::new(),
        refund: None,
        members,
    }
}

fn line(
    ledger: &str,
    currency: &str,
    side: Side,
    amount_minor: i64,
) -> Result<PlannedPosting, RecipeFault> {
    if ledger.is_empty() || amount_minor <= 0 {
        return Err(fault("shape"));
    }
    Ok(PlannedPosting {
        ledger_account_id: ledger.to_string(),
        currency: currency.to_string(),
        side,
        amount_minor,
        party_id: None,
    })
}

fn sum_amounts(lines: &[Amount]) -> Result<i64, RecipeFault> {
    lines
        .iter()
        .try_fold(0i64, |acc, line| {
            if line.amount_minor < 0 {
                return None;
            }
            acc.checked_add(line.amount_minor)
        })
        .ok_or(fault("shape"))
}

fn fold(parts: &[i64]) -> Result<i64, RecipeFault> {
    parts
        .iter()
        .try_fold(0i64, |acc, part| acc.checked_add(*part))
        .ok_or(fault("shape"))
}

fn currency_ok(currency: &str) -> bool {
    currency.len() == 3 && currency.bytes().all(|byte| byte.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use paystub_adapter::check::{
        Amount, CheckedStub, DepositLeg, Finding, PaycheckGrossToNet, YearToDate,
    };
    use paystub_adapter::parse::{PrintedLine, PrintedStub, Totals};
    use paystub_adapter::Section;

    fn amount(role: &str, minor: i64) -> Amount {
        Amount {
            label: "Synthetic line".to_string(),
            role: Some(role.to_string()),
            filing_status: None,
            amount_minor: minor,
            ytd_minor: None,
        }
    }

    fn deposit(last4: &str, minor: i64) -> DepositLeg {
        DepositLeg {
            label: "Deposit".to_string(),
            account_last4: Some(last4.to_string()),
            amount_minor: minor,
            ytd_minor: None,
        }
    }

    fn stub_input() -> PaycheckGrossToNet {
        PaycheckGrossToNet {
            recipe: "paycheck_gross_to_net",
            effective_date: "2025-10-15".to_string(),
            period_start: "2025-10-01".to_string(),
            period_end: "2025-10-15".to_string(),
            currency: "USD",
            gross_minor: 200_000,
            earnings: vec![amount("earnings_regular", 200_000)],
            taxes: vec![amount("tax_federal", 15_000)],
            pre_tax_401k_minor: 10_000,
            roth_401k_minor: 5_000,
            hsa_employee_minor: 5_000,
            hsa_employer_minor: 4_000,
            benefit_deductions: vec![amount("benefit_expense", 0)],
            employer_paid: vec![amount("employer_paid", 1_000)],
            net_pay_minor: 165_000,
            deposits: vec![
                deposit("4242", 80_000),
                deposit("1111", 50_000),
                deposit("2222", 35_000),
            ],
            ytd: YearToDate {
                gross_minor: None,
                taxes_minor: None,
                deductions_minor: None,
                net_pay_minor: None,
                pre_tax_401k_minor: 0,
                roth_401k_minor: 0,
                hsa_employee_minor: 0,
                hsa_employer_minor: 0,
            },
        }
    }

    fn accounts() -> PaycheckAccounts {
        PaycheckAccounts {
            wages_income_id: "wages".to_string(),
            fringe_income_id: "fringe-in".to_string(),
            fringe_expense_id: "fringe-out".to_string(),
            tax_expense_id: "tax".to_string(),
            benefit_expense_id: "benefit".to_string(),
            deposits: vec![
                DepositAccount {
                    last4: "4242".into(),
                    financial_account_id: "chk-a".into(),
                    ledger_account_id: "cash-a".into(),
                },
                DepositAccount {
                    last4: "1111".into(),
                    financial_account_id: "chk-b".into(),
                    ledger_account_id: "cash-b".into(),
                },
                DepositAccount {
                    last4: "2222".into(),
                    financial_account_id: "chk-c".into(),
                    ledger_account_id: "cash-c".into(),
                },
            ],
            pre_tax_401k: Some(DeferralAccount {
                financial_account_id: "pretax".into(),
                ledger_account_id: "pretax-ledger".into(),
            }),
            roth_401k: Some(DeferralAccount {
                financial_account_id: "roth".into(),
                ledger_account_id: "roth-ledger".into(),
            }),
            hsa: Some(DeferralAccount {
                financial_account_id: "hsa".into(),
                ledger_account_id: "hsa-ledger".into(),
            }),
        }
    }

    fn obs(id: &str, account: &str, amount: i64, date: &str) -> MatchObservation {
        MatchObservation {
            id: id.into(),
            external_id: id.into(),
            financial_account_id: account.into(),
            occurred_date: date.into(),
            direction: "inflow".into(),
            amount_minor: amount,
            currency: "USD".into(),
            account_kind: "checking".into(),
            tracking_mode: "transparent".into(),
            ledger_account_id: None,
            account_type: None,
        }
    }

    fn matched() -> Vec<MatchObservation> {
        vec![
            obs("d1", "chk-a", 80_000, "2025-10-16"),
            obs("d2", "chk-b", 50_000, "2025-10-16"),
            obs("d3", "chk-c", 35_000, "2025-10-17"),
            obs("p", "pretax", 10_000, "2025-10-16"),
            obs("r", "roth", 5_000, "2025-10-16"),
            obs("he", "hsa", 5_000, "2025-10-16"),
            obs("hr", "hsa", 4_000, "2025-10-20"),
        ]
    }

    #[test]
    fn a_mapped_stub_commits_every_line_and_keeps_pretax_off_roth() {
        let set = compile_paycheck(&stub_input(), &accounts(), &matched()).expect("compile");
        assert!(set.settlement_instance_id.is_none());
        assert!(set
            .groups
            .iter()
            .all(|group| group.state == PlanState::Reconcile));
        let wages: i64 = set
            .groups
            .iter()
            .flat_map(|group| &group.postings)
            .filter(|posting| posting.ledger_account_id == "wages" && posting.side == Side::Credit)
            .map(|posting| posting.amount_minor)
            .sum();
        assert_eq!(wages, 200_000);
        let pretax = set
            .groups
            .iter()
            .find(|group| group.role == "pre_tax_401k")
            .unwrap();
        let roth = set
            .groups
            .iter()
            .find(|group| group.role == "roth_401k")
            .unwrap();
        assert_eq!(pretax.postings[0].ledger_account_id, "pretax-ledger");
        assert_eq!(roth.postings[0].ledger_account_id, "roth-ledger");
        let employer = set
            .groups
            .iter()
            .find(|group| group.role == "hsa_employer")
            .unwrap();
        assert_eq!(employer.postings[1].ledger_account_id, "fringe-in");
        assert!(set.groups.iter().all(|group| group
            .postings
            .iter()
            .all(|posting| posting.ledger_account_id != "clearing")));
        assert_eq!(
            set.groups
                .iter()
                .find(|group| group.role == "net_pay")
                .unwrap()
                .links
                .len(),
            3
        );
    }

    #[test]
    fn a_missing_employer_hsa_stays_draft_and_the_tax_still_balances() {
        let observations: Vec<_> = matched().into_iter().filter(|row| row.id != "hr").collect();
        let set = compile_paycheck(&stub_input(), &accounts(), &observations).expect("compile");
        let employer = set
            .groups
            .iter()
            .find(|group| group.role == "hsa_employer")
            .unwrap();
        assert_eq!(employer.state, PlanState::Draft);
        assert!(employer.postings.is_empty());
        let tax = set
            .groups
            .iter()
            .find(|group| group.role == "tax_federal")
            .unwrap();
        assert_eq!(tax.state, PlanState::Reconcile);
        assert!(postings_balance(&tax.postings));
        assert_eq!(
            set.groups
                .iter()
                .find(|group| group.role == "net_pay")
                .unwrap()
                .state,
            PlanState::Reconcile
        );
    }

    #[test]
    fn an_account_that_is_not_in_the_books_is_an_expected_slot() {
        let mut books = accounts();
        books.pre_tax_401k = None;
        let set = compile_paycheck(&stub_input(), &books, &matched()).expect("compile");
        let pretax = set
            .groups
            .iter()
            .find(|group| group.role == "pre_tax_401k")
            .unwrap();
        assert_eq!(pretax.state, PlanState::Draft);
        assert!(matches!(pretax.members[0], PlannedMember::Expected { .. }));
    }

    #[test]
    fn two_observations_for_one_leg_are_not_guessed() {
        let mut observations = matched();
        observations.push(obs("d1b", "chk-a", 80_000, "2025-10-15"));
        let set = compile_paycheck(&stub_input(), &accounts(), &observations).expect("compile");
        let net = set
            .groups
            .iter()
            .find(|group| group.role == "net_pay")
            .unwrap();
        assert_eq!(net.state, PlanState::Draft);
        assert!(net.postings.is_empty());
    }

    #[test]
    fn deposits_that_do_not_sum_are_not_recipe_ready() {
        let mut input = stub_input();
        input.deposits.pop();
        assert_eq!(
            compile_paycheck(&input, &accounts(), &[]).unwrap_err().code,
            "deposits_do_not_sum_to_net"
        );
    }

    #[test]
    fn an_unmapped_label_blocks_before_any_group_is_built() {
        let printed = PrintedStub {
            template: "synthetic".into(),
            page: 1,
            identity: "ab".repeat(32),
            pay_date: "2025-10-15".into(),
            period_start: "2025-10-01".into(),
            period_end: "2025-10-15".into(),
            processed_on: None,
            pay_basis: None,
            voucher: None,
            gross: Totals {
                current_minor: Some(0),
                ytd_minor: None,
            },
            net: Totals {
                current_minor: Some(0),
                ytd_minor: None,
            },
            lines: vec![PrintedLine {
                section: Section::Earnings,
                label: String::new(),
                base_label: String::new(),
                filing_status: None,
                memo_only: false,
                current_minor: None,
                ytd_minor: None,
                extra: Vec::new(),
                account_last4: None,
            }],
            unreadable_rows: 0,
        };
        let stub = CheckedStub {
            printed,
            lines: Vec::new(),
            warnings: vec![Finding {
                code: "unmapped_label",
                section: Some("earnings"),
                label: None,
                column: None,
                expected_minor: None,
                printed_minor: None,
                pages: Vec::new(),
                explanation: String::new(),
            }],
            issues: Vec::new(),
            recipe_input: None,
        };
        assert_eq!(
            compile_paycheck_stub(&stub, &accounts(), &[])
                .unwrap_err()
                .code,
            "unmapped_label"
        );
    }

    #[test]
    fn a_deposit_outside_the_pay_window_drafts_the_whole_net_group() {
        let mut observations = matched();
        observations[0].occurred_date = "2025-10-23".to_string();
        let set = compile_paycheck(&stub_input(), &accounts(), &observations).expect("compile");
        let net = set
            .groups
            .iter()
            .find(|group| group.role == "net_pay")
            .unwrap();
        assert_eq!(net.state, PlanState::Draft);
        assert!(net.postings.is_empty());
        assert_eq!(
            set.groups
                .iter()
                .find(|group| group.role == "tax_federal")
                .unwrap()
                .state,
            PlanState::Reconcile
        );
    }

    #[test]
    fn one_observation_cannot_fill_two_equal_hsa_slots() {
        let mut input = stub_input();
        input.hsa_employer_minor = 5_000;
        let observations: Vec<_> = matched().into_iter().filter(|row| row.id != "hr").collect();
        let set = compile_paycheck(&input, &accounts(), &observations).expect("compile");
        for role in ["hsa_employee", "hsa_employer"] {
            let group = set.groups.iter().find(|group| group.role == role).unwrap();
            assert_eq!(group.state, PlanState::Draft);
            assert!(group.postings.is_empty());
        }
    }

    #[test]
    fn more_than_four_deposit_legs_are_a_shape_fault() {
        let mut input = stub_input();
        input.deposits = vec![
            deposit("4242", 33_000),
            deposit("1111", 33_000),
            deposit("2222", 33_000),
            deposit("4242", 33_000),
            deposit("1111", 33_000),
        ];
        assert_eq!(
            compile_paycheck(&input, &accounts(), &[]).unwrap_err().code,
            "too_many_deposits"
        );
    }

    #[test]
    fn a_zero_line_is_not_a_group() {
        let set = compile_paycheck(&stub_input(), &accounts(), &matched()).expect("compile");
        assert!(set
            .groups
            .iter()
            .all(|group| group.role != "benefit_expense"));
        let text = format!("{set:?}");
        assert!(!text.contains("Synthetic"));
        assert!(!text.contains("Deposit"));
    }
}
