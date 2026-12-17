//! Review page view models, formatting and form validation (slice 7).
//!
//! Pure functions over plain values: no kernel, no I/O. Every dynamic value
//! goes through esc. No JavaScript: links, GET filters and POST forms only.

use accounting_kernel::v2::is_ulid;

use crate::amazon::{AmazonDetail, AmazonInputs, GroupKind as AmazonKind, Picks, RuleKind};
use crate::cross_entity::Counterpart;
use crate::html::{esc, hidden, option};
use crate::mortgage::{
    edit_legs, DisbursementStatus, LegEdit, LegProblem, LegRole, LegSource, MortgageDetail, Stored,
    MAX_LEGS,
};
use crate::paycheck::{valid_slot, Choices, SlotChoice};
use crate::review::{
    category_type, next_step, run_plan, GroupKind, NextStep, Preview, ReviewBoard, ReviewGroup,
    ReviewMember, RuleRow,
};
use crate::rules::Scope;
use crate::scan_detail::money;
use crate::worklist::is_month;

pub type Form = Vec<(String, String)>;

fn field<'a>(form: &'a Form, name: &str) -> &'a str {
    form.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .unwrap_or("")
}

/// A YYYY-MM month, or None.
pub fn clean_month(value: &str) -> Option<String> {
    let value = value.trim();
    is_month(value).then(|| value.to_string())
}

/// A group key, observation id or category id: ASCII letters, digits, '.' and '_' only,
/// so it is safe in a Location header and a query string without encoding.
pub fn clean_token(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()
        && value.len() <= 400
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_'))
    .then(|| value.to_string())
}

fn revision(form: &Form) -> Result<i64, &'static str> {
    field(form, "rev")
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|rev| *rev >= 0)
        .ok_or("bad_form")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupForm {
    pub key: String,
    pub rev: i64,
    pub category: Option<String>,
    pub month: Option<String>,
    /// Per-leg categories of a split hint group (split.<i>).
    pub split: Vec<String>,
}

/// Commit and Clear recipe forms: key, rev, optional category and month.
pub fn parse_group_form(form: &Form) -> Result<GroupForm, &'static str> {
    Ok(GroupForm {
        key: clean_token(field(form, "key")).ok_or("bad_form")?,
        rev: revision(form)?,
        category: clean_token(field(form, "category")),
        month: clean_month(field(form, "month")),
        split: parse_split_picks(form),
    })
}

/// Overrides from a form or query: o.<slot>=<id>. Empty values are skipped;
/// an unknown slot or an id that is not a ULID refuses the whole set.
pub fn parse_overrides(form: &Form) -> Result<Choices, &'static str> {
    let mut out = Choices::new();
    for (key, value) in form {
        let Some(slot) = key.strip_prefix("o.") else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if !(valid_slot(slot) || crate::mortgage::valid_slot(slot)) || !is_ulid(value) {
            return Err("bad_override");
        }
        out.insert(slot.to_string(), value.to_string());
    }
    Ok(out)
}

/// The Commit form's "also save as defaults" box.
pub fn wants_save_default(form: &Form) -> bool {
    field(form, "save_default") == "1"
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultsForm {
    pub key: String,
    pub month: Option<String>,
    pub overrides: Choices,
}

/// Save as defaults: the paycheck key, month, and the o.<slot> picks.
pub fn parse_defaults_form(form: &Form) -> Result<DefaultsForm, &'static str> {
    Ok(DefaultsForm {
        key: clean_token(field(form, "key")).ok_or("bad_form")?,
        month: clean_month(field(form, "month")),
        overrides: parse_overrides(form)?,
    })
}

/// The Paycheck accounts section: one select per resolution field, a GET
/// preview button and a POST Save as defaults button (formaction, no JS).
fn slots_form(
    slug: &str,
    board: &ReviewBoard,
    group: &ReviewGroup,
    slots: &[SlotChoice],
) -> String {
    let month = board.month.as_deref().unwrap_or("");
    let mut body = format!(
        "<section><h2>{}</h2><p class=\"muted\">Each line uses your pick, else the saved default, else the only account that fits. Preview to check the journal; Save as defaults to remember the picks for {}.</p>\
<form method=\"get\" action=\"/e/{}/review/group\">{}{}<table><thead><tr><th>Line</th><th>Resolved</th><th>Source</th><th>Choose</th></tr></thead><tbody>",
        if group.recipe_id == "mortgage_payment" { "Mortgage accounts (this loan)" } else { "Paycheck accounts" },
        if group.recipe_id == "mortgage_payment" { "this loan's later payments" } else { "later paychecks" },
        esc(slug),
        hidden("key", &group.key),
        hidden("month", month)
    );
    for slot in slots {
        let mut options = option("", "(none)", slot.value.is_none());
        for (id, name) in &slot.candidates {
            options.push_str(&option(
                id,
                name,
                slot.value.as_deref() == Some(id.as_str()),
            ));
        }
        let mut source = slot.source.code().to_string();
        if slot.stale_default {
            source.push_str(", saved default no longer fits");
        }
        if slot.rejected_override {
            source.push_str(", pick refused");
        }
        body.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td><select name=\"o.{}\">{}</select></td></tr>",
            esc(&slot.label),
            esc(slot.value_name().unwrap_or("\u{2014}")),
            esc(&source),
            esc(&slot.slot),
            options
        ));
    }
    body.push_str(&format!(
        "</tbody></table><div class=\"row\"><button>Preview with these accounts</button>\
<button class=\"alt\" formmethod=\"post\" formaction=\"/e/{}/review/defaults\">Save as defaults</button></div></form></section>",
        esc(slug)
    ));
    body
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleForm {
    pub key: String,
    pub month: Option<String>,
    /// The chosen scope code; None means the whole account (or the pair).
    pub scope: Option<String>,
    /// The typed description regex, for the account_regex scope. Validated
    /// when the rule is made, never echoed back.
    pub pattern: Option<String>,
}

/// Make a rule: the committed group's key and the month to return to.
pub fn parse_rule_form(form: &Form) -> Result<RuleForm, &'static str> {
    Ok(RuleForm {
        key: clean_token(field(form, "key")).ok_or("bad_form")?,
        month: clean_month(field(form, "month")),
        scope: match field(form, "scope").trim() {
            "" => None,
            raw => Some(clean_token(raw).ok_or("rule_scope")?),
        },
        pattern: Some(field(form, "description_regex").to_string())
            .filter(|p| !p.trim().is_empty()),
    })
}

