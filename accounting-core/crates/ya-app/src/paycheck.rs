//! Paycheck grouping for the review page (slice 7b, U28 wiring).
//!
//! A stored paystub (paystubs.sqlite) and the net-pay deposit observations it
//! names become one paycheck recipe occurrence: accounting-recipes
//! compile_paycheck builds every gross-to-net settlement group, matching each
//! deposit leg by account last 4, amount and the pay-date window. Pure rules
//! (instance id, account plan, claim) are plain functions; the kernel reads and
//! the one write (paycheck categories) are separate. Nothing here logs.
//!
//! Resolution fields (slice 7c): the deferral accounts (401k pre-tax, 401k
//! Roth, HSA), the five paycheck categories, and any deposit leg whose last 4
//! names more than one account. Each resolves by override, then saved recipe
//! default, then the anticipated value (the only fitting account, or the
//! category by name), else stays unresolved (slot_choices, resolve).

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
    pub name: String,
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

/// Slot choices: slot name to the chosen id. An account slot or a deposit slot
/// takes a financial account id; a category slot takes a ledger category id.
/// The same shape holds saved recipe defaults and per-commit overrides.
pub type Choices = BTreeMap<String, String>;

/// The app-context inputs of the review board: stored paystubs, this entity's
/// saved paycheck recipe defaults, and its saved rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewInputs {
    pub stubs: Vec<StubInput>,
    pub defaults: Choices,
    pub rules: Vec<crate::rules::SavedRule>,
    /// Saved mortgage_payment recipe defaults, keyed "<slot>.<loan id>" (slice 11).
    pub mortgage_defaults: Choices,
    /// This entity's slug, saved Amazon item rules and the entity list (slice 12).
    pub amazon: crate::amazon::AmazonInputs,
    /// The other entities and the inter-entity accounts (ADR 0013).
    pub cross: crate::cross_entity::CrossInputs,
}

/// Deferral account slots: (slot, label, financial kinds that may take it).
pub const ACCOUNT_SLOTS: [(&str, &str, &[&str]); 3] = [
    ("pre_tax_401k", "401k pre-tax", &["retirement"]),
    ("roth_401k", "401k Roth", &["retirement"]),
    ("hsa", "HSA (employee and employer)", &["hsa"]),
];

/// A deposit slot is "deposit." plus the leg's last 4. It appears only when
/// more than one deposit account shares that last 4.
pub const DEPOSIT_SLOT_PREFIX: &str = "deposit.";

/// Where a slot's value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Override,
    Default,
    Anticipated,
    Unresolved,
}

impl Source {
    pub fn code(self) -> &'static str {
        match self {
            Self::Override => "override",
            Self::Default => "default",
            Self::Anticipated => "anticipated",
            Self::Unresolved => "unresolved",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotTarget {
    Account,
    Category,
    Deposit,
}

/// One resolution field of a paycheck and how it resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotChoice {
    pub slot: String,
    pub label: String,
    pub target: SlotTarget,
    /// (id, name) the slot may take.
    pub candidates: Vec<(String, String)>,
    pub value: Option<String>,
    pub source: Source,
    /// A saved default that names no candidate any more (account changed).
    pub stale_default: bool,
    /// An override that names no candidate. Commit refuses it.
    pub rejected_override: bool,
}

impl SlotChoice {
    pub fn value_name(&self) -> Option<&str> {
        let value = self.value.as_deref()?;
        self.candidates
            .iter()
            .find(|(id, _)| id == value)
            .map(|(_, name)| name.as_str())
    }
}

/// Is this a slot name a paycheck can resolve?
pub fn valid_slot(slot: &str) -> bool {
    ACCOUNT_SLOTS.iter().any(|(name, _, _)| *name == slot)
        || CATEGORIES.iter().any(|(role, _, _)| *role == slot)
        || slot
            .strip_prefix(DEPOSIT_SLOT_PREFIX)
            .is_some_and(|d| d.len() == 4 && d.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub value: Option<String>,
    pub source: Source,
    pub stale_default: bool,
    pub rejected_override: bool,
}

/// Resolution order: the override, else the saved default, else the
/// anticipated value, else unresolved. Only candidates count. An override equal
/// to the default or the anticipated value reports that source.
pub fn resolve(
    candidates: &[(String, String)],
    chosen: Option<&str>,
    saved: Option<&str>,
    anticipated: Option<&str>,
) -> Resolved {
    let has = |id: &str| candidates.iter().any(|(c, _)| c == id);
    let saved_ok = saved.filter(|id| has(id));
    let anticipated_ok = anticipated.filter(|id| has(id));
    let mut out = Resolved {
        value: None,
        source: Source::Unresolved,
        stale_default: saved.is_some() && saved_ok.is_none(),
        rejected_override: false,
    };
    if let Some(id) = chosen {
        if has(id) {
            out.value = Some(id.to_string());
            out.source = if saved_ok == Some(id) {
                Source::Default
            } else if anticipated_ok == Some(id) {
                Source::Anticipated
            } else {
                Source::Override
            };
            return out;
        }
        out.rejected_override = true;
    }
    if let Some(id) = saved_ok {
        out.value = Some(id.to_string());
        out.source = Source::Default;
    } else if let Some(id) = anticipated_ok {
        out.value = Some(id.to_string());
        out.source = Source::Anticipated;
    }
    out
}

fn deposit_candidates<'a>(accounts: &'a [AccountRow], last4: &str) -> Vec<&'a AccountRow> {
    accounts
        .iter()
        .filter(|row| {
            row.last4.as_deref() == Some(last4)
                && DEPOSIT_KINDS.contains(&row.kind.as_str())
                && row.ledger_account_id.is_some()
        })
        .collect()
}

