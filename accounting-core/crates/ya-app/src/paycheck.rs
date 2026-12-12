//! Paycheck grouping for the review page (slice 7b, U28 wiring).
//!
//! A stored paystub (paystubs.sqlite) and the net-pay deposit observations it
//! names become one paycheck recipe occurrence: accounting-recipes
//! compile_paycheck builds every gross-to-net settlement group, matching each
//! deposit leg by account last 4, amount and the pay-date window. Pure rules
//! (instance id, account plan, claim) are plain functions; the kernel reads and
//! the one write (paycheck categories) are separate. Nothing here logs.

use std::collections::BTreeMap;

use accounting_kernel::v2::{AccountType, Kernel, LedgerKind, MatchObservation, NewLedgerAccount};
use accounting_recipes::v2::{
    compile_paycheck, ChangeSet, DeferralAccount, DepositAccount, PaycheckAccounts, PlanState,
    PlannedMember,
};
use paystub_adapter::check::{CheckedStub, PaycheckGrossToNet};
use paystub_adapter::parse::sha256_hex;

use crate::error::AppError;
use crate::service::Books;

/// One stored paystub as the review board needs it. No labels, no text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StubInput {
    pub identity: String,
    pub pay_date: String,
    pub input: Option<PaycheckGrossToNet>,
    /// Why the stub cannot compile yet (an issue code, unmapped_label, not_ready).
    pub blocker: Option<&'static str>,
    pub deposit_last4: Vec<String>,
}

/// Plain view of a CheckedStub. Current Period only; Year To Date is ignored.
pub fn stub_input(checked: &CheckedStub) -> StubInput {
    let blocker = if let Some(issue) = checked.issues.first() {
        Some(issue.code)
    } else if checked
        .warnings
        .iter()
        .any(|warning| warning.code == "unmapped_label")
    {
        Some("unmapped_label")
    } else if checked.recipe_input.is_none() {
        Some("not_ready")
    } else {
        None
    };
    let mut deposit_last4: Vec<String> = checked
        .printed
        .lines
        .iter()
        .filter_map(|line| line.account_last4.clone())
        .collect();
    deposit_last4.sort();
    deposit_last4.dedup();
    StubInput {
        identity: checked.printed.identity.clone(),
        pay_date: checked.printed.pay_date.clone(),
        input: if blocker.is_none() {
            checked.recipe_input.clone()
        } else {
            None
        },
        blocker,
        deposit_last4,
    }
}

/// Every stored stub, re-checked against the current label map.
pub fn load_stubs(books: &Books) -> Result<Vec<StubInput>, AppError> {
    Ok(crate::paystubs::stored(books, 1000)?
        .iter()
        .map(|(_, result)| stub_input(&result.checked))
        .collect())
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// The paycheck's settlement instance id: a ULID-shaped value from the stub
/// identity, so the same paycheck always gets the same id and a second commit
/// is refused (one paycheck, one instance).
pub fn instance_id(identity: &str) -> String {
    let hex = sha256_hex(format!("ya-paycheck/1\0{identity}").as_bytes());
    let value = u128::from_str_radix(&hex[..32], 16).unwrap_or(0) >> 2;
    (0..26)
        .map(|index| {
            let shift = 125 - 5 * index;
            CROCKFORD[((value >> shift) & 31) as usize] as char
        })
        .collect()
}

/// Paycheck categories the app creates on request, by role: (role, name, type).
/// Reversible default: the owner can rename them later.
pub const CATEGORIES: [(&str, &str, &str); 5] = [
    ("wages", "Wages", "income"),
    ("fringe_income", "Employer-paid benefits (income)", "income"),
    ("fringe_expense", "Employer-paid benefits", "expense"),
    ("tax", "Payroll taxes", "expense"),
    ("benefit", "Benefit deductions", "expense"),
];

/// One financial account of the entity, as plain values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRow {
    pub financial_account_id: String,
    pub kind: String,
    pub last4: Option<String>,
    pub ledger_account_id: Option<String>,
}

const DEPOSIT_KINDS: [&str; 5] = ["checking", "savings", "hsa", "cash", "brokerage"];

/// Does any deposit leg of the stub land in this entity?
pub fn belongs(stub: &StubInput, accounts: &[AccountRow]) -> bool {
    stub.deposit_last4.iter().any(|last4| {
        accounts.iter().any(|row| {
            row.last4.as_deref() == Some(last4.as_str())
                && DEPOSIT_KINDS.contains(&row.kind.as_str())
        })
    })
}