/// The Rules list (UX Q3, minimal): scope, condition, effect, source group,
/// hit count, last used, and what each rule proposes now. Edit, disable and
/// delete are later work (plan section 11).
pub fn render_rules(
    slug: &str,
    division: &str,
    rows: &[RuleRow],
    month: Option<&str>,
    notice: Option<&str>,
) -> String {
    let mut body = format!("<h1>{} \u{b7} Saved rules</h1>", esc(division));
    body.push_str(&notice_html(notice));
    body.push_str(
        "<p class=\"muted\">A saved rule only pre-fills a suggestion of the same recipe type in the same scope. It never commits. Make one from a committed group's page.</p>",
    );
    if rows.is_empty() {
        body.push_str("<p class=\"muted\">No saved rules yet.</p>");
    } else {
        body.push_str("<table><thead><tr><th>Rule</th><th>Recipe type</th><th>Scope</th><th>Condition</th><th>Effect</th><th>Made from</th><th class=\"num\">Hits</th><th>Last used</th><th class=\"num\">Proposing now</th></tr></thead><tbody>");
        for row in rows {
            let rule = &row.rule;
            let condition = match &rule.scope {
                Scope::Account { .. } => format!("Account {}", row.accounts.join("")),
                Scope::AccountRegex {
                    description_regex, ..
                } => format!(
                    "Account {} \u{b7} description matches /{}/ (case-insensitive)",
                    row.accounts.join(""),
                    description_regex
                ),
                Scope::AccountPair { .. } => format!("From {}", row.accounts.join(" to ")),
            };
            let proposing = if row.conflicting > 0 {
                format!("{} ({} in conflict)", row.proposing, row.conflicting)
            } else {
                row.proposing.to_string()
            };
            body.push_str(&format!(
                "<tr id=\"rule-{}\"><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td><a href=\"{}\">{}</a></td><td class=\"num\">{}</td><td>{}</td><td class=\"num\">{}</td></tr>",
                esc(&rule.id),
                esc(&rule.id),
                esc(&rule.recipe_id),
                esc(rule.scope.kind()),
                esc(&condition),
                esc(&row
                    .category_name
                    .as_ref()
                    .map(|name| format!("category {name}"))
                    .unwrap_or_else(|| "propose the recipe type".to_string())),
                group_href(slug, &format!("r.{}", rule.source_group_id), month),
                esc(&rule.source_group_id),
                rule.hits,
                esc(rule.last_used_at.as_deref().unwrap_or("\u{2014}")),
                esc(&proposing)
            ));
        }
        body.push_str("</tbody></table>");
    }
    body.push_str(&format!(
        "<p><a href=\"/e/{}/review{}\">Back to the review page</a></p>",
        esc(slug),
        back_query(month, &[])
    ));
    body
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoidForm {
    pub key: Option<String>,
    pub observation_id: String,
    pub reason: String,
    pub rev: i64,
    pub month: Option<String>,
}

pub fn parse_void_form(form: &Form) -> Result<VoidForm, &'static str> {
    let reason = field(form, "reason");
    if !matches!(reason, "duplicate" | "extraction_error" | "other") {
        return Err("void_reason");
    }
    Ok(VoidForm {
        key: clean_token(field(form, "key")),
        observation_id: clean_token(field(form, "observation")).ok_or("bad_form")?,
        reason: reason.to_string(),
        rev: revision(form)?,
        month: clean_month(field(form, "month")),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryForm {
    pub key: String,
    pub name: String,
    pub account_type: String,
    pub rev: i64,
    pub month: Option<String>,
}

pub fn parse_category_form(form: &Form) -> Result<CategoryForm, &'static str> {
    let account_type = field(form, "type");
    if !matches!(account_type, "expense" | "income") {
        return Err("category_type");
    }
    Ok(CategoryForm {
        key: clean_token(field(form, "key")).ok_or("bad_form")?,
        name: field(form, "name").to_string(),
        account_type: account_type.to_string(),
        rev: revision(form)?,
        month: clean_month(field(form, "month")),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunForm {
    pub keys: Vec<String>,
    pub rev: i64,
    pub month: Option<String>,
}

pub fn parse_run_form(form: &Form) -> Result<RunForm, &'static str> {
    let mut keys = Vec::new();
    for (name, value) in form {
        if name == "key" {
            let key = clean_token(value).ok_or("bad_form")?;
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    Ok(RunForm {
        keys,
        rev: revision(form)?,
        month: clean_month(field(form, "month")),
    })
}

/// Query string for a redirect. Every part is a clean token or a number.
pub fn back_query(month: Option<&str>, pairs: &[(&str, &str)]) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(month) = month.and_then(clean_month) {
        parts.push(format!("month={month}"));
    }
    for (name, value) in pairs {
        if let Some(value) = clean_token(value) {
            parts.push(format!("{name}={value}"));
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

/// Most split legs a form carries (split.0 .. split.N-1).
pub const MAX_SPLIT_LEGS: usize = 32;

/// Per-leg category picks: split.<i>=<category id>, in leg order. A missing or
/// bad value is an empty pick (the leg keeps its pre-fill).
pub fn parse_split_picks(form: &Form) -> Vec<String> {
    let mut picks: Vec<String> = (0..MAX_SPLIT_LEGS)
        .map(|index| clean_token(field(form, &format!("split.{index}"))).unwrap_or_default())
        .collect();
    while picks.last().is_some_and(String::is_empty) {
        picks.pop();
    }
    picks
}

/// split.<i> query pairs for a redirect, skipping empty picks.
pub fn split_pairs(picks: &[String]) -> Vec<(String, String)> {
    picks
        .iter()
        .enumerate()
        .filter(|(_, pick)| !pick.is_empty())
        .map(|(index, pick)| (format!("split.{index}"), pick.clone()))
        .collect()
}

fn split_hidden(picks: &[String]) -> String {
    split_pairs(picks)
        .iter()
        .map(|(name, value)| hidden(name, value))
        .collect()
}

/// The per-leg category picker of a split hint group.
fn split_section(
    slug: &str,
    month: Option<&str>,
    group: &ReviewGroup,
    categories: &[(String, String)],
    picks: &[String],
) -> String {
    let mut rows = String::new();
    for (index, leg) in group.split_legs.iter().enumerate() {
        let chosen = picks
            .get(index)
            .filter(|pick| !pick.is_empty())
            .cloned()
            .or_else(|| leg.category_id.clone());
        let mut options = option("", "(pick one)", chosen.is_none());
        for (id, name) in categories {
            options.push_str(&option(id, name, chosen.as_deref() == Some(id.as_str())));
        }
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td class=\"num\">{}</td><td><select name=\"split.{}\">{}</select></td></tr>",
            index + 1,
            esc(if leg.monarch_category.is_empty() {
                "\u{2014}"
            } else {
                leg.monarch_category.as_str()
            }),
            esc(&amount_text(Some(leg.amount_minor), Some(&leg.currency))),
            index,
            options
        ));
    }
    format!(
        "<section><h2>Split categories (expense)</h2><p class=\"muted\">Monarch split this statement line into {} rows. Each row is one anticipated leg; the journal posts one category line per leg.</p>\
<form method=\"get\" action=\"/e/{}/review/group\">{}{}<table><thead><tr><th>Leg</th><th>Monarch category</th><th class=\"num\">Amount</th><th>Category</th></tr></thead><tbody>{}</tbody></table><button>Use split categories</button></form>",
        group.split_legs.len(),
        esc(slug),
        hidden("key", &group.key),
        hidden("month", month.unwrap_or("")),
        rows
    )
}

/// Fixed text for a result code. Unknown codes get a generic line.
pub fn notice_text(code: &str) -> &'static str {
    match code {
        "committed" => "Committed.",
        "cleared" => "Recipe cleared. Its observations are back in the queue.",
        "voided" => "Voided. The tombstone keeps the reason.",
        "category_added" => "Category added and selected.",
        "run_done" => "Commit run finished.",
        "stale_revision" => "The books changed since this page loaded. Review again.",
        "needs_category" => "Pick a category first.",
        "category" => "That category cannot be used for this recipe.",
        "category_exists" => "A category with that name exists. Pick it from the list.",
        "category_name" => "Enter a category name of 1 to 80 characters.",
        "category_type" => "Pick expense or income.",
        "blocked" => "This group is Blocked: a slot is an Expected movement.",
        "draft" => "This draft is not Ready yet.",
        "needs_answer" => "This group needs an answer first.",
        "gone" => "That group is no longer on the board.",
        "not_on_page" => "This recipe does not commit from the review page yet.",
        "black_box" => "A member account has no ledger account (black box).",
        "not_draft" => "Only an Interpreted draft can be cleared.",
        "reconciled" | "void_reconciled" => "Already committed. Correct is the fix path.",
        "not_t1_t2" => "Only T1 or T2 groups run in a Commit run.",
        "not_simple" => "Only simple recipe types run in a Commit run.",
        "hint_tie" => "Monarch hints tie on this group; open it to check.",
        "split_hint" => "Several Monarch rows split this statement line; pick a category per leg.",
        "void_reason" => "Pick a Void reason.",
        "nothing_selected" => "Select at least one group.",
        "paycheck_setup" => "Create the paycheck categories first (Wages, Payroll taxes, Benefit deductions, Employer-paid benefits).",
        "paycheck_ready" => "Paycheck categories are ready.",
        "unmapped_label" => "A paystub label has no recipe role yet. Map it once (map_paystub_label), then reload.",
        "not_ready" => "This paystub does not add up yet, so it cannot post.",
        "earnings_do_not_sum_to_gross" | "net_pay_mismatch" | "deposits_do_not_sum_to_net" => {
            "The paystub's Current Period figures do not add up."
        }
        "too_many_deposits" => "This paystub has more deposit legs than a paycheck can match.",
        "rule_saved" => "Rule saved. It pre-fills matching suggestions; it never commits.",
        "rule_exists" => "That rule is already saved.",
        "rule_category" => "This group has no category to remember.",
        "rule_scope" => "That scope does not fit this group. Pick one from the list.",
        "rule_recipe" => "This recipe type takes no saved rule (paychecks use recipe defaults).",
        "rule_not_committed" => "A rule comes from a committed group.",
        "rule_conflict" => "Saved rules disagree on this group, so nothing is pre-filled. Their categories are listed first; pick one yourself.",
        "rule_regex_empty" => "Type a description regex, or choose Whole account.",
        "rule_regex_invalid" => "That description regex is not valid, so no rule was saved.",
        "rule_regex_long" => "That description regex is too long (at most 200 characters), so no rule was saved.",
        "rule_regex_nomatch" => "That regex does not match this group's description. A rule must explain the group it is made from.",
        "defaults_saved" => "Paycheck defaults saved. Later paychecks use them.",
        "bad_override" => "Pick an account or category from the list.",
        "account_unresolved" => "A line has no account yet. Pick one under the accounts section.",
        "legs_unresolved" => "These legs are not from a servicer statement (anticipated or a Monarch split). Check them, then Preview these legs to accept them as your edits.",
        "late_fee_unresolved" => "The statement has a late fee and no late-fee expense is set. Pick one under Mortgage accounts.",
        "disbursement_no_escrow_asset" => "The statement lists payments made out of escrow, but the escrow account is not an escrow asset. Pick the loan's escrow asset under Mortgage accounts (or add it as an Other asset account), or nothing posts.",
        "disbursement_account" => "The statement lists property tax or hazard insurance paid out of escrow and an expense account for it is not set. Pick one under Mortgage accounts.",
        "leg_sum" => "The legs do not add up to the payment. Nothing was written.",
        "leg_account" => "Every leg needs an account from the list.",
        "leg_amount" => "Every leg needs a positive amount such as 123.45.",
        "leg_none" => "Add at least one leg.",
        "leg_form" => "The leg editor form was not understood. Reload the group.",
        "mortgage_linked" => "Statement stored and linked to its bank debit. Review it on the review page.",
        "mortgage_unmatched" => "Statement stored. No bank debit matches it yet; import the bank statement, then import this file again to link it.",
        "mortgage_already_linked" => "That statement is already stored and linked.",
        "mortgage_no_payments" => "PDF parsed cleanly, with no payment rows listed on that statement.",
        "mortgage_file" => "Choose a statement file.",
        "mortgage_statement" => "That file is not a supported mortgage statement (PHH/Mr. Cooper PDF or ya-mortgage-statement/1), or its amounts do not add up. Nothing was stored.",
        "pdftotext" => "pdftotext (poppler-utils) is not installed; install it or set YA_PDFTOTEXT to import PDFs.",
        "no_text" => "Could not extract text from that PDF. Nothing was stored.",
        "no_loan" => "No loan account has the statement's last 4. Create the loan account first. Nothing was stored.",
        "loan_tie" => "More than one loan account has the statement's last 4. Nothing was stored.",
        "debit_tie" => "More than one bank debit fits this statement equally. Nothing was stored or linked.",
        "monarch_split_differs" => "The Monarch split differs from the evidence legs; the evidence wins.",
        "amazon_imported" => "Amazon export stored as evidence. Matched orders and refunds are on the review page.",
        "amazon_choose" => "Choose one or more Amazon export CSV files.",
        "amazon_file" => "A file is not an Amazon order export (Order History, Digital Content Orders or Refund Details), or a row could not be read. Nothing was stored.",
        "amazon_rule_saved" => "Item rule saved. Amazon groups use it now.",
        "amazon_rule_kind" => "Pick what the rule matches.",
        "amazon_rule_pattern" => "A rule needs a pattern of at most 200 characters.",
        "amazon_rule_entity" => "Pick a registered entity for the rule.",
        "amazon_no_items" => "No order items explain this card line.",
        "amazon_tie" => "Two or more Amazon charges fit these card lines equally, so none is proposed. Commit them by hand.",
        "item_unresolved" => "An item has no category yet. Pick one in the items table, or save an item rule.",
        "cross_entity_leg" => "An item belongs to another entity. Commit writes both halves: this entity's due-from (or due-to) leg and the other entity's category leg.",
        "inter_entity_unresolved" => "The due-to/due-from accounts between these two entities are not set up. Open Inter-entity accounts for both entities, then preview again.",
        "cross_entity_many" => "Items belong to more than one other entity. Commit books one other entity per charge; pick one, or this entity, for the rest.",
        "cross_entity_shape" => "Only a Suggested one-line card purchase, bill or refund can be booked to another entity here.",
        "cross_entity_self" => "Pick another entity, not this one.",
        "counterpart_half_pending" => "This entity's half committed, but the other entity's half did not. Reimbursements lists it with a button to write it.",
        "settled" => "Reimbursement committed in both entities.",
        "halves_written" => "Missing halves written.",
        "pair_saved" => "Inter-entity accounts saved.",
        "pair_created" => "Due-from and due-to accounts are set up for this pair.",
        "inter_entity_account" => "Pick a receivable for due-from and a payable for due-to.",
        "settlement_exceeds_claims" => "The payment is more than the open claims between these entities.",
        "settlement_lines" => "These two bank lines do not pair: they need the same amount and currency within 7 days.",
        "claims_accounts_differ" => "The claims this payment would pay sit in different due-to/due-from accounts; settle them separately.",
        "claim_gone" => "A claim this needed is no longer open. Review again.",
        "claim_posting" | "claim_exceeded" | "claim_not_staged" | "half_claims" | "half_fields" | "half_group" => "The kernel refused the claim rows; nothing was written.",
        "bad_amount" => "An amount is not positive.",
        "bad_category" => "Pick an expense category of this entity.",
        "bad_entity" => "Pick a registered entity.",
        "bad_pick" => "An item pick was not understood. Reload the group.",
        "expected_slot" => "Some lines wait for an Expected movement; they stay open after Commit.",
        _ => "That did not go through. Nothing was written.",
    }
}

pub fn amount_text(minor: Option<i64>, currency: Option<&str>) -> String {
    match (minor, currency) {
        (Some(minor), Some(currency)) => format!("{} {currency}", money(minor)),
        _ => String::new(),
    }
}

pub fn account_label(board: &ReviewBoard, member: &ReviewMember) -> String {
    let Some(id) = &member.financial_account_id else {
        return String::new();
    };
    match board.accounts.get(id) {
        Some((name, Some(last4))) => format!("{name} \u{b7}\u{b7}{last4}"),
        Some((name, None)) => name.clone(),
        None => String::new(),
    }
}

pub fn state_text(group: &ReviewGroup) -> String {
    match group.substate {
        Some(sub) => format!("Interpreted \u{b7} {}", sub.replace('_', " ")),
        None => match group.kind {
            GroupKind::Suggested => "Suggested".to_string(),
            GroupKind::Interpreted => "Interpreted".to_string(),
            GroupKind::Reconciled => "Reconciled".to_string(),
        },
    }
}

pub fn why_text(group: &ReviewGroup) -> String {
    if group.why.is_empty() {
        "Why: no suggestion hints (an interpretation or a commit).".to_string()
    } else {
        format!("Why: {}", group.why.join(", "))
    }
}

fn group_href(slug: &str, key: &str, month: Option<&str>) -> String {
    format!(
        "/e/{}/review/group{}",
        esc(slug),
        back_query(month, &[("key", key)])
    )
}

pub fn notice_html(code: Option<&str>) -> String {
    match code {
        Some(code) => {
            let ok = matches!(
                code,
                "committed"
                    | "cleared"
                    | "voided"
                    | "category_added"
                    | "run_done"
                    | "paycheck_ready"
                    | "defaults_saved"
                    | "rule_saved"
                    | "mortgage_linked"
                    | "mortgage_unmatched"
                    | "mortgage_already_linked"
                    | "mortgage_no_payments"
                    | "amazon_imported"
                    | "amazon_rule_saved"
                    | "settled"
                    | "halves_written"
                    | "pair_saved"
                    | "pair_created"
            );
            format!(
                "<div class=\"notice{}\">{}</div>",
                if ok { "" } else { " err" },
                esc(notice_text(code))
            )
        }
        None => String::new(),
    }
}

fn void_form(slug: &str, board: &ReviewBoard, key: Option<&str>, id: &str) -> String {
    let mut out = format!(
        "<form method=\"post\" action=\"/e/{}/review/void\" class=\"inline\">{}{}{}{}\
<select name=\"reason\" aria-label=\"Void reason\">{}{}{}</select><button class=\"alt\">Void</button></form>",
        esc(slug),
        hidden("observation", id),
        hidden("rev", &board.revision.to_string()),
        hidden("month", board.month.as_deref().unwrap_or("")),
        key.map(|key| hidden("key", key)).unwrap_or_default(),
        option("duplicate", "duplicate", true),
        option("extraction_error", "extraction error", false),
        option("other", "other", false),
    );
    out.shrink_to_fit();
    out
}

fn groups_table(
    slug: &str,
    division: &str,
    board: &ReviewBoard,
    groups: &[&ReviewGroup],
) -> String {
    if groups.is_empty() {
        return "<p class=\"muted\">None.</p>".to_string();
    }
    let mut out = String::from(
        "<table><thead><tr><th>Occurred</th><th>Group (recipe type \u{b7} Division)</th><th class=\"num\">Obs</th>\
<th class=\"num\">Amount</th><th>Tier</th><th>State</th><th>Flags</th></tr></thead><tbody>",
    );
    for group in groups {
        let (amount, currency) = match group.amount() {
            Some((amount, currency)) => (Some(amount), Some(currency)),
            None => (None, None),
        };
        out.push_str(&format!(
            "<tr><td>{}</td><td><a href=\"{}\">{} \u{b7} {}</a></td><td class=\"num\">{}</td><td class=\"num\">{}</td>\
<td>{}</td><td>{}</td><td>{}</td></tr>",
            esc(&group.occurred_date),
            group_href(slug, &group.key, board.month.as_deref()),
            esc(&group.recipe_id),
            esc(division),
            group.members.len() + group.expected_roles.len(),
            esc(&amount_text(amount, currency.as_deref())),
            esc(group.tier.map(|t| t.code()).unwrap_or("\u{2014}")),
            esc(&state_text(group)),
            esc(&group.flags.join(", "))
        ));
    }
    out.push_str("</tbody></table>");
    out
}

/// The review page: strip, Next step, Register (queue and reconciled), Unassigned and Voided lanes.
pub fn render_board(
    slug: &str,
    division: &str,
    board: &ReviewBoard,
    notice: Option<&str>,
) -> String {
    let strip = &board.report.strip;
    let groups = &board.report.groups;
    let month = board.month.as_deref();
    let mut body = format!("<h1>{} \u{b7} Review</h1>", esc(division));
    body.push_str(&notice_html(notice));
    body.push_str(
        "<p class=\"muted\">Suggestions are not commits. Nothing is written until you click Commit. \
Hint-feed rows are not listed.</p>",
    );
    body.push_str(&format!(
        "<p><a href=\"/e/{}/rules{}\">Saved rules</a></p>",
        esc(slug),
        back_query(month, &[])
    ));
    body.push_str(&format!(
        "<form method=\"get\" action=\"/e/{}/review\" class=\"filters\">\
<label><span>Month</span><input type=\"month\" name=\"month\" value=\"{}\"></label><button>Show</button></form>",
        esc(slug),
        esc(month.unwrap_or(""))
    ));
    body.push_str(&format!(
        "<section><p>Observations {} = Unassigned {} \u{b7} Suggested {} \u{b7} Interpreted {} \u{b7} Reconciled {} \u{b7} Voided {}</p>\
<p>Interpreted {} = Draft {} \u{b7} Needs answer {} \u{b7} Blocked {} \u{b7} Ready {}</p>\
<p>Open partial groups {} \u{b7} Expected slots {}</p>",
        strip.observation_total(),
        strip.unassigned,
        strip.suggested,
        strip.interpreted,
        strip.reconciled,
        strip.voided,
        strip.interpreted,
        strip.draft,
        strip.needs_answer,
        strip.blocked,
        strip.ready,
        groups.open_partial_groups,
        groups.expected_slots
    ));
    let run_href = format!("/e/{}/review/run{}", esc(slug), back_query(month, &[]));
    let next = match next_step(board) {
        NextStep::Run(n) => {
            format!("<a href=\"{run_href}\">Commit run: {n} T1/T2 simple groups</a>")
        }
        NextStep::Group(key) => format!(
            "<a href=\"{}\">Open the next group</a>",
            group_href(slug, &key, month)
        ),
        NextStep::Unassigned => {
            "<a href=\"#unassigned\">Look at the Unassigned lane</a>".to_string()
        }
        NextStep::Done => "Nothing left to review in this month.".to_string(),
    };
    body.push_str(&format!(
        "<p><strong>Next step:</strong> {next}</p></section>"
    ));
    let queue: Vec<&ReviewGroup> = board
        .groups
        .iter()
        .filter(|g| g.kind != GroupKind::Reconciled)
        .collect();
    let done: Vec<&ReviewGroup> = board
        .groups
        .iter()
        .filter(|g| g.kind == GroupKind::Reconciled)
        .collect();
    body.push_str(&format!(
        "<section><h2>Queue ({})</h2><p><a href=\"{run_href}\">Commit run\u{2026}</a></p>{}</section>",
        queue.len(),
        groups_table(slug, division, board, &queue)
    ));
    body.push_str(&format!(
        "<section><h2>Reconciled ({})</h2>{}</section>",
        done.len(),
        groups_table(slug, division, board, &done)
    ));
    body.push_str(&format!(
        "<section id=\"unassigned\"><h2>Unassigned ({})</h2>",
        board.unassigned.len()
    ));
    if board.unassigned.is_empty() {
        body.push_str("<p class=\"muted\">None.</p>");
    } else {
        body.push_str("<table><thead><tr><th>Occurred</th><th>Account</th><th>Direction</th><th class=\"num\">Amount</th><th>Void</th></tr></thead><tbody>");
        for member in &board.unassigned {
            body.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td><td>{}</td></tr>",
                esc(&member.occurred_date),
                esc(&account_label(board, member)),
                esc(member.direction.as_deref().unwrap_or("")),
                esc(&amount_text(
                    member.amount_minor,
                    member.currency.as_deref()
                )),
                void_form(slug, board, None, &member.observation_id)
            ));
        }
        body.push_str("</tbody></table>");
    }
    body.push_str("</section>");
    body.push_str(&format!(
        "<section><h2>Voided ({})</h2><p class=\"muted\">Restore is disabled until U42.</p>",
        board.voided.len()
    ));
    if !board.voided.is_empty() {
        body.push_str(
            "<table><thead><tr><th>Occurred</th><th>Observation</th></tr></thead><tbody>",
        );
        for member in &board.voided {
            body.push_str(&format!(
                "<tr><td>{}</td><td><code>{}</code></td></tr>",
                esc(&member.occurred_date),
                esc(&member.observation_id)
            ));
        }
        body.push_str("</tbody></table>");
    }
    body.push_str("</section>");
    body
}

/// Group detail: Why line, slots, journal preview, then Commit and the other actions.
#[allow(clippy::too_many_arguments)]
pub fn render_group(
    slug: &str,
    division: &str,
    board: &ReviewBoard,
    group: &ReviewGroup,
    preview: &Preview,
    categories: &[(String, String)],
    category: Option<&str>,
    slots: &[SlotChoice],
    rule_scopes: &[(&str, &str)],
    split_picks: &[String],
    mortgage: Option<&MortgageDetail>,
    amazon: Option<&AmazonSection>,
    cross: Option<&CrossSection>,
    notice: Option<&str>,
) -> String {
    let month = board.month.as_deref();
    let mut body = format!(
        "<h1>{} \u{b7} {}</h1>",
        esc(&group.recipe_id),
        esc(division)
    );
    body.push_str(&notice_html(notice));
    body.push_str(&format!(
        "<p>{} \u{b7} Tier {} \u{b7} Flags: {}</p><p>{}</p>",
        esc(&state_text(group)),
        esc(group.tier.map(|t| t.code()).unwrap_or("\u{2014}")),
        esc(if group.flags.is_empty() {
            "none".to_string()
        } else {
            group.flags.join(", ")
        }
        .as_str()),
        esc(&why_text(group))
    ));
    if !group.rule_ids.is_empty() {
        let links: Vec<String> = group
            .rule_ids
            .iter()
            .map(|id| {
                format!(
                    "<a href=\"/e/{}/rules#rule-{}\">{}</a>",
                    esc(slug),
                    esc(id),
                    esc(id)
                )
            })
            .collect();
        body.push_str(&format!(
            "<p>{}: {}</p>",
            if group.flags.contains(&"rule_conflict") {
                "Saved rules in conflict"
            } else {
                "Proposed by saved rule"
            },
            links.join(", ")
        ));
    }
    if group.kind == GroupKind::Reconciled && group.recipe_id != "paycheck" {
        if rule_scopes.is_empty() {
            body.push_str("<p class=\"muted\">No saved-rule scope fits this group yet.</p>");
        } else {
            let mut choices = String::new();
            if rule_scopes.len() > 1 {
                choices.push_str("<fieldset><legend>Rule scope</legend>");
                for (index, (code, label)) in rule_scopes.iter().enumerate() {
                    choices.push_str(&format!(
                        "<label><input type=\"radio\" name=\"scope\" value=\"{}\"{}> {}</label> ",
                        esc(code),
                        // Whole account is the default: a pattern must be typed.
                        if index + 1 == rule_scopes.len() {
                            " checked"
                        } else {
                            ""
                        },
                        esc(label)
                    ));
                }
                if rule_scopes.iter().any(|(code, _)| *code == "account_regex") {
                    choices.push_str(
                        "<label><span>Description regex</span> <input name=\"description_regex\" maxlength=\"200\" placeholder=\"e.g. ^store name\" autocomplete=\"off\"></label> <span class=\"muted\">Case-insensitive; matched against the lowercase description with single spaces. Only the pattern is saved.</span> ",
                    );
                }
                choices.push_str("</fieldset>");
            }
            body.push_str(&format!(
                "<form method=\"post\" action=\"/e/{}/review/rules\">{}{}{}<button class=\"alt\">Make a rule</button> <span class=\"muted\">Next time, propose this recipe type in the chosen scope{}. A description regex is saved as the pattern you type, never as statement text.</span></form>",
                esc(slug),
                hidden("key", &group.key),
                hidden("month", month.unwrap_or("")),
                choices,
                if category_type(&group.recipe_id).is_some() { " with this category" } else { "" }
            ));
        }
    }
    body.push_str("<section><h2>Slots</h2><table><thead><tr><th>Slot</th><th>Occurred</th><th>Account</th><th>Direction</th><th class=\"num\">Amount</th><th>Void</th></tr></thead><tbody>");
    let slot = if group.kind == GroupKind::Suggested {
        "Suggested"
    } else {
        "Matched"
    };
    for member in &group.members {
        let void = if group.kind == GroupKind::Reconciled {
            String::new()
        } else {
            void_form(slug, board, Some(&group.key), &member.observation_id)
        };
        body.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td><td>{}</td></tr>",
            slot,
            esc(&member.occurred_date),
            esc(&account_label(board, member)),
            esc(member.direction.as_deref().unwrap_or("")),
            esc(&amount_text(member.amount_minor, member.currency.as_deref())),
            void
        ));
    }
    for role in &group.expected_roles {
        body.push_str(&format!(
            "<tr><td>Missing: {} (Expected movement)</td><td colspan=\"5\"></td></tr>",
            esc(role)
        ));
    }
    body.push_str("</tbody></table></section>");

    if let Some(detail) = mortgage {
        body.push_str(&mortgage_section(slug, month, group, slots, detail));
    }
    if let Some(section) = amazon {
        body.push_str(&amazon_section(slug, month, group, section));
    }
    if let Some(section) = cross {
        body.push_str(&cross_section(slug, month, group, section));
    }

    if !slots.is_empty() && group.kind != GroupKind::Reconciled {
        body.push_str(&slots_form(slug, board, group, slots));
    }

    if !group.split_legs.is_empty() && group.kind != GroupKind::Reconciled {
        body.push_str(&split_section(slug, month, group, categories, split_picks));
    } else if let (Some(wanted), true) = (
        category_type(&group.recipe_id),
        group.kind != GroupKind::Reconciled,
    ) {
        let mut options = option("", "(pick one)", category.is_none());
        // When saved rules disagree, the categories they name come first.
        let preferred: Vec<&(String, String)> = categories
            .iter()
            .filter(|(id, _)| group.preferred_categories.contains(id))
            .collect();
        if preferred.is_empty() {
            for (id, name) in categories {
                options.push_str(&option(id, name, category == Some(id.as_str())));
            }
        } else {
            options.push_str("<optgroup label=\"Suggested by rules\">");
            for (id, name) in &preferred {
                options.push_str(&option(id, name, category == Some(id.as_str())));
            }
            options.push_str("</optgroup><optgroup label=\"All categories\">");
            for (id, name) in categories {
                options.push_str(&option(id, name, category == Some(id.as_str())));
            }
            options.push_str("</optgroup>");
        }
        body.push_str(&format!(
            "<section><h2>Category ({})</h2><form method=\"get\" action=\"/e/{}/review/group\" class=\"filters\">{}{}\
<label><span>Category</span><select name=\"category\">{}</select></label><button>Use category</button></form>",
            esc(wanted),
            esc(slug),
            hidden("key", &group.key),
            hidden("month", month.unwrap_or("")),
            options
        ));
        if category.is_some() {
            body.push_str(&format!(
                "<p><a href=\"{}\">Clear category</a></p>",
                group_href(slug, &group.key, month)
            ));
        }
        body.push_str(&format!(
            "<form method=\"post\" action=\"/e/{}/review/categories\" class=\"filters\">{}{}{}{}\
<label><span>New category</span><input name=\"name\" maxlength=\"80\" required></label><button class=\"alt\">Add category</button></form></section>",
            esc(slug),
            hidden("key", &group.key),
            hidden("type", wanted),
            hidden("rev", &board.revision.to_string()),
            hidden("month", month.unwrap_or(""))
        ));
    }

    body.push_str("<section><h2>Journal preview</h2>");
    match preview {
        Preview::Lines(lines) if !lines.is_empty() => {
            let grouped = lines.iter().any(|line| !line.group.is_empty());
            body.push_str(&format!(
                "<table><thead><tr>{}<th>Ledger account</th><th class=\"num\">Debit</th><th class=\"num\">Credit</th></tr></thead><tbody>",
                if grouped { "<th>Settlement group</th>" } else { "" }
            ));
            for line in lines {
                let amount = amount_text(Some(line.amount_minor), Some(&line.currency));
                let (debit, credit) = if line.side == "debit" {
                    (amount, String::new())
                } else {
                    (String::new(), amount)
                };
                body.push_str(&format!(
                    "<tr>{}<td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                    if grouped {
                        format!("<td>{}</td>", esc(&line.group))
                    } else {
                        String::new()
                    },
                    esc(&line.account_name),
                    esc(&debit),
                    esc(&credit)
                ));
            }
            body.push_str("</tbody></table>");
        }
        Preview::Lines(_) => body.push_str("<p class=\"muted\">No journal lines.</p>"),
        Preview::Missing(code) => {
            body.push_str(&format!(
                "<p class=\"warn\">No preview yet: {}</p>",
                esc(notice_text(code))
            ));
            if *code == "paycheck_setup" {
                body.push_str(&format!(
                    "<form method=\"post\" action=\"/e/{}/review/paycheck-setup\">{}{}{}<button>Create paycheck categories</button></form>",
                    esc(slug),
                    hidden("key", &group.key),
                    hidden("rev", &board.revision.to_string()),
                    hidden("month", month.unwrap_or(""))
                ));
            }
        }
    }
    body.push_str("</section>");

    if group.kind != GroupKind::Reconciled {
        body.push_str("<section><h2>Actions</h2><div class=\"row\">");
        if matches!(preview, Preview::Lines(lines) if !lines.is_empty()) {
            let mut picks = String::new();
            for slot in slots {
                if let Some(value) = &slot.value {
                    picks.push_str(&hidden(&format!("o.{}", slot.slot), value));
                }
            }
            if !slots.is_empty() {
                picks.push_str("<label><input type=\"checkbox\" name=\"save_default\" value=\"1\"> Also save these accounts as defaults</label>");
            }
            if let Some(section) = amazon {
                for (name, value) in amazon_pairs(section.picks) {
                    picks.push_str(&hidden(&name, &value));
                }
                if section
                    .picks
                    .values()
                    .any(|p| p.category.is_some() || p.entity.is_some())
                {
                    picks.push_str("<label><input type=\"checkbox\" name=\"save_default\" value=\"1\"> Remember my picks as ASIN rules</label>");
                }
            }
            if let Some((entity, category)) = cross.and_then(|c| c.belongs) {
                picks.push_str(&hidden("xe", entity));
                picks.push_str(&hidden("xc", category));
            }
            body.push_str(&format!(
                "<form method=\"post\" action=\"/e/{}/review/commit\">{}{}{}{}{}{}<button>Commit</button></form>",
                esc(slug),
                hidden("key", &group.key),
                hidden("rev", &board.revision.to_string()),
                hidden("month", month.unwrap_or("")),
                hidden("category", category.unwrap_or("")),
                split_hidden(split_picks),
                picks
                    + &mortgage
                        .and_then(|detail| detail.edits.as_deref())
                        .map(leg_hidden)
                        .unwrap_or_default()
            ));
        }
        if group.kind == GroupKind::Interpreted {
            body.push_str(&format!(
                "<form method=\"post\" action=\"/e/{}/review/clear\">{}{}{}<button class=\"alt\">Clear recipe</button></form>",
                esc(slug),
                hidden("key", &group.key),
                hidden("rev", &board.revision.to_string()),
                hidden("month", month.unwrap_or(""))
            ));
        }
        body.push_str("</div></section>");
    }
    body.push_str(&format!(
        "<p><a href=\"/e/{}/review{}\">Back to the review page</a></p>",
        esc(slug),
        back_query(month, &[])
    ));
    body
}