/// Every resolution field one paycheck needs: the deferral accounts its
/// amounts use (anticipated when exactly one account of the kind exists), the
/// five paycheck categories (anticipated by name), and any deposit leg whose
/// last 4 names more than one account. categories are (id, name, type).
pub fn slot_choices(
    input: &PaycheckGrossToNet,
    accounts: &[AccountRow],
    categories: &[(String, String, String)],
    named: &BTreeMap<&str, String>,
    defaults: &Choices,
    overrides: &Choices,
) -> Vec<SlotChoice> {
    let mut out = Vec::new();
    let mut push = |slot: String,
                    label: String,
                    target: SlotTarget,
                    candidates: Vec<(String, String)>,
                    anticipated: Option<String>| {
        let resolved = resolve(
            &candidates,
            overrides.get(&slot).map(String::as_str),
            defaults.get(&slot).map(String::as_str),
            anticipated.as_deref(),
        );
        out.push(SlotChoice {
            slot,
            label,
            target,
            candidates,
            value: resolved.value,
            source: resolved.source,
            stale_default: resolved.stale_default,
            rejected_override: resolved.rejected_override,
        });
    };
    for (slot, label, kinds) in ACCOUNT_SLOTS {
        let used = match slot {
            "pre_tax_401k" => input.pre_tax_401k_minor > 0,
            "roth_401k" => input.roth_401k_minor > 0,
            _ => input.hsa_employee_minor > 0 || input.hsa_employer_minor > 0,
        };
        if !used {
            continue;
        }
        let candidates: Vec<(String, String)> = accounts
            .iter()
            .filter(|row| kinds.contains(&row.kind.as_str()) && row.ledger_account_id.is_some())
            .map(|row| (row.financial_account_id.clone(), row.name.clone()))
            .collect();
        let anticipated = match candidates.as_slice() {
            [(id, _)] => Some(id.clone()),
            _ => None,
        };
        push(
            slot.to_string(),
            label.to_string(),
            SlotTarget::Account,
            candidates,
            anticipated,
        );
    }
    for (role, name, account_type) in CATEGORIES {
        let candidates: Vec<(String, String)> = categories
            .iter()
            .filter(|(_, _, kind)| kind == account_type)
            .map(|(id, name, _)| (id.clone(), name.clone()))
            .collect();
        push(
            role.to_string(),
            format!("Category: {name}"),
            SlotTarget::Category,
            candidates,
            named.get(role).cloned(),
        );
    }
    let mut seen = Vec::new();
    for leg in input.deposits.iter().filter(|leg| leg.amount_minor > 0) {
        let Some(last4) = leg.account_last4.as_deref() else {
            continue;
        };
        if seen.contains(&last4) {
            continue;
        }
        seen.push(last4);
        let rows = deposit_candidates(accounts, last4);
        if rows.len() > 1 {
            push(
                format!("{DEPOSIT_SLOT_PREFIX}{last4}"),
                format!("Deposit to the account ending {last4}"),
                SlotTarget::Deposit,
                rows.iter()
                    .map(|row| (row.financial_account_id.clone(), row.name.clone()))
                    .collect(),
                None,
            );
        }
    }
    out
}