/// The account plan for one paycheck. Deposits by last 4. HSA is the entity's
/// only HSA account, if exactly one exists. 401k slots stay Expected movements
/// (no account in the books) until a later slice adds an account picker.
pub fn paycheck_accounts(
    categories: &BTreeMap<&str, String>,
    accounts: &[AccountRow],
    input: &PaycheckGrossToNet,
) -> Result<PaycheckAccounts, &'static str> {
    let category = |role: &str| categories.get(role).cloned().ok_or("paycheck_setup");
    let mut deposits = Vec::new();
    for leg in &input.deposits {
        let Some(last4) = leg.account_last4.as_deref() else {
            continue;
        };
        for row in accounts.iter().filter(|row| {
            row.last4.as_deref() == Some(last4) && DEPOSIT_KINDS.contains(&row.kind.as_str())
        }) {
            if let Some(ledger) = &row.ledger_account_id {
                let account = DepositAccount {
                    last4: last4.to_string(),
                    financial_account_id: row.financial_account_id.clone(),
                    ledger_account_id: ledger.clone(),
                };
                if !deposits.contains(&account) {
                    deposits.push(account);
                }
            }
        }
    }
    let hsas: Vec<&AccountRow> = accounts
        .iter()
        .filter(|row| row.kind == "hsa" && row.ledger_account_id.is_some())
        .collect();
    let hsa = match hsas.as_slice() {
        [one] => Some(DeferralAccount {
            financial_account_id: one.financial_account_id.clone(),
            ledger_account_id: one.ledger_account_id.clone().unwrap_or_default(),
        }),
        _ => None,
    };
    Ok(PaycheckAccounts {
        wages_income_id: category("wages")?,
        fringe_income_id: category("fringe_income")?,
        fringe_expense_id: category("fringe_expense")?,
        tax_expense_id: category("tax")?,
        benefit_expense_id: category("benefit")?,
        deposits,
        pre_tax_401k: None,
        roth_401k: None,
        hsa,
    })
}

/// What a compiled paycheck takes from the books: observation members, the
/// open Expected-movement roles, and whether every net-pay leg matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub members: Vec<String>,
    pub expected: Vec<String>,
    pub net_matched: bool,
}

pub fn claim(set: &ChangeSet) -> Claim {
    let mut members = Vec::new();
    let mut expected = Vec::new();
    let mut net_matched = false;
    for group in &set.groups {
        match group.state {
            PlanState::Reconcile => {
                if group.role == "net_pay" {
                    net_matched = true;
                }
                members.extend(group.links.iter().map(|link| link.observation_id.clone()));
            }
            PlanState::Draft => {
                for member in &group.members {
                    match member {
                        PlannedMember::Observation { observation_id, .. } => {
                            members.push(observation_id.clone())
                        }
                        PlannedMember::Expected { role } => expected.push(role.clone()),
                    }
                }
            }
        }
    }
    members.sort();
    members.dedup();
    Claim {
        members,
        expected,
        net_matched,
    }
}

/// The entity's financial accounts with their first ledger account.
pub fn entity_accounts(kernel: &Kernel) -> Result<Vec<AccountRow>, AppError> {
    let mut out = Vec::new();
    for row in kernel.list_financial_accounts()? {
        let ledger = kernel
            .ledger_accounts_for_financial_account(&row.id)?
            .into_iter()
            .map(|ledger| ledger.id)
            .min();
        out.push(AccountRow {
            financial_account_id: row.id,
            kind: row.kind,
            last4: row.last4,
            ledger_account_id: ledger,
        });
    }
    Ok(out)
}

/// The paycheck categories that exist, by role.
pub fn category_ids(kernel: &Kernel) -> Result<BTreeMap<&'static str, String>, AppError> {
    let mut out = BTreeMap::new();
    for (role, name, account_type) in CATEGORIES {
        if let Some(row) = kernel
            .ledger_categories_named(name)?
            .into_iter()
            .filter(|row| row.account_type == account_type)
            .min_by(|a, b| a.id.cmp(&b.id))
        {
            out.insert(role, row.id);
        }
    }
    Ok(out)
}