fn excluded_table(excluded: &[(&ReviewGroup, &'static str)], division: &str) -> String {
    if excluded.is_empty() {
        return String::new();
    }
    let mut out = String::from("<h2>Excluded</h2><table><thead><tr><th>Occurred</th><th>Group</th><th>Reason</th></tr></thead><tbody>");
    for (group, reason) in excluded {
        out.push_str(&format!(
            "<tr><td>{}</td><td>{} \u{b7} {}</td><td>{}</td></tr>",
            esc(&group.occurred_date),
            esc(&group.recipe_id),
            esc(division),
            esc(notice_text(reason))
        ));
    }
    out.push_str("</tbody></table>");
    out
}

/// Commit run step 1: select eligible groups (all checked), see what is excluded.
pub fn render_run(slug: &str, division: &str, board: &ReviewBoard, notice: Option<&str>) -> String {
    let (eligible, excluded) = run_plan(board);
    let mut body = format!("<h1>{} \u{b7} Commit run</h1>", esc(division));
    body.push_str(&notice_html(notice));
    body.push_str("<p class=\"muted\">T1 or T2, simple recipe type, no flag. Step 1 selects; step 2 shows a summary; nothing commits until Commit N.</p>");
    body.push_str(&format!(
        "<section><form method=\"post\" action=\"/e/{}/review/run\">{}{}",
        esc(slug),
        hidden("rev", &board.revision.to_string()),
        hidden("month", board.month.as_deref().unwrap_or(""))
    ));
    if eligible.is_empty() {
        body.push_str("<p>No group is eligible.</p>");
    } else {
        body.push_str("<table><thead><tr><th>Select</th><th>Occurred</th><th>Group</th><th class=\"num\">Amount</th><th>Tier</th></tr></thead><tbody>");
        for group in &eligible {
            let (amount, currency) = group
                .amount()
                .map_or((None, None), |(a, c)| (Some(a), Some(c)));
            body.push_str(&format!(
                "<tr><td><input type=\"checkbox\" name=\"key\" value=\"{}\" checked aria-label=\"select\"></td><td>{}</td><td>{} \u{b7} {}</td>\
<td class=\"num\">{}</td><td>{}</td></tr>",
                esc(&group.key),
                esc(&group.occurred_date),
                esc(&group.recipe_id),
                esc(division),
                esc(&amount_text(amount, currency.as_deref())),
                esc(group.tier.map(|t| t.code()).unwrap_or("\u{2014}"))
            ));
        }
        body.push_str("</tbody></table><p><button>Review summary</button></p>");
    }
    body.push_str("</form>");
    body.push_str(&excluded_table(&excluded, division));
    body.push_str(&format!(
        "</section><p><a href=\"/e/{}/review{}\">Back to the review page</a></p>",
        esc(slug),
        back_query(board.month.as_deref(), &[])
    ));
    body
}

/// Commit run step 2: counts by recipe type and Division, totals, excluded rows, then Commit N.
pub fn render_summary(
    slug: &str,
    division: &str,
    board: &ReviewBoard,
    selected: &[&ReviewGroup],
    excluded: &[(&ReviewGroup, &'static str)],
    rev: i64,
) -> String {
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    let mut totals: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    for group in selected {
        *counts.entry(group.recipe_id.as_str()).or_default() += 1;
        if let Some((amount, currency)) = group.amount() {
            *totals.entry(currency).or_default() += amount;
        }
    }
    let mut body = format!("<h1>{} \u{b7} Commit run summary</h1>", esc(division));
    body.push_str("<section><table><thead><tr><th>Recipe type \u{b7} Division</th><th class=\"num\">Groups</th></tr></thead><tbody>");
    for (recipe, count) in &counts {
        body.push_str(&format!(
            "<tr><td>{} \u{b7} {}</td><td class=\"num\">{}</td></tr>",
            esc(recipe),
            esc(division),
            count
        ));
    }
    body.push_str("</tbody></table>");
    for (currency, total) in &totals {
        body.push_str(&format!(
            "<p>Total {}</p>",
            esc(&amount_text(Some(*total), Some(currency)))
        ));
    }
    body.push_str(&excluded_table(excluded, division));
    body.push_str(&format!(
        "<form method=\"post\" action=\"/e/{}/review/run/commit\">{}{}",
        esc(slug),
        hidden("rev", &rev.to_string()),
        hidden("month", board.month.as_deref().unwrap_or(""))
    ));
    for group in selected {
        body.push_str(&hidden("key", &group.key));
    }
    if selected.is_empty() {
        body.push_str("<p>Nothing selected.</p>");
    } else {
        body.push_str(&format!(
            "<p><button>Commit {}</button></p>",
            selected.len()
        ));
    }
    body.push_str(&format!(
        "</form></section><p><a href=\"/e/{}/review/run{}\">Back to selection</a></p>",
        esc(slug),
        back_query(board.month.as_deref(), &[])
    ));
    body
}

// ----- mortgage legs (slice 11) ------------------------------------------

/// The leg editor rows from a form or query: leg.N.role, leg.N.account and
/// leg.N.amount for N = 0, 1, ... (contiguous), then remove=N drops a row and
/// add=1 appends an empty one. None when the form has no leg rows and no add.
/// A bad role, a non-ULID account or too many rows refuses the form.
pub fn parse_leg_edits(form: &Form) -> Result<Option<Vec<LegEdit>>, &'static str> {
    let mut edits = Vec::new();
    for index in 0..=MAX_LEGS {
        let amount_key = format!("leg.{index}.amount");
        if !form.iter().any(|(k, _)| *k == amount_key) {
            break;
        }
        if index == MAX_LEGS {
            return Err("leg_form");
        }
        let role =
            LegRole::parse(field(form, &format!("leg.{index}.role"))).unwrap_or(LegRole::Other);
        let account = field(form, &format!("leg.{index}.account")).trim();
        if !account.is_empty() && !is_ulid(account) {
            return Err("leg_form");
        }
        let amount = field(form, &amount_key).trim();
        if amount.len() > 20 {
            return Err("leg_amount");
        }
        edits.push(LegEdit {
            role,
            account_id: (!account.is_empty()).then(|| account.to_string()),
            amount: amount.to_string(),
        });
    }
    let add = field(form, "add") == "1";
    let remove = field(form, "remove").trim().parse::<usize>().ok();
    if edits.is_empty() && !add {
        return Ok(None);
    }
    Ok(Some(edit_legs(edits, remove, add)))
}

/// Leg rows as form pairs, for a redirect back to the editor. Amounts are
/// normalized (an unparseable amount becomes 0, which the check refuses).
pub fn leg_pairs(edits: &[LegEdit]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (index, edit) in edits.iter().enumerate() {
        out.push((format!("leg.{index}.role"), edit.role.code().to_string()));
        out.push((
            format!("leg.{index}.account"),
            edit.account_id.clone().unwrap_or_default(),
        ));
        // Normalized so the redirect keeps every row: clean_token drops
        // commas and "$", and an empty value would end the row list.
        let amount = crate::mortgage::parse_money(&edit.amount)
            .map(money)
            .unwrap_or_else(|| "0".to_string());
        out.push((format!("leg.{index}.amount"), amount));
    }
    out
}

fn leg_hidden(edits: &[LegEdit]) -> String {
    leg_pairs(edits)
        .iter()
        .map(|(name, value)| hidden(name, value))
        .collect()
}

fn account_name<'a>(accounts: &'a [(String, String)], id: Option<&str>) -> &'a str {
    id.and_then(|id| accounts.iter().find(|(c, _)| c == id))
        .map(|(_, name)| name.as_str())
        .unwrap_or("\u{2014}")
}

/// The mortgage section: loan, legs with their source, escrow detail, the
/// Monarch check, the sum check, and the no-JS leg editor.
fn mortgage_section(
    slug: &str,
    month: Option<&str>,
    group: &ReviewGroup,
    slots: &[SlotChoice],
    detail: &MortgageDetail,
) -> String {
    let currency = Some(detail.currency.as_str());
    let mut body = format!(
        "<section><h2>Mortgage payment legs</h2><p>Loan: {}{} \u{b7} Payment {} \u{b7} Legs from: {}</p>",
        esc(&detail.loan.name),
        detail
            .loan
            .last4
            .as_deref()
            .map(|l| format!(" (\u{2026}{})", esc(l)))
            .unwrap_or_default(),
        esc(&amount_text(Some(detail.payment_minor), currency)),
        esc(if detail.edits.is_some() {
            "your edits (override)"
        } else {
            match detail.base_source {
                LegSource::Evidence => "servicer statement (evidence)",
                LegSource::MonarchHint => "Monarch split (hint only; unresolved)",
                LegSource::Anticipated => {
                    "anticipated from the last statement (unresolved; the remainder is on principal)"
                }
                LegSource::Override => "your edits (override)",
            }
        })
    );
    body.push_str("<table><thead><tr><th>Leg</th><th>Account</th><th class=\"num\">Amount</th><th>Source</th></tr></thead><tbody>");
    for leg in &detail.legs {
        body.push_str(&format!(
            "<tr><td>{}{}</td><td>{}</td><td class=\"num\">{}</td><td>{}</td></tr>",
            esc(leg.role.label()),
            if leg.note.is_empty() {
                String::new()
            } else {
                format!(" ({})", esc(&leg.note))
            },
            esc(account_name(
                &detail.leg_accounts,
                leg.account_id.as_deref()
            )),
            esc(&amount_text(Some(leg.amount_minor), currency)),
            esc(leg.source.code())
        ));
    }
    body.push_str(&format!(
        "</tbody><tfoot><tr><th colspan=\"2\">Legs total</th><th class=\"num\">{}</th><th></th></tr></tfoot></table>",
        esc(&amount_text(Some(detail.legs_minor), currency))
    ));
    match detail.check {
        Ok(()) => body.push_str("<p class=\"muted\">The legs add up to the payment.</p>"),
        Err(LegProblem::Sum {
            legs_minor,
            payment_minor,
        }) => body.push_str(&format!(
            "<p class=\"warn\">The legs add up to {} but the payment is {} (difference {}). Commit is refused until they match.</p>",
            esc(&amount_text(Some(legs_minor), currency)),
            esc(&amount_text(Some(payment_minor), currency)),
            esc(&amount_text(Some(payment_minor - legs_minor), currency))
        )),
        Err(problem) => body.push_str(&format!(
            "<p class=\"warn\">{}</p>",
            esc(notice_text(problem.code()))
        )),
    }
    if !detail.escrow_detail.is_empty() {
        body.push_str("<p class=\"muted\">Escrow detail from the statement: ");
        let items: Vec<String> = detail
            .escrow_detail
            .iter()
            .map(|item| {
                format!(
                    "{} {}",
                    esc(&item.label),
                    esc(&amount_text(Some(item.amount_minor), currency))
                )
            })
            .collect();
        body.push_str(&items.join(", "));
        body.push_str("</p>");
    }
    if !detail.disbursements.is_empty() {
        body.push_str("<h3>Paid out of escrow</h3><p class=\"muted\">These are not part of the payment. Commit posts each as its own entry: the expense is debited and the escrow asset credited.</p><table><thead><tr><th>Date</th><th>Item</th><th class=\"num\">Amount</th><th>Expense</th><th>Status</th></tr></thead><tbody>");
        for item in &detail.disbursements {
            body.push_str(&format!(
                "<tr><td>{}</td><td>{} ({})</td><td class=\"num\">{}</td><td>{}</td><td>{}</td></tr>",
                esc(&item.date),
                esc(&item.label),
                esc(item.kind.label()),
                esc(&amount_text(Some(item.amount_minor), currency)),
                esc(account_name(&detail.leg_accounts, item.account_id.as_deref())),
                match item.status {
                    DisbursementStatus::Post => "will post with the payment",
                    DisbursementStatus::AlreadyPosted => "already posted (an earlier statement); skipped",
                }
            ));
        }
        body.push_str("</tbody></table>");
        if let Some(code) = detail.disbursement_block() {
            body.push_str(&format!("<p class=\"warn\">{}</p>", esc(notice_text(code))));
        }
    }
    match detail.monarch_agrees {
        Some(true) => body.push_str("<p class=\"muted\">The Monarch split agrees with the statement legs.</p>"),
        Some(false) => body.push_str("<p class=\"warn\">The Monarch split differs from the statement legs. The statement wins; Monarch is only a check.</p>"),
        None => {}
    }
    body.push_str("</section>");

    // The leg editor: one GET form, no JavaScript. Preview, add and remove
    // are submit buttons; the page comes back with the rows as typed.
    let rows: Vec<LegEdit> = match &detail.edits {
        Some(edits) => edits.clone(),
        None => detail.legs.iter().map(LegEdit::from_leg).collect(),
    };
    let mut picks = String::new();
    for slot in slots {
        if let Some(value) = &slot.value {
            picks.push_str(&hidden(&format!("o.{}", slot.slot), value));
        }
    }
    let mut table = String::new();
    for (index, row) in rows.iter().enumerate() {
        let mut roles = String::new();
        for role in LegRole::ALL {
            roles.push_str(&option(role.code(), role.label(), role == row.role));
        }
        let mut options = option("", "(pick one)", row.account_id.is_none());
        for (id, name) in &detail.leg_accounts {
            options.push_str(&option(
                id,
                name,
                row.account_id.as_deref() == Some(id.as_str()),
            ));
        }
        table.push_str(&format!(
            "<tr><td><select name=\"leg.{index}.role\">{roles}</select></td><td><select name=\"leg.{index}.account\">{options}</select></td><td><input name=\"leg.{index}.amount\" value=\"{}\" inputmode=\"decimal\" maxlength=\"20\" size=\"12\"></td><td><button class=\"alt\" name=\"remove\" value=\"{index}\">Remove</button></td></tr>",
            esc(&row.amount)
        ));
    }
    body.push_str(&format!(
        "<section><h2>Edit legs</h2><p class=\"muted\">Change an account or amount, add or remove a leg, then Preview. Amounts are in {}; the legs must add up to the payment exactly.</p>\
<form method=\"get\" action=\"/e/{}/review/group\">{}{}{}<table><thead><tr><th>Leg</th><th>Account</th><th>Amount</th><th></th></tr></thead><tbody>{}</tbody></table>\
<div class=\"row\"><button>Preview these legs</button><button class=\"alt\" name=\"add\" value=\"1\">Add leg</button></div></form>{}</section>",
        esc(&detail.currency),
        esc(slug),
        hidden("key", &group.key),
        hidden("month", month.unwrap_or("")),
        picks,
        table,
        if detail.edits.is_some() {
            format!(
                "<p><a href=\"{}\">Discard edits</a></p>",
                group_href(slug, &group.key, month)
            )
        } else {
            String::new()
        }
    ));
    body
}

/// The mortgage statements page: stored statements (evidence) per loan with
/// their link state, and the upload form. Amounts are for the page only.
pub fn render_mortgage_statements(
    slug: &str,
    division: &str,
    stored: &[Stored],
    unreadable: usize,
    notice: Option<&str>,
) -> String {
    let mut body = format!(
        "<h1>Mortgage statements \u{b7} {}</h1>{}<p class=\"muted\">Import a PHH or Mr. Cooper mortgage statement PDF, or a ya-mortgage-statement/1 file (JSON or one of the two text layouts). It is stored as evidence for the loan whose last 4 it names and linked to the one bank debit with the same amount within {} days. Review then splits that debit into principal, interest, escrow and any late fee.</p>",
        esc(division),
        notice_html(notice),
        accounting_recipes::v2::MORTGAGE_WINDOW_DAYS
    );
    body.push_str(&format!(
        "<form method=\"post\" action=\"/e/{}/mortgage\" enctype=\"multipart/form-data\" class=\"filters\"><label><span>Statement file</span><input type=\"file\" name=\"file\" required></label><button>Import statement</button></form>",
        esc(slug)
    ));
    if unreadable > 0 {
        body.push_str(&format!(
            "<p class=\"warn\">{unreadable} stored statement(s) no longer parse or lost their bytes; doctor reports the details.</p>"
        ));
    }
    if stored.is_empty() {
        body.push_str("<p class=\"muted\">No mortgage statements yet.</p>");
    } else {
        body.push_str("<table><thead><tr><th>Payment date</th><th>Loan</th><th class=\"num\">Total</th><th class=\"num\">Principal</th><th class=\"num\">Interest</th><th class=\"num\">Escrow</th><th class=\"num\">Late fee</th><th>Bank debit</th></tr></thead><tbody>");
        for item in stored {
            let s = &item.statement;
            let cur = Some(s.currency.as_str());
            body.push_str(&format!(
                "<tr><td>{}</td><td>\u{2026}{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td>{}</td></tr>",
                esc(&s.payment_date),
                esc(&s.loan_last4),
                esc(&amount_text(Some(s.total_minor), cur)),
                esc(&amount_text(Some(s.principal_minor), cur)),
                esc(&amount_text(Some(s.interest_minor), cur)),
                esc(&amount_text(Some(s.escrow_minor), cur)),
                esc(&amount_text(s.late_fee_minor, cur)),
                if item.observation_ids.is_empty() {
                    "waiting for the debit".to_string()
                } else {
                    "linked".to_string()
                }
            ));
        }
        body.push_str("</tbody></table>");
    }
    body.push_str(&format!(
        "<p><a href=\"/e/{}/review\">Go to the review page</a></p>",
        esc(slug)
    ));
    body
}

// ----- Amazon orders (slice 12) -------------------------------------------

/// What the Amazon section of a group page shows.
pub struct AmazonSection<'a> {
    pub detail: &'a AmazonDetail,
    /// Expense categories of this entity: (id, name).
    pub categories: &'a [(String, String)],
    /// Registered entities: (slug, name).
    pub entities: &'a [(String, String)],
    pub picks: &'a Picks,
    /// The other entities, for their expense categories (ADR 0013).
    pub others: &'a [Counterpart],
}