/// Is any account or deposit field still unresolved?
pub fn account_unresolved(choices: &[SlotChoice]) -> bool {
    choices
        .iter()
        .any(|c| c.target != SlotTarget::Category && c.value.is_none())
}

/// The choices worth remembering as recipe defaults: every resolved field.
pub fn defaults_to_save(choices: &[SlotChoice]) -> Choices {
    choices
        .iter()
        .filter_map(|c| c.value.clone().map(|value| (c.slot.clone(), value)))
        .collect()
}

fn choice<'a>(choices: &'a [SlotChoice], slot: &str) -> Option<&'a str> {
    choices
        .iter()
        .find(|c| c.slot == slot)
        .and_then(|c| c.value.as_deref())
}

/// The account plan for one paycheck from its resolved fields. Deposits by
/// last 4 (one account, or the chosen one when the last 4 is shared; an
/// unresolved shared leg stays unmatched). A deferral with no account stays an
/// Expected movement. placeholder fills missing categories so a stub can claim
/// its deposits before the categories exist; that plan is never written.
pub fn paycheck_accounts(
    choices: &[SlotChoice],
    accounts: &[AccountRow],
    input: &PaycheckGrossToNet,
    placeholder: bool,
) -> Result<PaycheckAccounts, &'static str> {
    if !placeholder && choices.iter().any(|c| c.rejected_override) {
        return Err("bad_override");
    }
    let category = |role: &str| match choice(choices, role) {
        Some(id) => Ok(id.to_string()),
        None if placeholder => Ok("pending".to_string()),
        None => Err("paycheck_setup"),
    };
    let mut deposits = Vec::new();
    for leg in &input.deposits {
        let Some(last4) = leg.account_last4.as_deref() else {
            continue;
        };
        let rows = deposit_candidates(accounts, last4);
        let picked = match rows.as_slice() {
            [one] => Some(*one),
            [] => None,
            _ => choice(choices, &format!("{DEPOSIT_SLOT_PREFIX}{last4}"))
                .and_then(|id| rows.iter().copied().find(|r| r.financial_account_id == id)),
        };
        if let Some(row) = picked {
            let account = DepositAccount {
                last4: last4.to_string(),
                financial_account_id: row.financial_account_id.clone(),
                ledger_account_id: row.ledger_account_id.clone().unwrap_or_default(),
            };
            if !deposits.contains(&account) {
                deposits.push(account);
            }
        }
    }
    let deferral = |slot: &str| {
        let id = choice(choices, slot)?;
        let row = accounts.iter().find(|r| r.financial_account_id == id)?;
        Some(DeferralAccount {
            financial_account_id: row.financial_account_id.clone(),
            ledger_account_id: row.ledger_account_id.clone()?,
        })
    };
    Ok(PaycheckAccounts {
        wages_income_id: category("wages")?,
        fringe_income_id: category("fringe_income")?,
        fringe_expense_id: category("fringe_expense")?,
        tax_expense_id: category("tax")?,
        benefit_expense_id: category("benefit")?,
        deposits,
        pre_tax_401k: deferral("pre_tax_401k"),
        roth_401k: deferral("roth_401k"),
        hsa: deferral("hsa"),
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
            name: row.name,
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

/// Every leaf category as (id, name, type).
pub fn category_options(kernel: &Kernel) -> Result<Vec<(String, String, String)>, AppError> {
    Ok(kernel
        .ledger_categories()?
        .into_iter()
        .map(|row| (row.id, row.name, row.account_type))
        .collect())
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

/// The resolution fields of one stub against the entity.
pub fn choices_for(
    kernel: &Kernel,
    stub: &StubInput,
    defaults: &Choices,
    overrides: &Choices,
) -> Result<Vec<SlotChoice>, AppError> {
    let Some(input) = stub.input.as_ref() else {
        return Ok(Vec::new());
    };
    Ok(slot_choices(
        input,
        &entity_accounts(kernel)?,
        &category_options(kernel)?,
        &category_ids(kernel)?,
        defaults,
        overrides,
    ))
}

/// Compile one stub against the entity, the free observations and its fields.
pub fn compile_for(
    kernel: &Kernel,
    stub: &StubInput,
    free: &[MatchObservation],
    choices: &[SlotChoice],
) -> Result<ChangeSet, &'static str> {
    if let Some(blocker) = stub.blocker {
        return Err(blocker);
    }
    let input = stub.input.as_ref().ok_or("not_ready")?;
    let accounts = entity_accounts(kernel).map_err(|_| "paycheck_read")?;
    let plan = paycheck_accounts(choices, &accounts, input, false)?;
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
    choices: &[SlotChoice],
) -> Option<Claim> {
    let input = stub.input.as_ref()?;
    let accounts = entity_accounts(kernel).ok()?;
    let plan = paycheck_accounts(choices, &accounts, input, true).ok()?;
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
            name: format!("Demo {id}"),
            kind: kind.to_string(),
            last4: Some(last4.to_string()),
            ledger_account_id: Some(format!("L{id}")),
        }
    }

    type Catalog = (
        Vec<(String, String, String)>,
        BTreeMap<&'static str, String>,
    );

    /// The five paycheck categories as (id, name, type), plus their names by role.
    fn catalog() -> Catalog {
        let list = CATEGORIES
            .iter()
            .map(|(role, name, kind)| (format!("C-{role}"), name.to_string(), kind.to_string()))
            .collect();
        let named = CATEGORIES
            .iter()
            .map(|(role, _, _)| (*role, format!("C-{role}")))
            .collect();
        (list, named)
    }

    fn choices(
        input: &PaycheckGrossToNet,
        accounts: &[AccountRow],
        defaults: &Choices,
        overrides: &Choices,
    ) -> Vec<SlotChoice> {
        let (list, named) = catalog();
        slot_choices(input, accounts, &list, &named, defaults, overrides)
    }

    fn plan(input: &PaycheckGrossToNet, accounts: &[AccountRow]) -> PaycheckAccounts {
        let picked = choices(input, accounts, &Choices::new(), &Choices::new());
        paycheck_accounts(&picked, accounts, input, false).expect("plan")
    }

    fn with_deferrals() -> PaycheckGrossToNet {
        let mut input = input();
        input.taxes[0].amount_minor = 5_000;
        input.pre_tax_401k_minor = 8_000;
        input.roth_401k_minor = 2_000;
        input.hsa_employee_minor = 5_000;
        input
    }

    fn picks(pairs: &[(&str, &str)]) -> Choices {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn obs(id: &str, account: &str, amount: i64) -> MatchObservation {
        MatchObservation {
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
        }
    }

    #[test]
    fn instance_ids_are_stable_ulids() {
        let one = instance_id("identity-a");
        assert!(is_ulid(&one), "{one}");
        assert_eq!(one, instance_id("identity-a"));
        assert_ne!(one, instance_id("identity-b"));
    }

    #[test]
    fn resolve_prefers_override_then_default_then_anticipated() {
        let c = vec![
            ("A".to_string(), "a".to_string()),
            ("B".to_string(), "b".to_string()),
        ];
        let r = resolve(&c, Some("B"), Some("A"), Some("A"));
        assert_eq!(
            (r.value.as_deref(), r.source),
            (Some("B"), Source::Override)
        );
        let r = resolve(&c, Some("A"), Some("A"), None);
        assert_eq!(
            r.source,
            Source::Default,
            "an override equal to the default"
        );
        let r = resolve(&c, None, Some("A"), Some("B"));
        assert_eq!((r.value.as_deref(), r.source), (Some("A"), Source::Default));
        let r = resolve(&c, None, None, Some("B"));
        assert_eq!(
            (r.value.as_deref(), r.source),
            (Some("B"), Source::Anticipated)
        );
        let r = resolve(&c, None, None, None);
        assert_eq!((r.value, r.source), (None, Source::Unresolved));
    }

    #[test]
    fn a_default_for_a_changed_account_is_stale_and_falls_back() {
        let c = vec![("NEW".to_string(), "new".to_string())];
        let r = resolve(&c, None, Some("OLD"), Some("NEW"));
        assert!(r.stale_default);
        assert_eq!(
            (r.value.as_deref(), r.source),
            (Some("NEW"), Source::Anticipated)
        );
        let r = resolve(&c, Some("ELSEWHERE"), None, None);
        assert!(r.rejected_override);
        assert_eq!(r.value, None);
    }

    #[test]
    fn slots_anticipate_the_only_hsa_and_leave_two_401ks_unresolved() {
        let accounts = vec![
            row("A", "checking", "1111"),
            row("B", "savings", "2222"),
            row("C", "savings", "3333"),
            row("H", "hsa", "6666"),
            row("K1", "retirement", "4444"),
            row("K2", "retirement", "5555"),
        ];
        let input = with_deferrals();
        let got = choices(&input, &accounts, &Choices::new(), &Choices::new());
        let by = |slot: &str| got.iter().find(|c| c.slot == slot).expect(slot).clone();
        assert_eq!(by("hsa").value.as_deref(), Some("H"));
        assert_eq!(by("hsa").source, Source::Anticipated);
        assert_eq!(by("pre_tax_401k").source, Source::Unresolved);
        assert_eq!(
            by("pre_tax_401k").candidates.len(),
            2,
            "only retirement accounts"
        );
        assert_eq!(by("tax").source, Source::Anticipated);
        assert!(account_unresolved(&got));
        let plan = paycheck_accounts(&got, &accounts, &input, false).expect("plan");
        assert!(plan.pre_tax_401k.is_none());
        assert_eq!(
            plan.hsa.map(|h| h.ledger_account_id),
            Some("LH".to_string())
        );

        let defaults = picks(&[("pre_tax_401k", "K1"), ("roth_401k", "K2")]);
        let saved = choices(&input, &accounts, &defaults, &Choices::new());
        assert!(!account_unresolved(&saved));
        let plan = paycheck_accounts(&saved, &accounts, &input, false).expect("plan");
        assert_eq!(
            plan.pre_tax_401k.map(|d| d.financial_account_id),
            Some("K1".into())
        );
        assert_eq!(
            plan.roth_401k.map(|d| d.financial_account_id),
            Some("K2".into())
        );

        // The account changed: K1 is gone, a new K3 takes its place.
        let moved = [
            accounts[..4].to_vec(),
            vec![
                row("K2", "retirement", "5555"),
                row("K3", "retirement", "7777"),
            ],
        ]
        .concat();
        let after = choices(&input, &moved, &defaults, &Choices::new());
        let pre = after
            .iter()
            .find(|c| c.slot == "pre_tax_401k")
            .expect("slot");
        assert!(pre.stale_default && pre.value.is_none());
        let fixed = choices(&input, &moved, &defaults, &picks(&[("pre_tax_401k", "K3")]));
        let saved = defaults_to_save(&fixed);
        assert_eq!(saved.get("pre_tax_401k").map(String::as_str), Some("K3"));
        assert_eq!(saved.get("roth_401k").map(String::as_str), Some("K2"));
        assert_eq!(
            saved.get("hsa").map(String::as_str),
            Some("H"),
            "anticipated is remembered"
        );
    }

    #[test]
    fn overrides_complete_deferrals_so_nothing_stays_expected() {
        let accounts = vec![
            row("A", "checking", "1111"),
            row("B", "savings", "2222"),
            row("C", "savings", "3333"),
            row("H", "hsa", "6666"),
            row("K1", "retirement", "4444"),
            row("K2", "retirement", "5555"),
        ];
        let input = with_deferrals();
        let free = vec![
            obs("O1", "A", 20_000),
            obs("O2", "B", 30_000),
            obs("O3", "C", 30_000),
            obs("O4", "K1", 8_000),
            obs("O5", "K2", 2_000),
            obs("O6", "H", 5_000),
        ];
        let open = choices(&input, &accounts, &Choices::new(), &Choices::new());
        let set = compile_paycheck(
            &input,
            &paycheck_accounts(&open, &accounts, &input, false).expect("plan"),
            &free,
        )
        .expect("compile");
        let before = claim(&set);
        assert_eq!(
            before.expected,
            vec!["pre_tax_401k".to_string(), "roth_401k".to_string()]
        );
        let picked = choices(
            &input,
            &accounts,
            &Choices::new(),
            &picks(&[("pre_tax_401k", "K1"), ("roth_401k", "K2")]),
        );
        let set = compile_paycheck(
            &input,
            &paycheck_accounts(&picked, &accounts, &input, false).expect("plan"),
            &free,
        )
        .expect("compile");
        let after = claim(&set);
        assert!(after.expected.is_empty(), "{:?}", after.expected);
        assert_eq!(after.members.len(), 6);
        assert!(set.groups.iter().all(|g| g.state == PlanState::Reconcile));
    }

    #[test]
    fn a_shared_last4_is_a_deposit_slot_until_picked() {
        let accounts = vec![
            row("A", "checking", "1111"),
            row("A2", "savings", "1111"),
            row("B", "savings", "2222"),
            row("C", "savings", "3333"),
        ];
        let got = choices(&input(), &accounts, &Choices::new(), &Choices::new());
        let slot = got
            .iter()
            .find(|c| c.slot == "deposit.1111")
            .expect("deposit slot");
        assert_eq!(slot.target, SlotTarget::Deposit);
        assert_eq!(slot.source, Source::Unresolved);
        assert!(account_unresolved(&got));
        let unpicked = paycheck_accounts(&got, &accounts, &input(), false).expect("plan");
        assert!(
            unpicked.deposits.iter().all(|d| d.last4 != "1111"),
            "an unresolved shared leg stays unmatched"
        );
        let free = vec![
            obs("O1", "A2", 20_000),
            obs("O2", "B", 30_000),
            obs("O3", "C", 30_000),
        ];
        let set = compile_paycheck(&input(), &unpicked, &free).expect("compile");
        assert!(!claim(&set).net_matched);
        let picked = choices(
            &input(),
            &accounts,
            &Choices::new(),
            &picks(&[("deposit.1111", "A2")]),
        );
        let plan = paycheck_accounts(&picked, &accounts, &input(), false).expect("plan");
        let set = compile_paycheck(&input(), &plan, &free).expect("compile");
        assert!(claim(&set).net_matched);
    }

    #[test]
    fn account_plan_gates_on_categories_and_refused_picks() {
        let accounts = vec![
            row("A", "checking", "1111"),
            row("B", "savings", "2222"),
            row("C", "credit_card", "3333"),
        ];
        let none = slot_choices(
            &input(),
            &accounts,
            &[],
            &BTreeMap::new(),
            &Choices::new(),
            &Choices::new(),
        );
        assert_eq!(
            paycheck_accounts(&none, &accounts, &input(), false),
            Err("paycheck_setup")
        );
        let placeholder = paycheck_accounts(&none, &accounts, &input(), true).expect("placeholder");
        assert_eq!(placeholder.tax_expense_id, "pending");
        let plan = plan(&input(), &accounts);
        let last4: Vec<&str> = plan.deposits.iter().map(|d| d.last4.as_str()).collect();
        assert_eq!(last4, vec!["1111", "2222"], "a card cannot take a deposit");
        let refused = choices(
            &input(),
            &accounts,
            &Choices::new(),
            &picks(&[("tax", "C-wages")]),
        );
        assert_eq!(
            paycheck_accounts(&refused, &accounts, &input(), false),
            Err("bad_override"),
            "an income category cannot take taxes"
        );
        let other = choices(
            &input(),
            &accounts,
            &Choices::new(),
            &picks(&[("tax", "C-benefit")]),
        );
        assert_eq!(
            paycheck_accounts(&other, &accounts, &input(), false)
                .expect("plan")
                .tax_expense_id,
            "C-benefit"
        );
    }

    #[test]
    fn slot_names_are_a_closed_set() {
        for slot in [
            "pre_tax_401k",
            "roth_401k",
            "hsa",
            "wages",
            "tax",
            "deposit.1111",
        ] {
            assert!(valid_slot(slot), "{slot}");
        }
        for slot in [
            "",
            "deposit.",
            "deposit.12a4",
            "deposit.12345",
            "net_pay",
            "o.hsa",
        ] {
            assert!(!valid_slot(slot), "{slot}");
        }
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
            half: None,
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
        let plan = plan(&input(), &accounts);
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