/// Create the missing paycheck categories in one commit. Returns how many.
pub fn ensure_categories(kernel: &mut Kernel, expected_revision: i64) -> Result<usize, AppError> {
    let have = category_ids(kernel)?;
    let missing: Vec<_> = CATEGORIES
        .iter()
        .filter(|(role, _, _)| !have.contains_key(role))
        .collect();
    if missing.is_empty() {
        return Ok(0);
    }
    let mut tx = kernel
        .begin_transaction(Some(expected_revision))
        .map_err(|err| AppError::new("stale_revision", format!("code={}", err.code.as_str())))?;
    for (_, name, account_type) in &missing {
        tx.create_ledger_account(NewLedgerAccount {
            id: None,
            financial_account_id: None,
            account_type: if *account_type == "income" {
                AccountType::Income
            } else {
                AccountType::Expense
            },
            kind: LedgerKind::Category,
            parent_id: None,
            name: name.to_string(),
        })?;
    }
    tx.commit()?;
    Ok(missing.len())
}

/// Compile one stub against the entity and the free observations.
pub fn compile_for(
    kernel: &Kernel,
    stub: &StubInput,
    free: &[MatchObservation],
) -> Result<ChangeSet, &'static str> {
    if let Some(blocker) = stub.blocker {
        return Err(blocker);
    }
    let input = stub.input.as_ref().ok_or("not_ready")?;
    let accounts = entity_accounts(kernel).map_err(|_| "paycheck_read")?;
    let categories = category_ids(kernel).map_err(|_| "paycheck_read")?;
    let plan = paycheck_accounts(&categories, &accounts, input)?;
    let mut set = compile_paycheck(input, &plan, free).map_err(|fault| fault.code)?;
    set.settlement_instance_id = Some(instance_id(&stub.identity));
    Ok(set)
}

/// The claim a stub would make before its categories exist, so its deposit
/// legs are not offered to other recipes. Placeholder ledgers are never written.
pub fn claim_before_setup(
    kernel: &Kernel,
    stub: &StubInput,
    free: &[MatchObservation],
) -> Option<Claim> {
    let input = stub.input.as_ref()?;
    let accounts = entity_accounts(kernel).ok()?;
    let placeholders: BTreeMap<&str, String> = CATEGORIES
        .iter()
        .map(|(role, _, _)| (*role, "pending".to_string()))
        .collect();
    let plan = paycheck_accounts(&placeholders, &accounts, input).ok()?;
    compile_paycheck(input, &plan, free)
        .ok()
        .map(|set| claim(&set))
}

#[cfg(test)]
mod tests {
    use super::*;
    use accounting_kernel::v2::is_ulid;
    use accounting_recipes::v2::{PlannedGroup, PlannedLink, PAYCHECK, VERSION};
    use paystub_adapter::check::{Amount, DepositLeg, YearToDate};