/// Book a one-line group to another entity (ADR 0013).
pub struct CrossSection<'a> {
    pub counterparts: &'a [Counterpart],
    /// The reviewer's pick: (entity slug, category id).
    pub belongs: Option<(&'a str, &'a str)>,
}

/// The "belongs to another entity" picks: xe (slug) and xc (category id).
pub fn parse_belongs(form: &Form) -> Result<Option<(String, String)>, &'static str> {
    let entity = form_value(form, "xe");
    let category = form_value(form, "xc");
    match (entity.is_empty(), category.is_empty()) {
        (true, true) => Ok(None),
        (false, false) if crate::registry::valid_slug(entity) && is_ulid(category) => {
            Ok(Some((entity.to_string(), category.to_string())))
        }
        _ => Err("bad_pick"),
    }
}

fn form_value<'f>(form: &'f Form, name: &str) -> &'f str {
    form.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.trim())
        .unwrap_or("")
}

fn other_categories(others: &[Counterpart], chosen: Option<&str>) -> String {
    let mut out = String::new();
    for other in others.iter().filter(|o| !o.categories.is_empty()) {
        out.push_str(&format!("<optgroup label=\"{}\">", esc(&other.name)));
        for (id, name) in &other.categories {
            out.push_str(&option(id, name, chosen == Some(id.as_str())));
        }
        out.push_str("</optgroup>");
    }
    out
}

fn cross_section(
    slug: &str,
    month: Option<&str>,
    group: &ReviewGroup,
    section: &CrossSection,
) -> String {
    let mut body = String::from("<section><h2>Belongs to another entity</h2><p class=\"muted\">Book this line to another entity's category. Commit writes two halves: this entity credits the line against its due-from (or due-to) account, and the other entity debits the category against its due-to (or due-from) account. The claim stays open until a reimbursement settles it.</p>");
    if section.counterparts.is_empty() {
        body.push_str("<p class=\"muted\">No other entity is registered.</p></section>");
        return body;
    }
    let (chosen_entity, chosen_category) = match section.belongs {
        Some((e, c)) => (Some(e), Some(c)),
        None => (None, None),
    };
    let mut entities = option("", "(pick one)", chosen_entity.is_none());
    for other in section.counterparts {
        entities.push_str(&option(
            &other.slug,
            &other.name,
            chosen_entity == Some(other.slug.as_str()),
        ));
    }
    body.push_str(&format!(
        "<form method=\"get\" action=\"/e/{}/review/group\" class=\"filters\">{}{}<label><span>Entity</span><select name=\"xe\">{}</select></label><label><span>Its category</span><select name=\"xc\">{}{}</select></label><button>Preview both halves</button></form>",
        esc(slug),
        hidden("key", &group.key),
        hidden("month", month.unwrap_or("")),
        entities,
        option("", "(pick one)", chosen_category.is_none()),
        other_categories(section.counterparts, chosen_category)
    ));
    let unresolved: Vec<&str> = section
        .counterparts
        .iter()
        .filter(|c| !c.resolved())
        .map(|c| c.name.as_str())
        .collect();
    if !unresolved.is_empty() {
        body.push_str(&format!(
            "<p class=\"warn\">Inter-entity accounts are not set up with: {}. <a href=\"/e/{}/inter-entity\">Inter-entity accounts</a></p>",
            esc(&unresolved.join(", ")),
            esc(slug)
        ));
    }
    if section.belongs.is_some() {
        body.push_str(&format!(
            "<p><a href=\"{}\">Keep it in this entity</a></p>",
            group_href(slug, &group.key, month)
        ));
    }
    body.push_str("</section>");
    body
}