    fn input() -> PaycheckGrossToNet {
        let amount = |role: &str, minor: i64| Amount {
            label: role.to_string(),
            role: Some(role.to_string()),
            filing_status: None,
            amount_minor: minor,
            ytd_minor: None,
        };
        let leg = |last4: &str, minor: i64| DepositLeg {
            label: "deposit".to_string(),
            account_last4: Some(last4.to_string()),
            amount_minor: minor,
            ytd_minor: Some(minor * 9),
        };
        PaycheckGrossToNet {
            recipe: "paycheck_gross_to_net",
            effective_date: "2025-10-15".to_string(),
            period_start: "2025-10-01".to_string(),
            period_end: "2025-10-15".to_string(),
            currency: "USD",
            gross_minor: 100_000,
            earnings: vec![amount("earnings_regular", 100_000)],
            taxes: vec![amount("tax_federal", 20_000)],
            pre_tax_401k_minor: 0,
            roth_401k_minor: 0,
            hsa_employee_minor: 0,
            hsa_employer_minor: 0,
            benefit_deductions: vec![],
            employer_paid: vec![],
            net_pay_minor: 80_000,
            deposits: vec![
                leg("1111", 20_000),
                leg("2222", 30_000),
                leg("3333", 30_000),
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

    fn row(id: &str, kind: &str, last4: &str) -> AccountRow {
        AccountRow {
            financial_account_id: id.to_string(),
            kind: kind.to_string(),
            last4: Some(last4.to_string()),
            ledger_account_id: Some(format!("L{id}")),
        }
    }

    fn categories() -> BTreeMap<&'static str, String> {
        CATEGORIES
            .iter()
            .map(|(role, _, _)| (*role, format!("C-{role}")))
            .collect()
    }

    #[test]
    fn instance_ids_are_stable_ulids() {
        let one = instance_id("identity-a");
        assert!(is_ulid(&one), "{one}");
        assert_eq!(one, instance_id("identity-a"));
        assert_ne!(one, instance_id("identity-b"));
    }

    #[test]
    fn account_plan_needs_categories_and_maps_deposits_by_last4() {
        let accounts = vec![
            row("A", "checking", "1111"),
            row("B", "savings", "2222"),
            row("C", "credit_card", "3333"),
            row("H", "hsa", "9999"),
        ];
        assert_eq!(
            paycheck_accounts(&BTreeMap::new(), &accounts, &input()),
            Err("paycheck_setup")
        );
        let plan = paycheck_accounts(&categories(), &accounts, &input()).expect("plan");
        let last4: Vec<&str> = plan.deposits.iter().map(|d| d.last4.as_str()).collect();
        assert_eq!(last4, vec!["1111", "2222"], "a card cannot take a deposit");
        assert_eq!(
            plan.hsa.as_ref().map(|h| h.financial_account_id.as_str()),
            Some("H")
        );
        assert!(plan.pre_tax_401k.is_none() && plan.roth_401k.is_none());
        let two_hsas = [accounts.clone(), vec![row("I", "hsa", "8888")]].concat();
        assert!(paycheck_accounts(&categories(), &two_hsas, &input())
            .expect("plan")
            .hsa
            .is_none());
    }

    #[test]
    fn belongs_follows_deposit_last4() {
        let stub = StubInput {
            identity: "x".into(),
            pay_date: "2025-10-15".into(),
            input: None,
            blocker: None,
            deposit_last4: vec!["1111".into()],
        };
        assert!(belongs(&stub, &[row("A", "checking", "1111")]));
        assert!(!belongs(&stub, &[row("A", "credit_card", "1111")]));
        assert!(!belongs(&stub, &[row("A", "checking", "4444")]));
    }

    #[test]
    fn claim_lists_members_and_open_slots() {
        let group = |role: &str,
                     state: PlanState,
                     links: Vec<PlannedLink>,
                     members: Vec<PlannedMember>| PlannedGroup {
            role: role.to_string(),
            state,
            effective_date: "2025-10-15".into(),
            description: role.to_string(),
            postings: vec![],
            links,
            refund: None,
            members,
        };
        let set = ChangeSet {
            recipe_id: PAYCHECK,
            recipe_version: VERSION,
            settlement_instance_id: None,
            groups: vec![
                group(
                    "net_pay",
                    PlanState::Reconcile,
                    vec![
                        PlannedLink {
                            line_index: 0,
                            observation_id: "O2".into(),
                        },
                        PlannedLink {
                            line_index: 1,
                            observation_id: "O1".into(),
                        },
                    ],
                    vec![],
                ),
                group(
                    "pre_tax_401k",
                    PlanState::Draft,
                    vec![],
                    vec![PlannedMember::Expected {
                        role: "pre_tax_401k".into(),
                    }],
                ),
            ],
        };
        let claim = claim(&set);
        assert_eq!(claim.members, vec!["O1".to_string(), "O2".to_string()]);
        assert_eq!(claim.expected, vec!["pre_tax_401k".to_string()]);
        assert!(claim.net_matched);
    }

    #[test]
    fn compile_matches_a_three_leg_split_and_ignores_ytd() {
        let accounts = vec![
            row("A", "checking", "1111"),
            row("B", "savings", "2222"),
            row("C", "savings", "3333"),
        ];
        let plan = paycheck_accounts(&categories(), &accounts, &input()).expect("plan");
        let obs = |id: &str, account: &str, amount: i64| MatchObservation {
            id: id.to_string(),
            external_id: id.to_string(),
            financial_account_id: account.to_string(),
            occurred_date: "2025-10-15".to_string(),
            direction: "inflow".to_string(),
            amount_minor: amount,
            currency: "USD".to_string(),
            account_kind: "checking".to_string(),
            tracking_mode: "transparent".to_string(),
            ledger_account_id: Some(format!("L{account}")),
            account_type: Some("asset".to_string()),
        };
        let free = vec![
            obs("O1", "A", 20_000),
            obs("O2", "B", 30_000),
            obs("O3", "C", 30_000),
        ];
        let set = compile_paycheck(&input(), &plan, &free).expect("compile");
        let claim = claim(&set);
        assert!(claim.net_matched);
        assert_eq!(claim.members.len(), 3);
        let partial = compile_paycheck(&input(), &plan, &free[..2]).expect("compile");
        let open = super::claim(&partial);
        assert!(!open.net_matched);
        assert_eq!(open.expected, vec!["net_pay".to_string()]);
    }
}