/// The most items one group's form may name.
const MAX_ITEM_PICKS: usize = 500;

/// Item picks from a form or query: ai.N.category=<ledger id> and
/// ai.N.entity=<slug>. Empty values are skipped; anything else refuses.
pub fn parse_amazon_picks(form: &Form) -> Result<Picks, &'static str> {
    let mut out = Picks::new();
    for (key, value) in form {
        let Some(rest) = key.strip_prefix("ai.") else {
            continue;
        };
        let (index, what) = rest.split_once('.').ok_or("bad_pick")?;
        let index: usize = index
            .parse()
            .ok()
            .filter(|i| *i < MAX_ITEM_PICKS)
            .ok_or("bad_pick")?;
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let pick = out.entry(index).or_default();
        match what {
            "category" if is_ulid(value) => pick.category = Some(value.to_string()),
            "entity" if crate::registry::valid_slug(value) => pick.entity = Some(value.to_string()),
            _ => return Err("bad_pick"),
        }
    }
    out.retain(|_, p| p.category.is_some() || p.entity.is_some());
    Ok(out)
}

/// Item picks as form pairs, for hidden fields and redirects.
pub fn amazon_pairs(picks: &Picks) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (index, pick) in picks {
        if let Some(category) = &pick.category {
            out.push((format!("ai.{index}.category"), category.clone()));
        }
        if let Some(entity) = &pick.entity {
            out.push((format!("ai.{index}.entity"), entity.clone()));
        }
    }
    out
}

fn name_of<'a>(list: &'a [(String, String)], id: &'a str) -> &'a str {
    list.iter()
        .find(|(found, _)| found == id)
        .map(|(_, name)| name.as_str())
        .unwrap_or(id)
}

/// The Amazon section: the items with a category and entity pick each
/// (GET preview, no JS), then the legs they collapse into.
fn amazon_section(
    slug: &str,
    month: Option<&str>,
    group: &ReviewGroup,
    section: &AmazonSection,
) -> String {
    let detail = section.detail;
    let currency = detail.currency.as_str();
    let title = match detail.kind {
        AmazonKind::Order => "Amazon order items",
        AmazonKind::Refund => "Amazon refund",
    };
    let mut body = format!(
        "<section><h2>{title}</h2><p class=\"muted\">From the stored Amazon export (<a href=\"/e/{}/amazon\">Amazon orders</a>). Each item takes its category and entity from a saved item rule, or from your pick. Amazon evidence outranks a Monarch split.</p>",
        esc(slug)
    );
    body.push_str(&format!(
        "<form method=\"get\" action=\"/e/{}/review/group\">{}{}",
        esc(slug),
        hidden("key", &group.key),
        hidden("month", month.unwrap_or(""))
    ));
    body.push_str("<table><thead><tr><th>Order</th><th>Date</th><th>Product</th><th>ASIN</th><th>Department</th><th class=\"num\">Amount</th><th>Category</th><th>Entity</th><th>Source</th></tr></thead><tbody>");
    for (index, line) in detail.lines.iter().enumerate() {
        let picked = section.picks.get(&index);
        let chosen_category = line.class.category.as_deref();
        let mut categories = option("", "(pick one)", chosen_category.is_none());
        for (id, name) in section.categories {
            categories.push_str(&option(id, name, chosen_category == Some(id.as_str())));
        }
        categories.push_str(&other_categories(section.others, chosen_category));
        let mut entities = String::new();
        let mut listed = false;
        for (entity_slug, name) in section.entities {
            listed |= *entity_slug == line.class.entity;
            entities.push_str(&option(
                entity_slug,
                name,
                *entity_slug == line.class.entity,
            ));
        }
        if !listed {
            entities.push_str(&option(&line.class.entity, &line.class.entity, true));
        }
        body.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td><td><select name=\"ai.{index}.category\">{}</select></td><td><select name=\"ai.{index}.entity\">{}</select></td><td>{}{}</td></tr>",
            esc(&line.order_id),
            esc(&line.date),
            esc(&line.product),
            esc(&line.asin),
            esc(&line.department),
            esc(&amount_text(Some(line.amount_minor), Some(currency))),
            categories,
            entities,
            esc(line.class.source.code()),
            if picked.is_some() { " (your pick)" } else { "" }
        ));
    }
    body.push_str("</tbody></table><p><button>Preview these picks</button></p></form>");
    body.push_str(&format!(
        "<h3>Legs</h3><p class=\"muted\">{}</p><table><thead><tr><th>Category</th><th>Entity</th><th class=\"num\">Amount</th><th>Source</th></tr></thead><tbody>",
        if detail.is_split() {
            "Split: the items differ in category or entity, so each leg posts on its own."
        } else {
            "One leg: every item shares category and entity, so the charge stays single-leg."
        }
    ));
    for leg in &detail.legs {
        body.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td class=\"num\">{}</td><td>{}</td></tr>",
            esc(leg
                .category
                .as_deref()
                .map(|id| name_of(section.categories, id))
                .unwrap_or("(unresolved)")),
            esc(name_of(section.entities, &leg.entity)),
            esc(&amount_text(Some(leg.amount_minor), Some(currency))),
            esc(leg.source.code())
        ));
    }
    body.push_str(&format!(
        "</tbody></table><p>Card lines total {}.</p>",
        esc(&amount_text(Some(detail.payment_minor), Some(currency)))
    ));
    if let Some(agrees) = detail.monarch_agrees {
        body.push_str(&format!(
            "<p class=\"muted\">Monarch split on this card line: {}.</p>",
            if agrees {
                "agrees with the items or legs"
            } else {
                "differs; the Amazon evidence wins"
            }
        ));
    }
    body.push_str("</section>");
    body
}

/// The Amazon orders page: import the export, counts, and the saved item
/// rules with a form to add one. Counts only: no order text.
pub fn render_amazon_page(
    slug: &str,
    division: &str,
    summary: &crate::amazon::Summary,
    files: usize,
    inputs: &AmazonInputs,
    categories: &[(String, String)],
    notice: Option<&str>,
) -> String {
    let mut body = format!(
        "<h1>Amazon orders \u{b7} {}</h1>{}<p class=\"muted\">Import the Amazon Request Your Data export (Your Orders.zip, unzipped): Your Amazon Orders/Order History.csv, Digital Content Orders.csv and Your Returns &amp; Refunds/Refund Details.csv. The files are stored as evidence. Charges are inferred per shipment (Order ID and Ship Date) and matched to Amazon card lines within {} days; a tie is never guessed.</p>",
        esc(division),
        notice_html(notice),
        accounting_recipes::v2::AMAZON_WINDOW_DAYS
    );
    body.push_str(&format!(
        "<form method=\"post\" action=\"/e/{}/amazon\" enctype=\"multipart/form-data\" class=\"filters\"><label><span>Export files</span><input type=\"file\" name=\"file\" multiple required></label><button>Import</button></form>",
        esc(slug)
    ));
    body.push_str(&format!(
        "<section><h2>Evidence</h2><table><tbody>\
<tr><td>Stored files</td><td class=\"num\">{files}</td></tr>\
<tr><td>Items</td><td class=\"num\">{}</td></tr>\
<tr><td>Inferred charges</td><td class=\"num\">{}</td></tr>\
<tr><td>Charges matched to card lines</td><td class=\"num\">{}</td></tr>\
<tr><td>Charges in a tie (not proposed)</td><td class=\"num\">{}</td></tr>\
<tr><td>Refunds</td><td class=\"num\">{}</td></tr>\
<tr><td>Refunds matched</td><td class=\"num\">{}</td></tr>\
<tr><td>Searches stopped at the bound</td><td class=\"num\">{}</td></tr>\
<tr><td>Stored files that no longer parse</td><td class=\"num\">{}</td></tr>\
</tbody></table><p><a href=\"/e/{}/review\">Review matched orders</a></p></section>",
        summary.items,
        summary.charges,
        summary.matched_charges,
        summary.tied_charges,
        summary.refunds,
        summary.matched_refunds,
        summary.bounded,
        summary.unreadable,
        esc(slug)
    ));
    body.push_str("<section><h2>Item rules</h2><p class=\"muted\">The narrowest match decides: ASIN, then product-name regex, then seller, then department. Rules that disagree at that level leave the item unresolved.</p>");
    if inputs.rules.is_empty() {
        body.push_str("<p class=\"muted\">No item rules yet.</p>");
    } else {
        body.push_str("<table><thead><tr><th>Matches</th><th>Pattern</th><th>Entity</th><th>Category</th></tr></thead><tbody>");
        for rule in &inputs.rules {
            body.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(rule.kind.label()),
                esc(&rule.pattern),
                esc(name_of(&inputs.entities, &rule.entity)),
                esc(rule
                    .category_id
                    .as_deref()
                    .map(|id| name_of(categories, id))
                    .unwrap_or("\u{2014}"))
            ));
        }
        body.push_str("</tbody></table>");
    }
    let mut kinds = String::new();
    for kind in RuleKind::ALL {
        kinds.push_str(&option(kind.code(), kind.label(), kind == RuleKind::Asin));
    }
    let mut entities = String::new();
    for (entity_slug, name) in &inputs.entities {
        entities.push_str(&option(entity_slug, name, *entity_slug == inputs.home));
    }
    if inputs.entities.is_empty() {
        entities.push_str(&option(&inputs.home, &inputs.home, true));
    }
    let mut category_options = option("", "(none)", true);
    for (id, name) in categories {
        category_options.push_str(&option(id, name, false));
    }
    body.push_str(&format!(
        "<form method=\"post\" action=\"/e/{}/amazon/rules\" class=\"filters\"><label><span>Matches</span><select name=\"kind\">{}</select></label><label><span>Pattern</span><input name=\"pattern\" maxlength=\"200\" required autocomplete=\"off\"></label><label><span>Entity</span><select name=\"entity\">{}</select></label><label><span>Category (this entity)</span><select name=\"category\">{}</select></label><button>Save rule</button></form></section>",
        esc(slug),
        kinds,
        entities,
        category_options
    ));
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_parse_known_slots_and_ulids_only() {
        let form = |pairs: &[(&str, &str)]| -> Form {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let id = "01HZY6Q9XG8S3T2V1W0A5B4C3D";
        let got = parse_overrides(&form(&[("key", "p.x"), ("o.hsa", id), ("o.roth_401k", "")]))
            .expect("parse");
        assert_eq!(got.len(), 1);
        assert_eq!(got.get("hsa").map(String::as_str), Some(id));
        assert_eq!(
            parse_overrides(&form(&[("o.net_pay", id)])),
            Err("bad_override")
        );
        assert_eq!(
            parse_overrides(&form(&[("o.hsa", "<b>")])),
            Err("bad_override")
        );
        assert!(parse_overrides(&form(&[("o.deposit.1111", id)])).is_ok());
        assert!(wants_save_default(&form(&[("save_default", "1")])));
        assert!(!wants_save_default(&form(&[])));
        let parsed = parse_defaults_form(&form(&[
            ("key", "p.ABC"),
            ("month", "2025-10"),
            ("o.hsa", id),
        ]))
        .expect("defaults form");
        assert_eq!(parsed.month.as_deref(), Some("2025-10"));
        assert_eq!(
            parse_defaults_form(&form(&[("o.hsa", id)])),
            Err("bad_form")
        );
    }

    fn form(pairs: &[(&str, &str)]) -> Form {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn group_form_validates_key_and_revision() {
        let ok = parse_group_form(&form(&[
            ("key", "d.01HZX"),
            ("rev", "4"),
            ("month", "2025-10"),
        ]))
        .expect("ok");
        assert_eq!(ok.rev, 4);
        assert_eq!(ok.month.as_deref(), Some("2025-10"));
        assert_eq!(ok.category, None);
        assert_eq!(
            parse_group_form(&form(&[("key", "d.x"), ("rev", "-1")])),
            Err("bad_form")
        );
        assert_eq!(
            parse_group_form(&form(&[("key", "<x>"), ("rev", "1")])),
            Err("bad_form")
        );
        assert_eq!(parse_group_form(&form(&[("rev", "1")])), Err("bad_form"));
        let junk_month =
            parse_group_form(&form(&[("key", "d.x"), ("rev", "1"), ("month", "2025-13")]))
                .expect("ok");
        assert_eq!(junk_month.month, None);
    }

    #[test]
    fn void_and_category_forms_check_their_choices() {
        assert_eq!(
            parse_void_form(&form(&[
                ("observation", "A1"),
                ("reason", "nope"),
                ("rev", "1")
            ])),
            Err("void_reason")
        );
        let void = parse_void_form(&form(&[
            ("observation", "A1"),
            ("reason", "duplicate"),
            ("rev", "2"),
        ]))
        .expect("void");
        assert_eq!(void.key, None);
        assert_eq!(
            parse_category_form(&form(&[("key", "s.x"), ("type", "asset"), ("rev", "1")])),
            Err("category_type")
        );
        let cat = parse_category_form(&form(&[
            ("key", "s.x"),
            ("type", "expense"),
            ("rev", "1"),
            ("name", "Dining <b>"),
        ]))
        .expect("cat");
        assert_eq!(cat.name, "Dining <b>");
    }

    #[test]
    fn run_form_keeps_order_and_drops_duplicates() {
        let run = parse_run_form(&form(&[
            ("key", "s.a"),
            ("key", "s.b"),
            ("key", "s.a"),
            ("rev", "3"),
        ]))
        .expect("run");
        assert_eq!(run.keys, vec!["s.a".to_string(), "s.b".to_string()]);
        assert_eq!(
            parse_run_form(&form(&[("key", "a b"), ("rev", "3")])),
            Err("bad_form")
        );
    }

    #[test]
    fn back_query_only_carries_clean_values() {
        assert_eq!(
            back_query(Some("2025-10"), &[("done", "committed")]),
            "?month=2025-10&done=committed"
        );
        assert_eq!(back_query(Some("bad"), &[("key", "x\"y")]), "");
        assert_eq!(back_query(None, &[]), "");
    }

    #[test]
    fn formatting_is_plain_and_notices_are_fixed() {
        assert_eq!(amount_text(Some(123_456), Some("USD")), "1234.56 USD");
        assert_eq!(amount_text(None, Some("USD")), "");
        assert_eq!(
            notice_text("<script>"),
            "That did not go through. Nothing was written."
        );
        assert_eq!(notice_text("committed"), "Committed.");
        assert!(notice_html(Some("<script>")).contains("did not go through"));
        assert!(!notice_html(Some("<script>")).contains("<script>"));
    }

    #[test]
    fn leg_edits_parse_add_remove_and_refuse_bad_rows() {
        let form = |pairs: &[(&str, &str)]| -> Form {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert_eq!(parse_leg_edits(&form(&[("key", "m.x")])), Ok(None));
        let rows = [
            ("leg.0.role", "principal"),
            ("leg.0.account", "01ARZ3NDEKTSV4RRFFQ69G5FAV"),
            ("leg.0.amount", "612.40"),
            ("leg.1.role", "interest"),
            ("leg.1.account", ""),
            ("leg.1.amount", "1,388.10"),
        ];
        let edits = parse_leg_edits(&form(&rows)).unwrap().unwrap();
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0].role, LegRole::Principal);
        assert_eq!(edits[1].account_id, None);
        let mut add = rows.to_vec();
        add.push(("add", "1"));
        assert_eq!(parse_leg_edits(&form(&add)).unwrap().unwrap().len(), 3);
        let mut remove = rows.to_vec();
        remove.push(("remove", "0"));
        let left = parse_leg_edits(&form(&remove)).unwrap().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].role, LegRole::Interest);
        let mut bad = rows.to_vec();
        bad[1] = ("leg.0.account", "<script>");
        assert_eq!(parse_leg_edits(&form(&bad)), Err("leg_form"));
        // Redirect pairs keep every row with a clean amount.
        let pairs = leg_pairs(&edits);
        assert!(pairs.contains(&("leg.1.amount".to_string(), "1388.10".to_string())));
        assert!(pairs
            .iter()
            .all(|(_, v)| v.is_empty() || clean_token(v).is_some()));
    }

    #[test]
    fn amazon_item_picks_parse_and_round_trip() {
        let form: Form = vec![
            ("ai.0.category".into(), "01JAAAAAAAAAAAAAAAAAAAAAAA".into()),
            ("ai.2.entity".into(), "household".into()),
            ("ai.3.category".into(), "".into()),
            ("key".into(), "a.x".into()),
        ];
        let picks = parse_amazon_picks(&form).expect("picks");
        assert_eq!(picks.len(), 2);
        assert_eq!(picks[&2].entity.as_deref(), Some("household"));
        assert_eq!(
            amazon_pairs(&picks),
            vec![
                (
                    "ai.0.category".to_string(),
                    "01JAAAAAAAAAAAAAAAAAAAAAAA".to_string()
                ),
                ("ai.2.entity".to_string(), "household".to_string()),
            ]
        );
        for bad in [
            ("ai.0.category", "<script>"),
            ("ai.0.entity", "Bad Slug"),
            ("ai.x.category", "01JAAAAAAAAAAAAAAAAAAAAAAA"),
            ("ai.9999.entity", "household"),
            ("ai.0.other", "household"),
        ] {
            let form: Form = vec![(bad.0.into(), bad.1.into())];
            assert_eq!(parse_amazon_picks(&form), Err("bad_pick"), "{bad:?}");
        }
    }
}
