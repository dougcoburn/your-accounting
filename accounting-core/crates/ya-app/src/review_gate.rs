//! Review gate (slice 9): ya review-gate checks the books against a
//! counts-only answer key (ya-review-key/1, recipe-review-loop-plan section 8).
//!
//! Two halves. [collect] reads every registered entity (worklist read model,
//! hint join, settlement groups, doctor) into [GateInput]. [evaluate] is pure:
//! it takes the key, that input and optional baselines and returns a
//! [GateReport]. Row refs and event digests are computed while collecting, so
//! the input holds no Monarch id, description, merchant, amount or account
//! number. The report holds counts, key group ids (g01, g17) and failure
//! classes only, in both the text and the JSON view.
//!
//! G6 (idempotence) and G8 (append-only across months) compare against a
//! baseline the same command writes (--baseline-out): run the gate, re-import
//! or import the next month, then run it again with --after-reimport or
//! --after-next-month. Without a baseline those two gates are skipped and the
//! verdict is incomplete. The gate itself never writes the books.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use accounting_kernel::v2::{
    hint_join, hint_leg_facts, review_command_facts, review_gate_facts, Severity,
    HINT_JOIN_WINDOW_DAYS,
};
use accounting_recipes::v2::PAYCHECK;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::error::AppError;
use crate::service::Books;
use crate::worklist::load_parts;

pub const KEY_SCHEMA: &str = "ya-review-key/1";
pub const REPORT_SCHEMA: &str = "ya-review-gate/1";
pub const BASELINE_SCHEMA: &str = "ya-review-gate-baseline/1";

/// Recipe types section 8 requires the gate to cover.
pub const REQUIRED_RECIPES: [&str; 7] = [
    "transfer",
    "card_payoff",
    "card_purchase",
    "refund",
    "dividend_interest",
    "recurring_bill",
    "paycheck",
];

/// The key's recipe type for a reimbursement between entities. Committed,
/// it is a half of a cross-entity charge or settlement (ADR 0013).
pub const KEY_REIMBURSEMENT: &str = "reimbursement";

/// Whether a group of this recipe satisfies the key's recipe type.
fn recipe_satisfies(key_recipe: &str, recipe: &str) -> bool {
    key_recipe == recipe
        || (key_recipe == KEY_REIMBURSEMENT
            && [
                accounting_recipes::v2::CROSS_ENTITY_CHARGE,
                accounting_recipes::v2::CROSS_ENTITY_SETTLEMENT,
            ]
            .contains(&recipe))
}

// ---------------------------------------------------------------- the key

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyTotals {
    pub monarch_rows: i64,
    pub grouped_rows: i64,
    pub ungrouped_rows: i64,
    pub groups: i64,
    pub expected_unmatched_rows: i64,
    pub statement_lines: i64,
    /// Open statement-chain issues the key expects. Not in the section 8
    /// schema; an absent field means 0 (expected after Doug's resolve).
    pub open_chain_issues: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartialDirection {
    Prior,
    Later,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPartial {
    pub direction: PartialDirection,
    pub slots: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyGroup {
    pub id: String,
    pub recipe: String,
    pub division: String,
    pub rows: Vec<String>,
    pub deferred: bool,
    pub partial: Option<KeyPartial>,
    pub ambiguous_ok: bool,
    /// Split hints the key declares: each is the row refs (two or more, all in
    /// rows) that together are one statement line. Optional; absent is none.
    pub splits: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpectedUnmatched {
    Pending,
    OutsidePeriod,
    NoStatement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UngroupedExpect {
    Unassigned,
    Voided,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewKey {
    pub month: String,
    pub synthetic: bool,
    pub totals: KeyTotals,
    pub groups: Vec<KeyGroup>,
    /// Row ref to its expected_unmatched reason; rows with null are omitted.
    pub expected_unmatched: BTreeMap<String, ExpectedUnmatched>,
    pub ungrouped: Vec<(String, UngroupedExpect)>,
}

/// First 16 hex characters of SHA-256(ya-review-key/1, NUL, Monarch Id).
pub fn row_ref(monarch_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(KEY_SCHEMA.as_bytes());
    hasher.update([0u8]);
    hasher.update(monarch_id.as_bytes());
    hex(&hasher.finalize()[..8])
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn sha_hex(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

fn bad(message: impl Into<String>) -> AppError {
    AppError::new("key", message)
}

pub fn is_month(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7
        && bytes[4] == b'-'
        && bytes[..4].iter().all(u8::is_ascii_digit)
        && matches!(
            &value[5..],
            "01" | "02" | "03" | "04" | "05" | "06" | "07" | "08" | "09" | "10" | "11" | "12"
        )
}

fn in_month(date: &str, month: &str) -> bool {
    date.len() >= 8 && date.starts_with(month) && date.as_bytes()[7] == b'-'
}

fn month_of(date: &str) -> String {
    date.chars().take(7).collect()
}

fn is_ref(value: &str) -> bool {
    value.len() == 16
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn int_field(object: &Map<String, Value>, name: &str, required: bool) -> Result<i64, AppError> {
    match object.get(name) {
        Some(value) => value
            .as_i64()
            .filter(|n| *n >= 0)
            .ok_or_else(|| bad(format!("totals.{name} must be a count"))),
        None if required => Err(bad(format!("totals.{name} is missing"))),
        None => Ok(0),
    }
}

fn str_field<'a>(
    object: &'a Map<String, Value>,
    name: &str,
    at: &str,
) -> Result<&'a str, AppError> {
    object
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| bad(format!("{at}.{name} must be a string")))
}

fn array<'a>(root: &'a Map<String, Value>, name: &str) -> Result<&'a Vec<Value>, AppError> {
    root.get(name)
        .and_then(Value::as_array)
        .ok_or_else(|| bad(format!("{name} must be an array")))
}

fn flag(object: &Map<String, Value>, name: &str, at: &str) -> Result<bool, AppError> {
    match object.get(name) {
        None => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(bad(format!("{at}.{name} must be true or false"))),
    }
}

fn parse_partial(object: &Map<String, Value>, at: &str) -> Result<Option<KeyPartial>, AppError> {
    match object.get("partial") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(partial)) => {
            let direction = match partial.get("direction").and_then(Value::as_str) {
                Some("prior") => PartialDirection::Prior,
                Some("later") => PartialDirection::Later,
                Some("both") => PartialDirection::Both,
                _ => {
                    return Err(bad(format!(
                        "{at}.partial.direction must be prior, later or both"
                    )))
                }
            };
            let slots = partial
                .get("slots")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| bad(format!("{at}.partial.slots must be a positive count")))?;
            Ok(Some(KeyPartial { direction, slots }))
        }
        Some(_) => Err(bad(format!("{at}.partial must be null or an object"))),
    }
}

/// Parse and check a ya-review-key/1 key. Errors name a field and an index,
/// never a value from the key.
/// A group's optional "splits": [[ref, ref, ...], ...]. Each split lists two or
/// more of the group's row refs; no ref is in two splits. Absent or null is none,
/// so keys written before split hints stay valid.
fn parse_splits(
    object: &Map<String, Value>,
    rows: &[String],
    at: &str,
) -> Result<Vec<Vec<String>>, AppError> {
    let list = match object.get("splits") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(list)) => list,
        Some(_) => return Err(bad(format!("{at}.splits must be an array"))),
    };
    let mut used = BTreeSet::new();
    let mut splits = Vec::new();
    for (index, split) in list.iter().enumerate() {
        let refs = split
            .as_array()
            .ok_or_else(|| bad(format!("{at}.splits[{index}] must be an array of row refs")))?;
        if refs.len() < 2 {
            return Err(bad(format!(
                "{at}.splits[{index}] needs two or more row refs"
            )));
        }
        let mut split_refs = Vec::new();
        for reference in refs {
            let reference = reference
                .as_str()
                .filter(|r| is_ref(r) && rows.iter().any(|row| row == r))
                .ok_or_else(|| bad(format!("{at}.splits[{index}] lists a ref not in rows")))?;
            if !used.insert(reference.to_string()) {
                return Err(bad(format!("{at}.splits[{index}] repeats a ref")));
            }
            split_refs.push(reference.to_string());
        }
        split_refs.sort();
        splits.push(split_refs);
    }
    Ok(splits)
}

/// G0 split check. Pure. declared is (key group id, refs) per declared split;
/// actual is the refs of each split hint the books matched. A split the books
/// found that the key does not declare is undeclared_split (subject: the key
/// group of its rows, or "-"); a declared split the books did not find is
/// split_mismatch (subject: its key group). Slice 12: an actual split whose
/// legs all share category and entity (a uniform split, required false) may
/// go undeclared: it posts as one leg either way.
pub fn split_failures<'a>(
    declared: &[(&'a str, Vec<String>)],
    actual: &[(Option<&'a str>, Vec<String>, bool)],
) -> Vec<(&'a str, &'static str)> {
    let mut out = Vec::new();
    for (group, refs, required) in actual {
        if *required && !declared.iter().any(|(_, want)| want == refs) {
            out.push((group.unwrap_or("-"), "undeclared_split"));
        }
    }
    for (group, refs) in declared {
        if !actual.iter().any(|(_, found, _)| found == refs) {
            out.push((*group, "split_mismatch"));
        }
    }
    out
}

pub fn parse_key(text: &str) -> Result<ReviewKey, AppError> {
    let value: Value = serde_json::from_str(text).map_err(|_| bad("the key is not JSON"))?;
    let root = value
        .as_object()
        .ok_or_else(|| bad("the key must be an object"))?;
    if root.get("schema").and_then(Value::as_str) != Some(KEY_SCHEMA) {
        return Err(bad("schema must be ya-review-key/1"));
    }
    let month = root
        .get("month")
        .and_then(Value::as_str)
        .filter(|m| is_month(m))
        .ok_or_else(|| bad("month must be YYYY-MM"))?
        .to_string();
    let synthetic = match root.get("_synthetic") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(bad("_synthetic must be true or false")),
    };
    let totals = root
        .get("totals")
        .and_then(Value::as_object)
        .ok_or_else(|| bad("totals must be an object"))?;
    let totals = KeyTotals {
        monarch_rows: int_field(totals, "monarch_rows", true)?,
        grouped_rows: int_field(totals, "grouped_rows", true)?,
        ungrouped_rows: int_field(totals, "ungrouped_rows", true)?,
        groups: int_field(totals, "groups", true)?,
        expected_unmatched_rows: int_field(totals, "expected_unmatched_rows", true)?,
        statement_lines: int_field(totals, "statement_lines", true)?,
        open_chain_issues: int_field(totals, "open_chain_issues", false)?,
    };
    let mut seen_groups = BTreeSet::new();
    let mut grouped_refs = BTreeSet::new();
    let mut groups = Vec::new();
    for (index, item) in array(root, "groups")?.iter().enumerate() {
        let at = format!("groups[{index}]");
        let object = item
            .as_object()
            .ok_or_else(|| bad(format!("{at} must be an object")))?;
        let id = str_field(object, "id", &at)?;
        if !is_token(id) || !seen_groups.insert(id.to_string()) {
            return Err(bad(format!("{at}.id must be a unique short id")));
        }
        let recipe = str_field(object, "recipe", &at)?;
        let division = str_field(object, "division", &at)?;
        if !is_token(recipe) || !is_token(division) {
            return Err(bad(format!("{at}: recipe and division must be short ids")));
        }
        let mut rows = Vec::new();
        let list = object
            .get("rows")
            .and_then(Value::as_array)
            .ok_or_else(|| bad(format!("{at}.rows must be an array")))?;
        for (row_index, row) in list.iter().enumerate() {
            let row = row
                .as_str()
                .filter(|r| is_ref(r))
                .ok_or_else(|| bad(format!("{at}.rows[{row_index}] must be a 16-hex row ref")))?;
            if !grouped_refs.insert(row.to_string()) {
                return Err(bad(format!("{at}.rows[{row_index}] is in another group")));
            }
            rows.push(row.to_string());
        }
        if rows.is_empty() {
            return Err(bad(format!("{at}.rows is empty")));
        }
        let splits = parse_splits(object, &rows, &at)?;
        groups.push(KeyGroup {
            id: id.to_string(),
            recipe: recipe.to_string(),
            division: division.to_string(),
            rows,
            deferred: flag(object, "deferred", &at)?,
            partial: parse_partial(object, &at)?,
            ambiguous_ok: flag(object, "ambiguous_ok", &at)?,
            splits,
        });
    }
    let mut expected_unmatched = BTreeMap::new();
    for (index, item) in array(root, "rows")?.iter().enumerate() {
        let at = format!("rows[{index}]");
        let object = item
            .as_object()
            .ok_or_else(|| bad(format!("{at} must be an object")))?;
        let reference = str_field(object, "ref", &at)?;
        if !is_ref(reference) {
            return Err(bad(format!("{at}.ref must be a 16-hex row ref")));
        }
        let reason = match object.get("expected_unmatched") {
            None | Some(Value::Null) => None,
            Some(Value::String(reason)) => Some(match reason.as_str() {
                "pending" => ExpectedUnmatched::Pending,
                "outside_period" => ExpectedUnmatched::OutsidePeriod,
                "no_statement" => ExpectedUnmatched::NoStatement,
                _ => {
                    return Err(bad(format!(
                        "{at}.expected_unmatched is not a known reason"
                    )))
                }
            }),
            Some(_) => {
                return Err(bad(format!(
                    "{at}.expected_unmatched must be a string or null"
                )))
            }
        };
        if let Some(reason) = reason {
            if expected_unmatched
                .insert(reference.to_string(), reason)
                .is_some()
            {
                return Err(bad(format!("{at}.ref is listed twice")));
            }
        }
    }
    let mut ungrouped = Vec::new();
    let mut ungrouped_refs = BTreeSet::new();
    for (index, item) in array(root, "ungrouped")?.iter().enumerate() {
        let at = format!("ungrouped[{index}]");
        let object = item
            .as_object()
            .ok_or_else(|| bad(format!("{at} must be an object")))?;
        let reference = str_field(object, "ref", &at)?;
        if !is_ref(reference)
            || grouped_refs.contains(reference)
            || !ungrouped_refs.insert(reference.to_string())
        {
            return Err(bad(format!(
                "{at}.ref must be a 16-hex row ref in no group, listed once"
            )));
        }
        let expect = match object.get("expect").and_then(Value::as_str) {
            Some("unassigned") => UngroupedExpect::Unassigned,
            Some("voided") => UngroupedExpect::Voided,
            _ => return Err(bad(format!("{at}.expect must be unassigned or voided"))),
        };
        ungrouped.push((reference.to_string(), expect));
    }
    if totals.groups != count(groups.len()) {
        return Err(bad("totals.groups does not equal the number of groups"));
    }
    if totals.ungrouped_rows != count(ungrouped.len()) {
        return Err(bad(
            "totals.ungrouped_rows does not equal the number of ungrouped rows",
        ));
    }
    if totals.expected_unmatched_rows != count(expected_unmatched.len()) {
        return Err(bad(
            "totals.expected_unmatched_rows does not equal the rows flagged expected_unmatched",
        ));
    }
    Ok(ReviewKey {
        month,
        synthetic,
        totals,
        groups,
        expected_unmatched,
        ungrouped,
    })
}

// ---------------------------------------------------------------- input

/// A hint row. row_ref is the key row ref, never the Monarch Id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintFact {
    pub id: String,
    pub row_ref: String,
    pub occurred_date: String,
    pub voided: bool,
}

/// A non-hint observation and its worklist lane
/// (unassigned, suggested, interpreted, reconciled or voided).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatementFact {
    pub id: String,
    pub occurred_date: String,
    pub lane: String,
}

/// A current settlement group: reconciled, or a draft with its expected slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupFact {
    pub group_id: String,
    pub recipe_id: String,
    pub instance_id: Option<String>,
    pub reconciled: bool,
    pub expected_slots: u32,
    pub members: Vec<String>,
}

/// How a Monarch split compares with the recipe's legs on the same statement
/// line: the committed group's debit lines, else a linked mortgage statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitRecipe {
    Agrees,
    Mismatch,
    /// Not committed and no statement evidence: nothing to confirm yet.
    NoRecipe,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntityFacts {
    pub slug: String,
    pub hints: Vec<HintFact>,
    pub statements: Vec<StatementFact>,
    /// (hint observation id, statement observation id).
    pub joined: Vec<(String, String)>,
    pub unjoined_hints: Vec<String>,
    pub unhinted_statements: Vec<String>,
    /// (hint observation ids, statement observation ids) per tie.
    pub ties: Vec<(Vec<String>, Vec<String>)>,
    /// (hint observation ids, statement observation id) per split hint.
    pub splits: Vec<(Vec<String>, String)>,
    /// Per split hint statement line: does the Monarch split agree with the
    /// recipe's legs (slice 11)? The verdict only, never the amounts.
    pub split_recipe: Vec<(String, SplitRecipe)>,
    /// Split hint statement lines whose legs all share category and entity
    /// (slice 12): Amazon evidence that collapses to one leg, else Monarch
    /// rows that all name one category. They need not be declared.
    pub split_uniform: Vec<String>,
    pub groups: Vec<GroupFact>,
    /// Doctor findings of severity bugcheck or import.
    pub doctor_failing: i64,
    pub unbalanced_events: i64,
    pub open_chain_issues: i64,
    pub reversals: i64,
    pub reversals_not_superseded: i64,
    /// Event id to a digest of its effective date and lines, for events
    /// effective in the gated month.
    pub month_events: BTreeMap<String, String>,
    /// "seq:commit id" in seq order.
    pub commits: Vec<String>,
    /// Current cross-entity recipe halves in this entity's books (ADR 0013).
    pub cross_halves: i64,
    /// Claims still open (not netted to zero).
    pub open_claims: i64,
    /// (claim instance, code) per half problem: missing_half,
    /// expectation_mismatch, unknown_counterpart, claims_unattributed.
    pub cross_findings: Vec<(String, String)>,
    /// Current escrow disbursement entries whose mortgage payment was
    /// reversed without reversing them.
    pub orphan_escrow_disbursements: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateInput {
    pub month: String,
    pub entities: Vec<EntityFacts>,
}

// ---------------------------------------------------------------- report

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Fail,
    Skipped,
}

impl Status {
    pub fn code(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Skipped => "skipped",
        }
    }
}

/// One failing item: a key group id (g04), or a fixed label such as
/// ungrouped, unkeyed, a count name or "-", and a failure class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub subject: String,
    pub class: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateResult {
    pub id: &'static str,
    pub name: &'static str,
    pub status: Status,
    pub counts: BTreeMap<String, i64>,
    pub failures: Vec<Failure>,
}

impl GateResult {
    pub fn count(&self, name: &str) -> i64 {
        self.counts.get(name).copied().unwrap_or(0)
    }

    pub fn fails(&self, subject: &str, class: &str) -> bool {
        self.failures
            .iter()
            .any(|f| f.subject == subject && f.class == class)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateReport {
    pub month: String,
    pub synthetic: bool,
    pub gates: Vec<GateResult>,
    /// Reported, never failing: open_partial_groups, expected_slots.
    pub reported: BTreeMap<String, i64>,
}

impl GateReport {
    pub fn gate(&self, id: &str) -> &GateResult {
        self.gates
            .iter()
            .find(|gate| gate.id == id)
            .expect("every gate is reported")
    }

    /// fail when any gate fails, incomplete when one was skipped, else pass.
    pub fn verdict(&self) -> &'static str {
        if self.gates.iter().any(|g| g.status == Status::Fail) {
            "fail"
        } else if self.gates.iter().any(|g| g.status == Status::Skipped) {
            "incomplete"
        } else {
            "pass"
        }
    }

    /// 0 pass, 1 fail, 2 incomplete.
    pub fn exit_code(&self) -> u8 {
        match self.verdict() {
            "pass" => 0,
            "fail" => 1,
            _ => 2,
        }
    }
}

struct Builder {
    id: &'static str,
    name: &'static str,
    counts: BTreeMap<String, i64>,
    failures: Vec<Failure>,
}

impl Builder {
    fn new(id: &'static str, name: &'static str) -> Self {
        Self {
            id,
            name,
            counts: BTreeMap::new(),
            failures: Vec::new(),
        }
    }

    fn count(&mut self, name: impl Into<String>, value: usize) {
        self.counts.insert(name.into(), count(value));
    }

    fn set(&mut self, name: impl Into<String>, value: i64) {
        self.counts.insert(name.into(), value);
    }

    fn fail(&mut self, subject: impl Into<String>, class: &'static str) {
        self.failures.push(Failure {
            subject: subject.into(),
            class,
        });
    }

    fn done(mut self) -> GateResult {
        self.failures
            .sort_by(|a, b| a.subject.cmp(&b.subject).then(a.class.cmp(b.class)));
        self.failures.dedup();
        GateResult {
            id: self.id,
            name: self.name,
            status: if self.failures.is_empty() {
                Status::Pass
            } else {
                Status::Fail
            },
            counts: self.counts,
            failures: self.failures,
        }
    }

    fn skipped(self) -> GateResult {
        GateResult {
            id: self.id,
            name: self.name,
            status: Status::Skipped,
            counts: self.counts,
            failures: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------- evaluation

/// A settlement unit: one group, or every group of one paycheck instance.
struct Unit<'a> {
    slug: &'a str,
    recipe: &'a str,
    /// The recipe instance of a cross-entity half's group.
    instance: Option<&'a str>,
    reconciled_all: bool,
    /// Every group that is not reconciled waits on an expected slot.
    open_groups_blocked: bool,
    expected_slots: u32,
    members: BTreeSet<&'a str>,
}

struct Index<'a> {
    month: &'a str,
    hint_by_ref: HashMap<&'a str, &'a HintFact>,
    hint_joined: HashMap<&'a str, &'a str>,
    /// Hint id to the statement ids of its tie.
    tied_hints: HashMap<&'a str, &'a [String]>,
    statements: HashMap<&'a str, &'a StatementFact>,
    units: Vec<Unit<'a>>,
    unit_of: HashMap<&'a str, usize>,
}

impl<'a> Index<'a> {
    fn new(input: &'a GateInput) -> Self {
        let mut index = Index {
            month: &input.month,
            hint_by_ref: HashMap::new(),
            hint_joined: HashMap::new(),
            tied_hints: HashMap::new(),
            statements: HashMap::new(),
            units: Vec::new(),
            unit_of: HashMap::new(),
        };
        for entity in &input.entities {
            for hint in entity.hints.iter().filter(|h| !h.voided) {
                index.hint_by_ref.insert(&hint.row_ref, hint);
            }
            for (hint, statement) in &entity.joined {
                index.hint_joined.insert(hint, statement);
            }
            for (hints, statement) in &entity.splits {
                for hint in hints {
                    index.hint_joined.insert(hint, statement);
                }
            }
            for (hints, statements) in &entity.ties {
                for hint in hints {
                    index.tied_hints.insert(hint, statements);
                }
            }
            for statement in &entity.statements {
                index.statements.insert(&statement.id, statement);
            }
            let mut by_unit: BTreeMap<String, Vec<&GroupFact>> = BTreeMap::new();
            for group in &entity.groups {
                let key = match (&group.instance_id, group.recipe_id == PAYCHECK) {
                    (Some(instance), true) => format!("p.{instance}"),
                    _ => format!("g.{}", group.group_id),
                };
                by_unit.entry(key).or_default().push(group);
            }
            for groups in by_unit.values() {
                let unit = Unit {
                    slug: &entity.slug,
                    recipe: &groups[0].recipe_id,
                    instance: groups[0].instance_id.as_deref(),
                    reconciled_all: groups.iter().all(|g| g.reconciled),
                    open_groups_blocked: groups
                        .iter()
                        .all(|g| g.reconciled || g.expected_slots > 0),
                    expected_slots: groups
                        .iter()
                        .filter(|g| !g.reconciled)
                        .map(|g| g.expected_slots)
                        .sum(),
                    members: groups
                        .iter()
                        .flat_map(|g| g.members.iter().map(String::as_str))
                        .collect(),
                };
                let at = index.units.len();
                for member in &unit.members {
                    if unit.reconciled_all || !index.unit_of.contains_key(member) {
                        index.unit_of.insert(member, at);
                    }
                }
                index.units.push(unit);
            }
        }
        index
    }

    fn statement_in_month(&self, id: &str) -> bool {
        self.statements
            .get(id)
            .is_some_and(|s| in_month(&s.occurred_date, self.month))
    }

    fn month_members(&self, unit: &Unit<'a>) -> BTreeSet<&'a str> {
        unit.members
            .iter()
            .copied()
            .filter(|id| self.statement_in_month(id))
            .collect()
    }
}

/// How a key group's rows land on statement lines and settlement units.
enum Placement {
    /// A row is unmatched or in a tie; G0 counts it.
    Unresolved,
    /// Some October line is in no current group.
    Unplaced,
    /// Lines split across units, or the unit holds other October lines.
    Split,
    Merged,
    Unit(usize),
}

fn place_group(index: &Index<'_>, group: &KeyGroup) -> Placement {
    let mut lines = BTreeSet::new();
    for reference in &group.rows {
        let Some(hint) = index.hint_by_ref.get(reference.as_str()) else {
            continue;
        };
        if let Some(tie) = index.tied_hints.get(hint.id.as_str()) {
            // An accepted tie gives the same recipe and Division for every
            // assignment (section 5), so its statement lines are the group's.
            if !group.ambiguous_ok {
                return Placement::Unresolved;
            }
            lines.extend(
                tie.iter()
                    .map(String::as_str)
                    .filter(|id| index.statement_in_month(id)),
            );
            continue;
        }
        match index.hint_joined.get(hint.id.as_str()) {
            Some(statement) => {
                if index.statement_in_month(statement) {
                    lines.insert(*statement);
                }
            }
            None if in_month(&hint.occurred_date, index.month) => return Placement::Unresolved,
            None => {}
        }
    }
    if lines.is_empty() {
        return Placement::Unresolved;
    }
    let mut units = BTreeSet::new();
    for line in &lines {
        match index.unit_of.get(line) {
            Some(unit) => {
                units.insert(*unit);
            }
            None => return Placement::Unplaced,
        }
    }
    if units.len() > 1 {
        return Placement::Split;
    }
    let unit = *units.iter().next().expect("one unit");
    if index.month_members(&index.units[unit]) != lines {
        return Placement::Merged;
    }
    Placement::Unit(unit)
}

struct KeyLookup<'k> {
    group_of_ref: HashMap<&'k str, &'k KeyGroup>,
    ungrouped: HashMap<&'k str, UngroupedExpect>,
}

impl<'k> KeyLookup<'k> {
    fn new(key: &'k ReviewKey) -> Self {
        Self {
            group_of_ref: key
                .groups
                .iter()
                .flat_map(|g| g.rows.iter().map(move |r| (r.as_str(), g)))
                .collect(),
            ungrouped: key
                .ungrouped
                .iter()
                .map(|(r, e)| (r.as_str(), *e))
                .collect(),
        }
    }

    fn subject(&self, key: &ReviewKey, reference: &str) -> String {
        if let Some(group) = self.group_of_ref.get(reference) {
            group.id.clone()
        } else if self.ungrouped.contains_key(reference) {
            "ungrouped".to_string()
        } else if key.expected_unmatched.contains_key(reference) {
            "expected_unmatched".to_string()
        } else {
            "unkeyed".to_string()
        }
    }
}

fn g0_correspondence(
    key: &ReviewKey,
    input: &GateInput,
    index: &Index<'_>,
    lookup: &KeyLookup<'_>,
    placements: &[(&KeyGroup, Placement)],
) -> GateResult {
    let month = key.month.as_str();
    let mut gate = Builder::new("G0", "correspondence");
    let hint_info: HashMap<&str, (&str, bool)> = input
        .entities
        .iter()
        .flat_map(|e| e.hints.iter())
        .map(|h| {
            (
                h.id.as_str(),
                (h.row_ref.as_str(), in_month(&h.occurred_date, month)),
            )
        })
        .collect();
    let in_scope = |id: &str| hint_info.get(id).is_some_and(|(_, m)| *m);
    let ref_of = |id: &str| hint_info.get(id).map(|(r, _)| *r).unwrap_or("");
    let (mut matched, mut unmatched_monarch, mut expected_unmatched) = (0, 0, 0);
    let (mut unmatched_statement, mut ambiguous, mut ambiguous_ok) = (0, 0, 0);
    let (mut split_lines, mut split_rows) = (0, 0);
    let (mut recipe_agree, mut recipe_mismatch, mut recipe_none) = (0, 0, 0);
    let mut split_uniform = 0;
    let mut actual_splits: Vec<(Option<&str>, Vec<String>, bool)> = Vec::new();
    for entity in &input.entities {
        let verdicts: BTreeMap<&str, SplitRecipe> = entity
            .split_recipe
            .iter()
            .map(|(id, verdict)| (id.as_str(), *verdict))
            .collect();
        matched += entity.joined.iter().filter(|(h, _)| in_scope(h)).count();
        // A split hint is one matched statement line, however many rows it has.
        for (hints, statement) in &entity.splits {
            if !hints.iter().any(|h| in_scope(h)) && !index.statement_in_month(statement) {
                continue;
            }
            matched += 1;
            split_lines += 1;
            split_rows += hints.len();
            let mut refs: Vec<String> = hints.iter().map(|h| ref_of(h).to_string()).collect();
            refs.sort();
            let groups: BTreeSet<&str> = refs
                .iter()
                .filter_map(|r| lookup.group_of_ref.get(r.as_str()).map(|g| g.id.as_str()))
                .collect();
            let group = match (groups.len(), groups.iter().next()) {
                (1, Some(id)) => Some(*id),
                _ => None,
            };
            // Slice 11: the Monarch split only confirms the recipe's legs.
            match verdicts.get(statement.as_str()) {
                Some(SplitRecipe::Agrees) => recipe_agree += 1,
                Some(SplitRecipe::Mismatch) => {
                    recipe_mismatch += 1;
                    gate.fail(group.unwrap_or("-"), "split_recipe_mismatch");
                }
                _ => recipe_none += 1,
            }
            let uniform = entity.split_uniform.iter().any(|s| s == statement);
            if uniform {
                split_uniform += 1;
            }
            actual_splits.push((group, refs, !uniform));
        }
        for hint in entity.unjoined_hints.iter().filter(|h| in_scope(h)) {
            let reference = ref_of(hint);
            if key.expected_unmatched.contains_key(reference)
                || lookup.ungrouped.get(reference) == Some(&UngroupedExpect::Voided)
            {
                expected_unmatched += 1;
            } else {
                unmatched_monarch += 1;
                gate.fail(lookup.subject(key, reference), "unmatched_monarch");
            }
        }
        for statement in &entity.unhinted_statements {
            if index.statement_in_month(statement) {
                unmatched_statement += 1;
                gate.fail("-", "unmatched_statement");
            }
        }
        for (hints, statements) in &entity.ties {
            let touches = hints.iter().any(|h| in_scope(h))
                || statements.iter().any(|s| index.statement_in_month(s));
            if !touches {
                continue;
            }
            let refs: Vec<&str> = hints.iter().map(|h| ref_of(h)).collect();
            let groups: BTreeSet<Option<&str>> = refs
                .iter()
                .map(|r| lookup.group_of_ref.get(r).map(|g| g.id.as_str()))
                .collect();
            let accepted = match groups.iter().next() {
                Some(Some(id)) if groups.len() == 1 => {
                    key.groups.iter().any(|g| g.id == *id && g.ambiguous_ok)
                }
                Some(None) if groups.len() == 1 => {
                    refs.iter().all(|r| lookup.ungrouped.contains_key(r))
                }
                _ => false,
            };
            if accepted {
                ambiguous_ok += 1;
                continue;
            }
            ambiguous += 1;
            for id in groups.iter().flatten() {
                gate.fail(*id, "ambiguous");
            }
            if groups.contains(&None) {
                gate.fail("-", "ambiguous");
            }
        }
        for hint in entity.hints.iter().filter(|h| !h.voided) {
            let reference = hint.row_ref.as_str();
            if in_month(&hint.occurred_date, month) && lookup.subject(key, reference) == "unkeyed" {
                gate.fail("unkeyed", "unkeyed_monarch");
            }
        }
    }
    let declared: Vec<(&str, Vec<String>)> = key
        .groups
        .iter()
        .flat_map(|g| {
            g.splits
                .iter()
                .map(move |refs| (g.id.as_str(), refs.clone()))
        })
        .filter(|(_, refs)| {
            refs.iter().any(|r| {
                index
                    .hint_by_ref
                    .get(r.as_str())
                    .is_some_and(|h| in_month(&h.occurred_date, month))
            })
        })
        .collect();
    let mut split_mismatch = 0;
    for (subject, class) in split_failures(&declared, &actual_splits) {
        split_mismatch += 1;
        gate.fail(subject, class);
    }
    let mut mismatch = 0;
    for (group, placement) in placements {
        let class = match placement {
            Placement::Split => "correspondence_split",
            Placement::Merged => "correspondence_merged",
            _ => continue,
        };
        mismatch += 1;
        gate.fail(group.id.clone(), class);
    }
    gate.count("matched", matched);
    gate.count("unmatched_monarch", unmatched_monarch);
    gate.count("unmatched_statement", unmatched_statement);
    gate.count("expected_unmatched", expected_unmatched);
    gate.count("ambiguous", ambiguous);
    gate.count("ambiguous_ok", ambiguous_ok);
    gate.count("correspondence_mismatch", mismatch);
    gate.count("split_lines", split_lines);
    gate.count("split_rows", split_rows);
    gate.count("split_mismatch", split_mismatch);
    gate.count("split_uniform", split_uniform);
    gate.count("split_recipe_agree", recipe_agree);
    gate.count("split_recipe_mismatch", recipe_mismatch);
    gate.count("split_recipe_none", recipe_none);
    gate.done()
}

fn g1_imported(key: &ReviewKey, input: &GateInput) -> GateResult {
    let month = key.month.as_str();
    let mut gate = Builder::new("G1", "imported");
    let mut statements: BTreeMap<String, usize> = BTreeMap::new();
    let mut hints: BTreeMap<String, usize> = BTreeMap::new();
    for entity in &input.entities {
        for s in entity.statements.iter().filter(|s| s.lane != "voided") {
            *statements.entry(month_of(&s.occurred_date)).or_default() += 1;
        }
        for h in entity.hints.iter().filter(|h| !h.voided) {
            *hints.entry(month_of(&h.occurred_date)).or_default() += 1;
        }
    }
    let statement_lines = statements.get(month).copied().unwrap_or(0);
    let monarch_rows = hints.get(month).copied().unwrap_or(0);
    // Rows of a split hint are imported rows like any other; this count says
    // how many of the month's rows are split legs of one statement line.
    let month_hints: BTreeSet<&str> = input
        .entities
        .iter()
        .flat_map(|e| e.hints.iter())
        .filter(|h| !h.voided && in_month(&h.occurred_date, month))
        .map(|h| h.id.as_str())
        .collect();
    let split_rows = input
        .entities
        .iter()
        .flat_map(|e| e.splits.iter().flat_map(|(hints, _)| hints.iter()))
        .filter(|h| month_hints.contains(h.as_str()))
        .count();
    gate.count("split_rows", split_rows);
    gate.count("statement_lines", statement_lines);
    gate.set("expected_statement_lines", key.totals.statement_lines);
    gate.count("monarch_rows", monarch_rows);
    gate.set("expected_monarch_rows", key.totals.monarch_rows);
    for (m, n) in statements.iter().filter(|(m, _)| m.as_str() != month) {
        gate.count(format!("statement_lines.{m}"), *n);
    }
    for (m, n) in hints.iter().filter(|(m, _)| m.as_str() != month) {
        gate.count(format!("monarch_rows.{m}"), *n);
    }
    if count(statement_lines) != key.totals.statement_lines {
        gate.fail("statement_lines", "count_mismatch");
    }
    if count(monarch_rows) != key.totals.monarch_rows {
        gate.fail("monarch_rows", "count_mismatch");
    }
    gate.done()
}

/// G2 and G3 share the placement of every key group.
fn g2_g3(
    key: &ReviewKey,
    input: &GateInput,
    index: &Index<'_>,
    lookup: &KeyLookup<'_>,
    placements: &[(&KeyGroup, Placement)],
) -> (GateResult, GateResult) {
    let month = key.month.as_str();
    let mut g2 = Builder::new("G2", "groups_committed");
    let mut g3 = Builder::new("G3", "observations_placed");
    let mut matched_units: BTreeSet<usize> = BTreeSet::new();
    let mut accepted_open: BTreeSet<usize> = BTreeSet::new();
    let mut satisfied: BTreeMap<&str, usize> = BTreeMap::new();
    let mut deferred_identified = 0;
    for (group, placement) in placements {
        let target = if group.deferred { &mut g3 } else { &mut g2 };
        let unit = match placement {
            Placement::Unit(unit) => *unit,
            Placement::Unplaced if !group.deferred => {
                target.fail(group.id.clone(), "not_committed");
                continue;
            }
            _ if group.deferred => {
                target.fail(group.id.clone(), "deferred_not_identified");
                continue;
            }
            _ => {
                // Reported under G0; the group is not satisfied.
                target.fail(group.id.clone(), "correspondence");
                continue;
            }
        };
        matched_units.insert(unit);
        let found = &index.units[unit];
        if !recipe_satisfies(&group.recipe, found.recipe) {
            target.fail(group.id.clone(), "wrong_recipe");
            continue;
        }
        if found.slug != group.division {
            target.fail(group.id.clone(), "wrong_division");
            continue;
        }
        // A cross-entity half is committed only with its counterpart half.
        let half_missing = found.instance.is_some_and(|instance| {
            input.entities.iter().any(|e| {
                e.slug == found.slug
                    && e.cross_findings
                        .iter()
                        .any(|(i, code)| i == instance && code == "missing_half")
            })
        });
        if half_missing {
            target.fail(group.id.clone(), "counterpart_half_missing");
            continue;
        }
        if group.deferred {
            deferred_identified += 1;
            accepted_open.insert(unit);
            continue;
        }
        let class = if found.reconciled_all {
            None
        } else if group.recipe == PAYCHECK && found.open_groups_blocked {
            // Expected-slot groups of the paystub may stay open (section 6).
            None
        } else if let Some(partial) = &group.partial {
            if !found.open_groups_blocked {
                Some("not_committed")
            } else if found.expected_slots != partial.slots {
                Some("partial_slots_mismatch")
            } else {
                None
            }
        } else {
            Some("not_committed")
        };
        match class {
            Some(class) => g2.fail(group.id.clone(), class),
            None => {
                if !found.reconciled_all {
                    accepted_open.insert(unit);
                }
                *satisfied.entry(group.recipe.as_str()).or_default() += 1;
            }
        }
    }
    let mut unkeyed_committed = 0;
    for (at, unit) in index.units.iter().enumerate() {
        if unit.reconciled_all
            && !matched_units.contains(&at)
            && !index.month_members(unit).is_empty()
        {
            unkeyed_committed += 1;
            g2.fail("-", "committed_without_key_group");
        }
    }
    g2.count(
        "key_groups",
        key.groups.iter().filter(|g| !g.deferred).count(),
    );
    g2.count("satisfied", satisfied.values().sum());
    for recipe in REQUIRED_RECIPES {
        g2.count(
            format!("satisfied.{recipe}"),
            satisfied.get(recipe).copied().unwrap_or(0),
        );
    }
    g2.count("committed_without_key_group", unkeyed_committed);

    let expected_lines: BTreeSet<&str> = key
        .ungrouped
        .iter()
        .filter(|(_, e)| *e == UngroupedExpect::Unassigned)
        .filter_map(|(r, _)| index.hint_by_ref.get(r.as_str()))
        .filter_map(|h| index.hint_joined.get(h.id.as_str()).copied())
        .collect();
    let mut lanes: BTreeMap<&str, usize> = BTreeMap::new();
    let (mut unassigned_unexpected, mut interpreted_unexpected) = (0, 0);
    for s in input
        .entities
        .iter()
        .flat_map(|e| e.statements.iter())
        .filter(|s| in_month(&s.occurred_date, month))
    {
        *lanes.entry(s.lane.as_str()).or_default() += 1;
        match s.lane.as_str() {
            "unassigned" | "suggested" if !expected_lines.contains(s.id.as_str()) => {
                unassigned_unexpected += 1;
            }
            "interpreted" => {
                let accepted = index
                    .unit_of
                    .get(s.id.as_str())
                    .is_some_and(|u| accepted_open.contains(u));
                if !accepted {
                    interpreted_unexpected += 1;
                }
            }
            _ => {}
        }
    }
    let lane = |name: &str| lanes.get(name).copied().unwrap_or(0);
    let unassigned = lane("unassigned") + lane("suggested");
    let expected =
        |want: UngroupedExpect| lookup.ungrouped.values().filter(|e| **e == want).count();
    let expected_unassigned = expected(UngroupedExpect::Unassigned);
    let expected_voided = expected(UngroupedExpect::Voided);
    g3.count("unassigned", unassigned);
    g3.count("expected_unassigned", expected_unassigned);
    g3.count("unassigned_unexpected", unassigned_unexpected);
    g3.count("reconciled", lane("reconciled"));
    g3.count("interpreted", lane("interpreted"));
    g3.count("interpreted_unexpected", interpreted_unexpected);
    g3.count("voided", lane("voided"));
    g3.count("expected_voided", expected_voided);
    g3.count("deferred", key.groups.iter().filter(|g| g.deferred).count());
    g3.count("deferred_identified", deferred_identified);
    if unassigned_unexpected > 0 || unassigned != expected_unassigned {
        g3.fail("unassigned", "count_mismatch");
    }
    if interpreted_unexpected > 0 {
        g3.fail("interpreted", "not_committed");
    }
    if lane("voided") != expected_voided {
        g3.fail("voided", "count_mismatch");
    }
    (g2.done(), g3.done())
}

/// G5 (ADR 0004, ADR 0013): every cross-entity half has its counterpart
/// half, the two agree on the inter-entity amount, and every due line is
/// attributed to the claims it opens or settles (INV-021). Counts only.
fn g5_cross_entity(input: &GateInput) -> GateResult {
    let mut g5 = Builder::new("G5", "cross_entity_halves_paired");
    let halves: i64 = input.entities.iter().map(|e| e.cross_halves).sum();
    let open: i64 = input.entities.iter().map(|e| e.open_claims).sum();
    g5.set("cross_entity_halves", halves);
    g5.set("open_claims", open);
    for entity in &input.entities {
        for (instance, code) in &entity.cross_findings {
            let code: &'static str = match code.as_str() {
                "missing_half" => "missing_half",
                "expectation_mismatch" => "expectation_mismatch",
                "unknown_counterpart" => "unknown_counterpart",
                "claims_unattributed" => "claims_unattributed",
                _ => "cross_entity",
            };
            g5.fail(format!("{}/{instance}", entity.slug), code);
        }
    }
    g5.done()
}

fn g4_books(key: &ReviewKey, input: &GateInput) -> GateResult {
    let mut gate = Builder::new("G4", "books_sound");
    let unbalanced: i64 = input.entities.iter().map(|e| e.unbalanced_events).sum();
    let doctor: i64 = input.entities.iter().map(|e| e.doctor_failing).sum();
    let chain: i64 = input.entities.iter().map(|e| e.open_chain_issues).sum();
    gate.set("unbalanced_events", unbalanced);
    gate.set("doctor_failing_findings", doctor);
    gate.set("open_chain_issues", chain);
    gate.set("expected_open_chain_issues", key.totals.open_chain_issues);
    if unbalanced != 0 {
        gate.fail("unbalanced_events", "count_mismatch");
    }
    if doctor != 0 {
        gate.fail("doctor", "doctor_findings");
    }
    if chain != key.totals.open_chain_issues {
        gate.fail("open_chain_issues", "count_mismatch");
    }
    let orphans: i64 = input
        .entities
        .iter()
        .map(|e| e.orphan_escrow_disbursements)
        .sum();
    gate.set("orphan_escrow_disbursements", orphans);
    if orphans != 0 {
        gate.fail("orphan_escrow_disbursements", "orphaned");
    }
    gate.done()
}

fn g6_idempotence(snapshot: &Baseline, before: Option<&Baseline>) -> GateResult {
    let mut gate = Builder::new("G6", "idempotence");
    let Some(before) = before else {
        return gate.skipped();
    };
    let mut changed = 0;
    let names: BTreeSet<&String> = before.counts.keys().chain(snapshot.counts.keys()).collect();
    for name in names {
        if before.counts.get(name) != snapshot.counts.get(name) {
            changed += 1;
            gate.fail(name.clone(), "count_changed");
        }
    }
    let events_changed = before.events != snapshot.events;
    if events_changed {
        gate.fail("events", "month_events_changed");
    }
    if before.month != snapshot.month {
        gate.fail("month", "baseline_month_mismatch");
    }
    gate.count("changed_counts", changed);
    gate.count("changed_month_events", usize::from(events_changed));
    gate.done()
}

fn g8_append_only(input: &GateInput, snapshot: &Baseline, before: Option<&Baseline>) -> GateResult {
    let mut gate = Builder::new("G8", "append_only");
    let Some(before) = before else {
        return gate.skipped();
    };
    let changed = before
        .events
        .iter()
        .filter(|(id, digest)| snapshot.events.get(*id) != Some(*digest))
        .count();
    let added = snapshot
        .events
        .keys()
        .filter(|id| !before.events.contains_key(*id))
        .count();
    let mut rewritten = 0;
    for (slug, (len, digest)) in &before.commits {
        let ok = input.entities.iter().any(|e| {
            &e.slug == slug
                && e.commits.len() >= *len
                && commits_digest(&e.commits[..*len]) == *digest
        });
        if !ok {
            rewritten += 1;
        }
    }
    if changed > 0 {
        gate.fail("events", "month_events_changed");
    }
    if rewritten > 0 {
        gate.fail("commits", "commit_log_rewritten");
    }
    if before.month != snapshot.month {
        gate.fail("month", "baseline_month_mismatch");
    }
    let open = |b: &Baseline| b.counts.get("open_partial_groups").copied().unwrap_or(0);
    gate.count("changed_month_events", changed);
    gate.count("added_month_events", added);
    gate.count("rewritten_commit_logs", rewritten);
    gate.set("groups_completed", (open(before) - open(snapshot)).max(0));
    gate.set("groups_still_open", open(snapshot));
    gate.done()
}

/// Evaluate every gate. Pure: no I/O, no clock.
pub fn evaluate(
    key: &ReviewKey,
    input: &GateInput,
    after_reimport: Option<&Baseline>,
    after_next_month: Option<&Baseline>,
) -> GateReport {
    let index = Index::new(input);
    let lookup = KeyLookup::new(key);
    let placements: Vec<(&KeyGroup, Placement)> = key
        .groups
        .iter()
        .map(|g| (g, place_group(&index, g)))
        .collect();
    let g0 = g0_correspondence(key, input, &index, &lookup, &placements);
    let g1 = g1_imported(key, input);
    let (g2, g3) = g2_g3(key, input, &index, &lookup, &placements);
    let g4 = g4_books(key, input);
    let g5 = g5_cross_entity(input);
    let snapshot = baseline(key, input);
    let g6 = g6_idempotence(&snapshot, after_reimport);
    let mut g7 = Builder::new("G7", "reversals");
    let reversals: i64 = input.entities.iter().map(|e| e.reversals).sum();
    let not_superseded: i64 = input
        .entities
        .iter()
        .map(|e| e.reversals_not_superseded)
        .sum();
    g7.set("reversals", reversals);
    g7.set("reversals_not_superseded", not_superseded);
    if not_superseded != 0 {
        g7.fail("reversals", "not_superseded");
    }
    let g7 = g7.done();
    let g8 = g8_append_only(input, &snapshot, after_next_month);
    let mut reported = BTreeMap::new();
    for name in ["open_partial_groups", "expected_slots"] {
        reported.insert(
            name.to_string(),
            snapshot.counts.get(name).copied().unwrap_or(0),
        );
    }
    GateReport {
        month: key.month.clone(),
        synthetic: key.synthetic,
        gates: vec![g0, g1, g2, g3, g4, g5, g6, g7, g8],
        reported,
    }
}

// ---------------------------------------------------------------- baseline

/// What G6 and G8 compare against: counts, a digest per event effective in
/// the month, and each entity's commit log length and digest. No amounts or
/// descriptions; event digests are SHA-256 of the lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    pub month: String,
    pub counts: BTreeMap<String, i64>,
    /// "slug/event id" to digest.
    pub events: BTreeMap<String, String>,
    /// slug to (commit count, digest of those commits).
    pub commits: BTreeMap<String, (usize, String)>,
}

fn commits_digest(rows: &[String]) -> String {
    sha_hex(&rows.join("\n"))
}

/// One journal line for [event_digest]: ledger account id, side, amount, currency.
pub type DigestLine = (String, String, i64, String);

/// Digest of one event's effective date and lines, in order.
pub fn event_digest(effective_date: &str, lines: &[DigestLine]) -> String {
    let mut text = effective_date.to_string();
    for (ledger, side, amount, currency) in lines {
        text.push_str(&format!("\n{ledger}|{side}|{amount}|{currency}"));
    }
    sha_hex(&text)
}

/// The baseline for this input. Pure.
pub fn baseline(key: &ReviewKey, input: &GateInput) -> Baseline {
    let month = key.month.as_str();
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    let mut bump = |name: String| *counts.entry(name).or_default() += 1;
    for entity in &input.entities {
        for s in &entity.statements {
            let m = month_of(&s.occurred_date);
            if s.lane != "voided" {
                bump(format!("live_statement_observations.{m}"));
            }
            if m == month {
                bump(format!("lane.{}", s.lane));
            }
        }
        for h in entity.hints.iter().filter(|h| !h.voided) {
            bump(format!("live_hint_rows.{}", month_of(&h.occurred_date)));
        }
    }
    let index = Index::new(input);
    let (mut open, mut slots) = (0, 0);
    for unit in &index.units {
        if !unit.reconciled_all && unit.expected_slots > 0 && !index.month_members(unit).is_empty()
        {
            open += 1;
            slots += i64::from(unit.expected_slots);
        }
    }
    counts.insert("settlement_units".to_string(), count(index.units.len()));
    counts.insert("open_partial_groups".to_string(), open);
    counts.insert("expected_slots".to_string(), slots);
    let mut events = BTreeMap::new();
    let mut commits = BTreeMap::new();
    for entity in &input.entities {
        for (id, digest) in &entity.month_events {
            events.insert(format!("{}/{id}", entity.slug), digest.clone());
        }
        commits.insert(
            entity.slug.clone(),
            (entity.commits.len(), commits_digest(&entity.commits)),
        );
    }
    Baseline {
        month: month.to_string(),
        counts,
        events,
        commits,
    }
}

pub fn baseline_to_json(baseline: &Baseline) -> Value {
    let commits: Map<String, Value> = baseline
        .commits
        .iter()
        .map(|(slug, (len, digest))| (slug.clone(), json!({ "len": len, "digest": digest })))
        .collect();
    json!({
        "schema": BASELINE_SCHEMA,
        "month": baseline.month,
        "counts": baseline.counts,
        "events": baseline.events,
        "commits": commits,
    })
}

pub fn parse_baseline(text: &str) -> Result<Baseline, AppError> {
    let fail = || AppError::new("baseline", "not a ya-review-gate-baseline/1 file");
    let value: Value = serde_json::from_str(text).map_err(|_| fail())?;
    if value.get("schema").and_then(Value::as_str) != Some(BASELINE_SCHEMA) {
        return Err(fail());
    }
    let month = value
        .get("month")
        .and_then(Value::as_str)
        .ok_or_else(fail)?
        .to_string();
    let object = |name: &str| value.get(name).and_then(Value::as_object).ok_or_else(fail);
    let mut counts = BTreeMap::new();
    for (name, n) in object("counts")? {
        counts.insert(name.clone(), n.as_i64().ok_or_else(fail)?);
    }
    let mut events = BTreeMap::new();
    for (id, digest) in object("events")? {
        events.insert(id.clone(), digest.as_str().ok_or_else(fail)?.to_string());
    }
    let mut commits = BTreeMap::new();
    for (slug, row) in object("commits")? {
        let len = row
            .get("len")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(fail)?;
        let digest = row
            .get("digest")
            .and_then(Value::as_str)
            .ok_or_else(fail)?
            .to_string();
        commits.insert(slug.clone(), (len, digest));
    }
    Ok(Baseline {
        month,
        counts,
        events,
        commits,
    })
}

// ---------------------------------------------------------------- views

pub fn to_json(report: &GateReport) -> Value {
    let gates: Vec<Value> = report
        .gates
        .iter()
        .map(|gate| {
            let failures: Vec<Value> = gate
                .failures
                .iter()
                .map(|f| json!({ "subject": f.subject, "class": f.class }))
                .collect();
            json!({
                "id": gate.id,
                "name": gate.name,
                "status": gate.status.code(),
                "counts": gate.counts,
                "failures": failures,
            })
        })
        .collect();
    json!({
        "schema": REPORT_SCHEMA,
        "month": report.month,
        "synthetic": report.synthetic,
        "verdict": report.verdict(),
        "gates": gates,
        "reported": report.reported,
    })
}

/// One line per gate, then one line per failure. Counts, group ids and classes only.
pub fn render_text(report: &GateReport) -> String {
    let mut out = format!(
        "ya review-gate month={} synthetic={}\n",
        report.month, report.synthetic
    );
    for gate in &report.gates {
        let counts: Vec<String> = gate
            .counts
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        out.push_str(&format!(
            "{} {} {} {}\n",
            gate.id,
            gate.name,
            gate.status.code(),
            counts.join(" ")
        ));
        for failure in &gate.failures {
            out.push_str(&format!(
                "  {} {} {}\n",
                gate.id, failure.subject, failure.class
            ));
        }
    }
    let reported: Vec<String> = report
        .reported
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    out.push_str(&format!("reported {}\n", reported.join(" ")));
    out.push_str(&format!("verdict={}\n", report.verdict()));
    out
}

// ---------------------------------------------------------------- I/O

fn group_facts(
    facts: &accounting_kernel::v2::WorklistFacts,
    instances: &HashMap<&str, Option<String>>,
) -> Vec<GroupFact> {
    let instance = |id: &str| instances.get(id).cloned().flatten();
    let mut groups: BTreeMap<String, GroupFact> = BTreeMap::new();
    for row in &facts.reconciled_groups {
        groups.insert(
            row.group_id.clone(),
            GroupFact {
                group_id: row.group_id.clone(),
                recipe_id: row.recipe_id.clone(),
                instance_id: instance(&row.group_id),
                reconciled: true,
                expected_slots: 0,
                members: Vec::new(),
            },
        );
    }
    for link in &facts.reconciled_links {
        if let Some(group) = groups.get_mut(&link.group_id) {
            group.members.push(link.observation_id.clone());
        }
    }
    for row in &facts.draft_participants {
        let group = groups
            .entry(row.group_id.clone())
            .or_insert_with(|| GroupFact {
                group_id: row.group_id.clone(),
                recipe_id: row.recipe_id.clone(),
                instance_id: instance(&row.group_id),
                reconciled: false,
                expected_slots: 0,
                members: Vec::new(),
            });
        if row.expected {
            group.expected_slots += 1;
        }
        if let Some(id) = &row.observation_id {
            group.members.push(id.clone());
        }
    }
    groups.into_values().collect()
}

/// Read every registered entity into a [GateInput]. Runs the doctor without
/// an expected revision, so it never writes a freeze. Writes nothing.
pub fn collect(books: &Books, month: &str) -> Result<GateInput, AppError> {
    if !is_month(month) {
        return Err(AppError::new("month", "month must be YYYY-MM"));
    }
    let hint_ids: Vec<String> = books
        .config()?
        .and_then(|config| config.hint_feed_id)
        .into_iter()
        .collect();
    let mut entities = Vec::new();
    let registry = books.registry()?;
    for entity in registry.list()? {
        let (_, mut kernel) = books.entity_kernel(&entity.slug)?;
        let parts = load_parts(&kernel, &hint_ids, None)?;
        let join = hint_join(&kernel, &hint_ids, HINT_JOIN_WINDOW_DAYS)?;
        // Slice 12: Amazon evidence per card line, in memory only.
        let amazon = if join.split.is_empty() {
            BTreeMap::new()
        } else {
            crate::amazon::line_facts(
                &crate::amazon::books(&kernel, &hint_ids)?,
                &crate::amazon::inputs(&registry, &entity)?,
            )
        };
        let (split_recipe, split_uniform) =
            split_recipe_facts(&kernel, &parts.facts, &join, &amazon)?;
        let gate = review_gate_facts(&kernel, &hint_ids, month)?;
        let instances: HashMap<&str, Option<String>> = gate
            .groups
            .iter()
            .map(|g| (g.group_id.as_str(), g.recipe_instance_id.clone()))
            .collect();
        let groups = group_facts(&parts.facts, &instances);
        let mut lines: BTreeMap<&str, (&str, Vec<DigestLine>)> = BTreeMap::new();
        for line in &gate.month_event_lines {
            lines
                .entry(line.event_id.as_str())
                .or_insert((line.effective_date.as_str(), Vec::new()))
                .1
                .push((
                    line.ledger_account_id.clone(),
                    line.side.clone(),
                    line.amount_minor,
                    line.currency.clone(),
                ));
        }
        let doctor_failing = kernel
            .doctor(None)?
            .findings
            .iter()
            .filter(|f| matches!(f.severity, Severity::Bugcheck | Severity::Import))
            .count();
        let open_chain_issues = kernel.account_issues(None, true)?.len();
        entities.push(EntityFacts {
            slug: entity.slug.clone(),
            hints: gate
                .hint_rows
                .iter()
                .map(|h| HintFact {
                    id: h.id.clone(),
                    row_ref: row_ref(&h.external_id),
                    occurred_date: h.occurred_date.clone(),
                    voided: h.voided,
                })
                .collect(),
            statements: parts
                .report
                .rows
                .iter()
                .map(|r| StatementFact {
                    id: r.id.clone(),
                    occurred_date: r.occurred_date.clone(),
                    lane: r.lane.to_string(),
                })
                .collect(),
            joined: join
                .joined
                .iter()
                .map(|p| {
                    (
                        p.hint_observation_id.clone(),
                        p.statement_observation_id.clone(),
                    )
                })
                .collect(),
            unjoined_hints: join.unjoined_hint_ids.clone(),
            unhinted_statements: join.unhinted_statement_ids.clone(),
            splits: join
                .split
                .iter()
                .map(|s| {
                    (
                        s.hint_observation_ids.clone(),
                        s.statement_observation_id.clone(),
                    )
                })
                .collect(),
            split_recipe,
            split_uniform,
            ties: join
                .ambiguous
                .iter()
                .map(|t| {
                    (
                        t.hint_observation_ids.clone(),
                        t.statement_observation_ids.clone(),
                    )
                })
                .collect(),
            groups,
            doctor_failing: count(doctor_failing),
            unbalanced_events: gate.unbalanced_events,
            open_chain_issues: count(open_chain_issues),
            reversals: gate.reversals,
            reversals_not_superseded: gate.reversals_not_superseded,
            orphan_escrow_disbursements: {
                let (events, _) = crate::mortgage::mortgage_facts(&kernel)?;
                count(crate::mortgage::orphan_disbursements(&events).len())
            },
            month_events: lines
                .into_iter()
                .map(|(id, (date, lines))| (id.to_string(), event_digest(date, &lines)))
                .collect(),
            commits: gate
                .commits
                .iter()
                .map(|(seq, id)| format!("{seq}:{id}"))
                .collect(),
            cross_halves: 0,
            open_claims: 0,
            cross_findings: Vec::new(),
        });
    }
    cross_entity_facts(books, &mut entities)?;
    Ok(GateInput {
        month: month.to_string(),
        entities,
    })
}

/// Fill each entity's cross-entity half counts and findings: its halves
/// against every other entity's (ADR 0013). Ids and codes only.
fn cross_entity_facts(books: &Books, entities: &mut [EntityFacts]) -> Result<(), AppError> {
    use crate::cross_entity::{half_findings, summaries};
    let registry = books.registry()?;
    let listed = registry.list()?;
    let party_of: BTreeMap<String, String> = listed
        .iter()
        .map(|e| (e.entity_id.clone(), e.party_id.clone()))
        .collect();
    let mut by_entity = BTreeMap::new();
    let mut open_claims = BTreeMap::new();
    for entity in &listed {
        let (_, kernel) = books.entity_kernel(&entity.slug)?;
        let facts = accounting_kernel::v2::claim_facts(&kernel)?;
        open_claims.insert(
            entity.slug.clone(),
            facts
                .claims
                .iter()
                .filter(|c| c.remaining_minor > 0)
                .count(),
        );
        by_entity.insert(entity.entity_id.clone(), summaries(&facts, &party_of));
    }
    for entity in &listed {
        let Some(facts) = entities.iter_mut().find(|f| f.slug == entity.slug) else {
            continue;
        };
        let mine = by_entity
            .get(&entity.entity_id)
            .cloned()
            .unwrap_or_default();
        facts.cross_halves = count(mine.len());
        facts.open_claims = count(open_claims.get(&entity.slug).copied().unwrap_or(0));
        facts.cross_findings = half_findings(&entity.entity_id, &mine, &by_entity)
            .into_iter()
            .map(|(instance, code)| (instance, code.to_string()))
            .collect();
    }
    Ok(())
}

/// Slice 11: for each split hint, does the Monarch split agree with the
/// recipe's legs on that statement line? The recipe's legs are the debit
/// lines of the reconciled group that holds the line, else the legs of a
/// mortgage statement linked to it. Amounts are compared here and dropped:
/// the verdict alone goes into the gate input.
///
/// Slice 12: Amazon order evidence on the line outranks the rest, and the
/// second list names the split lines whose legs all share category and
/// entity (uniform).
#[allow(clippy::type_complexity)]
fn split_recipe_facts(
    kernel: &accounting_kernel::v2::Kernel,
    facts: &accounting_kernel::v2::WorklistFacts,
    join: &accounting_kernel::v2::HintJoin,
    amazon: &BTreeMap<String, crate::amazon::LineFact>,
) -> Result<(Vec<(String, SplitRecipe)>, Vec<String>), AppError> {
    if join.split.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let hint_ids: Vec<String> = join
        .split
        .iter()
        .flat_map(|s| s.hint_observation_ids.iter().cloned())
        .collect();
    let leg_facts = hint_leg_facts(kernel, &hint_ids)?;
    let hint_categories: BTreeMap<String, String> = leg_facts
        .iter()
        .map(|fact| (fact.id.clone(), fact.category.clone()))
        .collect();
    let hint_amounts: BTreeMap<String, i64> = leg_facts
        .into_iter()
        .map(|fact| (fact.id, fact.amount_minor))
        .collect();
    let mut uniform = Vec::new();
    let (stored, _) = crate::mortgage::stored(kernel)?;
    let mut evidence: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    for item in &stored {
        let legs = crate::mortgage::evidence_legs(&item.statement, &Default::default());
        for id in &item.observation_ids {
            evidence.insert(id.as_str(), legs.iter().map(|l| l.amount_minor).collect());
        }
    }
    let group_of: BTreeMap<&str, &str> = facts
        .reconciled_links
        .iter()
        .map(|link| (link.observation_id.as_str(), link.group_id.as_str()))
        .collect();
    let mut out = Vec::new();
    for split in &join.split {
        let statement = split.statement_observation_id.as_str();
        let monarch: Vec<i64> = split
            .hint_observation_ids
            .iter()
            .filter_map(|id| hint_amounts.get(id).copied())
            .collect();
        let complete = monarch.len() == split.hint_observation_ids.len();
        if let Some((items, legs, one_leg)) = amazon.get(statement) {
            if *one_leg {
                uniform.push(statement.to_string());
            }
            let monarch: Vec<i64> = monarch.iter().map(|a| a.abs()).collect();
            let verdict = if complete && crate::amazon::monarch_agrees(&monarch, items, legs) {
                SplitRecipe::Agrees
            } else {
                SplitRecipe::Mismatch
            };
            out.push((statement.to_string(), verdict));
            continue;
        }
        let categories: BTreeSet<&str> = split
            .hint_observation_ids
            .iter()
            .filter_map(|id| hint_categories.get(id).map(String::as_str))
            .collect();
        if complete && categories.len() == 1 && categories.iter().all(|c| !c.trim().is_empty()) {
            uniform.push(statement.to_string());
        }
        let recipe: Option<Vec<i64>> = match group_of.get(statement) {
            Some(group) => {
                let command = review_command_facts(kernel, &[statement.to_string()], &[])?;
                Some(
                    command
                        .events
                        .iter()
                        .filter(|e| {
                            !e.superseded
                                && !e.is_reversal
                                && e.group_ids.iter().any(|g| g == group)
                        })
                        .flat_map(|e| e.lines.iter())
                        .filter(|line| line.side == "debit")
                        .map(|line| line.amount_minor)
                        .collect(),
                )
            }
            None => evidence.get(statement).cloned(),
        };
        let verdict = match recipe {
            None => SplitRecipe::NoRecipe,
            Some(legs)
                if monarch.len() == split.hint_observation_ids.len()
                    && crate::mortgage::split_agrees(&monarch, &legs) =>
            {
                SplitRecipe::Agrees
            }
            Some(_) => SplitRecipe::Mismatch,
        };
        out.push((statement.to_string(), verdict));
    }
    Ok((out, uniform))
}

#[cfg(test)]
mod tests {
    use super::*;

    const R1: &str = "0000000000000001";
    const R2: &str = "0000000000000002";
    const R3: &str = "0000000000000003";
    const R4: &str = "0000000000000004";

    fn key(groups: Value, ungrouped: Value, rows: Value) -> ReviewKey {
        let n = |v: &Value| v.as_array().map(Vec::len).unwrap_or(0);
        let grouped: usize = groups
            .as_array()
            .unwrap()
            .iter()
            .map(|g| n(&g["rows"]))
            .sum();
        let flagged = rows
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| !r["expected_unmatched"].is_null())
            .count();
        let text = json!({
            "_synthetic": true,
            "schema": KEY_SCHEMA,
            "month": "2025-10",
            "totals": {
                "monarch_rows": 2, "grouped_rows": grouped, "ungrouped_rows": n(&ungrouped),
                "groups": n(&groups), "expected_unmatched_rows": flagged, "statement_lines": 2
            },
            "groups": groups,
            "rows": rows,
            "ungrouped": ungrouped,
        })
        .to_string();
        parse_key(&text).expect("key")
    }

    fn transfer_key() -> ReviewKey {
        key(
            json!([{ "id": "g01", "recipe": "transfer", "division": "acme-corp",
                     "rows": [R1, R2], "deferred": false, "partial": null, "ambiguous_ok": false }]),
            json!([]),
            json!([]),
        )
    }

    fn hint(id: &str, reference: &str, date: &str) -> HintFact {
        HintFact {
            id: id.into(),
            row_ref: reference.into(),
            occurred_date: date.into(),
            voided: false,
        }
    }

    fn line(id: &str, date: &str, lane: &str) -> StatementFact {
        StatementFact {
            id: id.into(),
            occurred_date: date.into(),
            lane: lane.into(),
        }
    }

    fn group(id: &str, recipe: &str, reconciled: bool, slots: u32, members: &[&str]) -> GroupFact {
        GroupFact {
            group_id: id.into(),
            recipe_id: recipe.into(),
            instance_id: None,
            reconciled,
            expected_slots: slots,
            members: members.iter().map(|m| m.to_string()).collect(),
        }
    }

    /// One committed October transfer whose two lines each join a hint row.
    fn passing_input() -> GateInput {
        GateInput {
            month: "2025-10".into(),
            entities: vec![EntityFacts {
                slug: "acme-corp".into(),
                hints: vec![hint("h1", R1, "2025-10-03"), hint("h2", R2, "2025-10-03")],
                statements: vec![
                    line("s1", "2025-10-03", "reconciled"),
                    line("s2", "2025-10-04", "reconciled"),
                ],
                joined: vec![("h1".into(), "s1".into()), ("h2".into(), "s2".into())],
                groups: vec![group("x1", "transfer", true, 0, &["s1", "s2"])],
                month_events: BTreeMap::from([("e1".to_string(), "d1".to_string())]),
                commits: vec!["1:c1".into(), "2:c2".into()],
                ..EntityFacts::default()
            }],
        }
    }

    #[test]
    fn row_ref_is_sixteen_hex_of_the_schema_nul_and_id() {
        let reference = row_ref("synthetic-row-1");
        assert!(is_ref(&reference));
        let mut text = b"ya-review-key/1\0".to_vec();
        text.extend_from_slice(b"synthetic-row-1");
        assert_eq!(reference, hex(&Sha256::digest(&text)[..8]));
    }

    #[test]
    fn parse_key_reads_the_committed_synthetic_key() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../fixtures/review/aligned/key.json"
        );
        let parsed = parse_key(&std::fs::read_to_string(path).unwrap()).expect("key");
        assert!(parsed.synthetic);
        assert_eq!(parsed.groups.len(), 8);
        assert_eq!(parsed.expected_unmatched.len(), 3);
        // g08 declares a split; the groups written before splits have none.
        assert_eq!(parsed.groups[7].splits.len(), 1);
        assert_eq!(parsed.groups[7].splits[0].len(), 3);
        assert!(parsed.groups[..7].iter().all(|g| g.splits.is_empty()));
        assert_eq!(
            parsed.groups[0].partial,
            Some(KeyPartial {
                direction: PartialDirection::Prior,
                slots: 1
            })
        );
        assert!(parsed.groups[6].deferred);
    }

    #[test]
    fn parse_key_refuses_bad_keys_without_echoing_values() {
        let good = transfer_key();
        assert_eq!(good.groups[0].rows.len(), 2);
        let base = || {
            json!({ "schema": KEY_SCHEMA, "month": "2025-10",
            "totals": { "monarch_rows": 0, "grouped_rows": 0, "ungrouped_rows": 0, "groups": 0,
                        "expected_unmatched_rows": 0, "statement_lines": 0 },
            "groups": [], "rows": [], "ungrouped": [] })
        };
        let mut wrong = base();
        wrong["schema"] = json!("ya-review-key/2");
        assert_eq!(
            parse_key(&wrong.to_string()).unwrap_err().message,
            "schema must be ya-review-key/1"
        );
        let mut wrong = base();
        wrong["month"] = json!("2025-13");
        assert!(parse_key(&wrong.to_string()).is_err());
        let mut wrong = base();
        wrong["ungrouped"] = json!([{ "ref": "Acme Corp", "expect": "unassigned" }]);
        wrong["totals"]["ungrouped_rows"] = json!(1);
        let err = parse_key(&wrong.to_string()).unwrap_err();
        assert!(!err.message.contains("Acme"));
        let mut wrong = base();
        wrong["totals"]["groups"] = json!(3);
        assert!(parse_key(&wrong.to_string()).is_err());
        let mut wrong = base();
        wrong["rows"] = json!([{ "ref": R1, "expected_unmatched": "lost" }]);
        assert!(parse_key(&wrong.to_string()).is_err());
        assert!(parse_key("not json").is_err());
        assert!(parse_key(&base().to_string()).is_ok());
    }

    #[test]
    fn a_committed_matching_group_passes_every_gate_with_baselines() {
        let key = transfer_key();
        let input = passing_input();
        let snapshot = baseline(&key, &input);
        let report = evaluate(&key, &input, Some(&snapshot), Some(&snapshot));
        assert_eq!(report.verdict(), "pass", "{}", render_text(&report));
        assert_eq!(report.exit_code(), 0);
        assert_eq!(report.gate("G2").count("satisfied.transfer"), 1);
        let without = evaluate(&key, &input, None, None);
        assert_eq!(without.verdict(), "incomplete");
        assert_eq!(without.exit_code(), 2);
    }

    #[test]
    fn an_uncommitted_group_fails_g2_and_g3() {
        let key = transfer_key();
        let mut input = passing_input();
        input.entities[0].groups[0].reconciled = false;
        for s in &mut input.entities[0].statements {
            s.lane = "interpreted".into();
        }
        let report = evaluate(&key, &input, None, None);
        assert!(report.gate("G2").fails("g01", "not_committed"));
        assert!(report.gate("G3").fails("interpreted", "not_committed"));
        assert_eq!(report.exit_code(), 1);
    }

    #[test]
    fn wrong_recipe_division_split_and_merge_are_classed() {
        let key = transfer_key();
        let mut input = passing_input();
        input.entities[0].groups[0].recipe_id = "card_payoff".into();
        assert!(evaluate(&key, &input, None, None)
            .gate("G2")
            .fails("g01", "wrong_recipe"));

        let mut input = passing_input();
        input.entities[0].slug = "other".into();
        assert!(evaluate(&key, &input, None, None)
            .gate("G2")
            .fails("g01", "wrong_division"));

        let mut input = passing_input();
        input.entities[0].groups = vec![
            group("x1", "transfer", true, 0, &["s1"]),
            group("x2", "transfer", true, 0, &["s2"]),
        ];
        let report = evaluate(&key, &input, None, None);
        assert!(report.gate("G0").fails("g01", "correspondence_split"));
        assert!(report.gate("G2").fails("g01", "correspondence"));
        assert!(report.gate("G2").fails("-", "committed_without_key_group"));

        let mut input = passing_input();
        input.entities[0]
            .statements
            .push(line("s3", "2025-10-05", "reconciled"));
        input.entities[0].unhinted_statements.push("s3".into());
        input.entities[0].groups[0].members.push("s3".into());
        let report = evaluate(&key, &input, None, None);
        assert!(report.gate("G0").fails("g01", "correspondence_merged"));
        assert!(report.gate("G0").fails("-", "unmatched_statement"));
        assert!(report.gate("G1").fails("statement_lines", "count_mismatch"));
    }

    #[test]
    fn ties_pass_only_when_the_key_accepts_them() {
        let tie_key = |ok: bool| {
            key(
                json!([{ "id": "g03", "recipe": "transfer", "division": "acme-corp",
                         "rows": [R1, R2], "ambiguous_ok": ok }]),
                json!([]),
                json!([]),
            )
        };
        let mut input = passing_input();
        input.entities[0].joined.clear();
        input.entities[0].ties = vec![(
            vec!["h1".into(), "h2".into()],
            vec!["s1".into(), "s2".into()],
        )];
        let accepted = evaluate(&tie_key(true), &input, None, None);
        assert_eq!(accepted.gate("G0").status, Status::Pass);
        assert_eq!(accepted.gate("G0").count("ambiguous_ok"), 1);
        assert_eq!(accepted.gate("G2").status, Status::Pass);
        let refused = evaluate(&tie_key(false), &input, None, None);
        assert!(refused.gate("G0").fails("g03", "ambiguous"));
        assert!(refused.gate("G2").fails("g03", "correspondence"));
    }

    #[test]
    fn partial_paycheck_deferred_and_expected_rows() {
        // g01 is a partial with one Expected slot, g02 a paycheck instance with
        // an open expected-slot group, g03 deferred and identified, an
        // ungrouped row left unassigned, a pending row unmatched.
        let key = key(
            json!([
                { "id": "g01", "recipe": "transfer", "division": "acme-corp", "rows": [R1],
                  "partial": { "direction": "later", "slots": 1 } },
                { "id": "g02", "recipe": "paycheck", "division": "acme-corp", "rows": [R2] },
                { "id": "g03", "recipe": "reimbursement", "division": "acme-corp", "rows": [R3],
                  "deferred": true }
            ]),
            json!([{ "ref": R4, "expect": "unassigned" }]),
            json!([{ "ref": "00000000000000ff", "expected_unmatched": "pending" }]),
        );
        let mut paycheck_open = group("p2", "paycheck", false, 1, &[]);
        paycheck_open.instance_id = Some("i1".into());
        let mut paycheck_done = group("p1", "paycheck", true, 0, &["s2"]);
        paycheck_done.instance_id = Some("i1".into());
        let input = GateInput {
            month: "2025-10".into(),
            entities: vec![EntityFacts {
                slug: "acme-corp".into(),
                hints: vec![
                    hint("h1", R1, "2025-10-30"),
                    hint("h2", R2, "2025-10-15"),
                    hint("h3", R3, "2025-10-18"),
                    hint("h4", R4, "2025-10-21"),
                    hint("h5", "00000000000000ff", "2025-10-22"),
                ],
                statements: vec![
                    line("s1", "2025-10-30", "interpreted"),
                    line("s2", "2025-10-15", "reconciled"),
                    line("s3", "2025-10-18", "interpreted"),
                    line("s4", "2025-10-21", "unassigned"),
                ],
                joined: vec![
                    ("h1".into(), "s1".into()),
                    ("h2".into(), "s2".into()),
                    ("h3".into(), "s3".into()),
                    ("h4".into(), "s4".into()),
                ],
                unjoined_hints: vec!["h5".into()],
                groups: vec![
                    group("t1", "transfer", false, 1, &["s1"]),
                    paycheck_done,
                    paycheck_open,
                    group("r1", "reimbursement", false, 0, &["s3"]),
                ],
                ..EntityFacts::default()
            }],
        };
        let mut key = key;
        key.totals.monarch_rows = 5;
        key.totals.statement_lines = 4;
        let report = evaluate(&key, &input, None, None);
        for id in ["G0", "G1", "G2", "G3", "G4", "G5", "G7"] {
            assert_eq!(
                report.gate(id).status,
                Status::Pass,
                "{id}: {}",
                render_text(&report)
            );
        }
        assert_eq!(report.gate("G0").count("expected_unmatched"), 1);
        assert_eq!(report.gate("G3").count("deferred_identified"), 1);
        // The partial transfer and the paycheck's expected-slot group.
        assert_eq!(report.reported["open_partial_groups"], 2);

        let mut wrong = key.clone();
        wrong.groups[0].partial = Some(KeyPartial {
            direction: PartialDirection::Later,
            slots: 2,
        });
        assert!(evaluate(&wrong, &input, None, None)
            .gate("G2")
            .fails("g01", "partial_slots_mismatch"));

        let mut extra = input.clone();
        extra.entities[0]
            .statements
            .push(line("s9", "2025-10-25", "suggested"));
        extra.entities[0].unhinted_statements.push("s9".into());
        assert!(evaluate(&key, &extra, None, None)
            .gate("G3")
            .fails("unassigned", "count_mismatch"));
    }

    #[test]
    fn a_reimbursement_key_group_is_satisfied_by_a_cross_entity_half() {
        assert!(recipe_satisfies("reimbursement", "cross_entity_settlement"));
        assert!(recipe_satisfies("reimbursement", "cross_entity_charge"));
        assert!(recipe_satisfies("transfer", "transfer"));
        assert!(!recipe_satisfies("transfer", "cross_entity_settlement"));
        assert!(!recipe_satisfies("reimbursement", "card_purchase"));
    }

    #[test]
    fn a_cross_entity_half_without_its_counterpart_fails_g2_and_g5() {
        let key = transfer_key();
        let mut input = passing_input();
        input.entities[0].groups[0].instance_id = Some("i1".into());
        input.entities[0].cross_halves = 1;
        input.entities[0].open_claims = 1;
        let report = evaluate(&key, &input, None, None);
        assert!(!report.gate("G5").fails("acme-corp/i1", "missing_half"));
        assert_eq!(report.gate("G5").count("cross_entity_halves"), 1);
        assert_eq!(report.gate("G5").count("open_claims"), 1);
        input.entities[0].cross_findings = vec![
            ("i1".into(), "missing_half".into()),
            ("i2".into(), "expectation_mismatch".into()),
        ];
        let report = evaluate(&key, &input, None, None);
        assert!(report.gate("G2").fails("g01", "counterpart_half_missing"));
        let g5 = report.gate("G5");
        assert!(g5.fails("acme-corp/i1", "missing_half"));
        assert!(g5.fails("acme-corp/i2", "expectation_mismatch"));
        assert_eq!(report.exit_code(), 1);
    }

    #[test]
    fn books_and_reversal_counts_fail_g4_and_g7() {
        let key = transfer_key();
        let mut input = passing_input();
        input.entities[0].unbalanced_events = 1;
        input.entities[0].doctor_failing = 2;
        input.entities[0].open_chain_issues = 1;
        input.entities[0].reversals = 2;
        input.entities[0].reversals_not_superseded = 1;
        let report = evaluate(&key, &input, None, None);
        let g4 = report.gate("G4");
        assert!(g4.fails("unbalanced_events", "count_mismatch"));
        assert!(g4.fails("doctor", "doctor_findings"));
        assert!(g4.fails("open_chain_issues", "count_mismatch"));
        assert!(report.gate("G7").fails("reversals", "not_superseded"));
        assert_eq!(report.gate("G7").count("reversals"), 2);
    }

    #[test]
    fn g8_catches_changed_events_and_rewritten_commits() {
        let key = transfer_key();
        let before = baseline(&key, &passing_input());
        let mut grown = passing_input();
        grown.entities[0].commits.push("3:c3".into());
        grown.entities[0]
            .month_events
            .insert("e2".into(), "d2".into());
        let report = evaluate(&key, &grown, None, Some(&before));
        assert_eq!(report.gate("G8").status, Status::Pass);
        assert_eq!(report.gate("G8").count("added_month_events"), 1);

        let mut changed = passing_input();
        changed.entities[0]
            .month_events
            .insert("e1".into(), "other".into());
        changed.entities[0].commits[0] = "1:cx".into();
        let g8 = evaluate(&key, &changed, None, Some(&before))
            .gate("G8")
            .clone();
        assert!(g8.fails("events", "month_events_changed"));
        assert!(g8.fails("commits", "commit_log_rewritten"));

        let round = parse_baseline(&baseline_to_json(&before).to_string()).expect("baseline");
        assert_eq!(round, before);
        assert!(parse_baseline("{}").is_err());
    }

    #[test]
    fn views_print_group_ids_and_classes_only() {
        let key = transfer_key();
        let mut input = passing_input();
        input.entities[0].groups.clear();
        let report = evaluate(&key, &input, None, None);
        let text = render_text(&report);
        assert!(text.contains("  G2 g01 not_committed\n"));
        assert!(text.ends_with("verdict=fail\n"));
        let json = to_json(&report).to_string();
        for leak in [R1, R2, "h1", "s1", "x1", "acme-corp"] {
            assert!(!text.contains(leak), "{leak}");
            assert!(!json.contains(leak), "{leak}");
        }
    }

    fn split_key(declare: bool) -> ReviewKey {
        let mut group = json!({ "id": "g02", "recipe": "card_purchase", "division": "acme-corp",
                                "rows": [R1, R2, R3] });
        if declare {
            group["splits"] = json!([[R3, R1, R2]]);
        }
        key(json!([group]), json!([]), json!([]))
    }

    fn split_input(split: bool) -> GateInput {
        let hints = vec![
            hint("h1", R1, "2025-10-10"),
            hint("h2", R2, "2025-10-10"),
            hint("h3", R3, "2025-10-10"),
        ];
        GateInput {
            month: "2025-10".into(),
            entities: vec![EntityFacts {
                slug: "acme-corp".into(),
                hints,
                statements: vec![line("s1", "2025-10-11", "reconciled")],
                splits: if split {
                    vec![(vec!["h1".into(), "h2".into(), "h3".into()], "s1".into())]
                } else {
                    Vec::new()
                },
                unjoined_hints: if split {
                    Vec::new()
                } else {
                    vec!["h1".into(), "h2".into(), "h3".into()]
                },
                unhinted_statements: if split { Vec::new() } else { vec!["s1".into()] },
                groups: vec![group("x1", "card_purchase", true, 0, &["s1"])],
                ..EntityFacts::default()
            }],
        }
    }

    #[test]
    fn old_keys_parse_with_no_splits_and_bad_splits_are_refused() {
        assert!(transfer_key().groups[0].splits.is_empty());
        assert_eq!(
            split_key(true).groups[0].splits,
            vec![vec![R1.to_string(), R2.to_string(), R3.to_string()]]
        );
        let parse = |splits: Value| {
            let text = json!({
                "schema": KEY_SCHEMA, "month": "2025-10",
                "totals": { "monarch_rows": 3, "grouped_rows": 3, "ungrouped_rows": 0, "groups": 1,
                            "expected_unmatched_rows": 0, "statement_lines": 1 },
                "groups": [{ "id": "g02", "recipe": "card_purchase", "division": "acme-corp",
                             "rows": [R1, R2, R3], "splits": splits }],
                "rows": [], "ungrouped": [],
            })
            .to_string();
            parse_key(&text)
        };
        assert!(parse(Value::Null).is_ok());
        assert!(parse(json!([[R1, R2]])).is_ok());
        for bad in [
            json!([[R1]]),
            json!([[R1, R4]]),
            json!([[R1, R2], [R2, R3]]),
            json!("x"),
        ] {
            assert_eq!(parse(bad).unwrap_err().code, "key");
        }
    }

    #[test]
    fn split_failures_compares_declared_and_found_splits() {
        let refs = |r: &[&str]| r.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(split_failures(
            &[("g02", refs(&[R1, R2]))],
            &[(Some("g02"), refs(&[R1, R2]), true)]
        )
        .is_empty());
        assert_eq!(
            split_failures(&[], &[(Some("g02"), refs(&[R1, R2]), true)]),
            vec![("g02", "undeclared_split")]
        );
        assert_eq!(
            split_failures(
                &[("g02", refs(&[R1, R2]))],
                &[(None, refs(&[R1, R3]), true)]
            ),
            vec![("-", "undeclared_split"), ("g02", "split_mismatch")]
        );
        // A uniform split (every leg shares category and entity) may go
        // undeclared; declared, it still matches.
        assert!(split_failures(&[], &[(Some("g02"), refs(&[R1, R2]), false)]).is_empty());
        assert!(split_failures(
            &[("g02", refs(&[R1, R2]))],
            &[(Some("g02"), refs(&[R1, R2]), false)]
        )
        .is_empty());
    }

    #[test]
    fn g0_lets_a_uniform_split_go_undeclared() {
        // Undeclared and not uniform: undeclared_split.
        let report = evaluate(&split_key(false), &split_input(true), None, None);
        assert!(report
            .gate("G0")
            .failures
            .iter()
            .any(|f| f.class == "undeclared_split"));
        // Every leg shares category and entity: no failure, counted.
        let mut input = split_input(true);
        input.entities[0].split_uniform = vec!["s1".into()];
        let report = evaluate(&split_key(false), &input, None, None);
        let g0 = report.gate("G0");
        assert!(
            g0.failures.iter().all(|f| f.class != "undeclared_split"),
            "{:?}",
            g0.failures
        );
        assert_eq!(g0.count("split_uniform"), 1);
        // Declared anyway, it still matches.
        let report = evaluate(&split_key(true), &input, None, None);
        assert_eq!(report.gate("G0").count("split_mismatch"), 0);
    }

    #[test]
    fn g0_counts_a_split_as_one_matched_line() {
        let report = evaluate(&split_key(true), &split_input(true), None, None);
        let g0 = report.gate("G0");
        assert_eq!(g0.status, Status::Pass, "{:?}", g0.failures);
        assert_eq!(g0.count("matched"), 1);
        assert_eq!(g0.count("split_lines"), 1);
        assert_eq!(g0.count("split_rows"), 3);
        assert_eq!(g0.count("unmatched_monarch"), 0);
        assert_eq!(g0.count("unmatched_statement"), 0);
        assert_eq!(
            report.gate("G2").status,
            Status::Pass,
            "{:?}",
            report.gate("G2").failures
        );
        assert_eq!(report.gate("G1").count("split_rows"), 3);
        // The same books against a key that does not declare the split.
        let undeclared = evaluate(&split_key(false), &split_input(true), None, None);
        assert!(undeclared.gate("G0").fails("g02", "undeclared_split"));
        // A declared split the books did not find: three unmatched rows, one line.
        let missing = evaluate(&split_key(true), &split_input(false), None, None);
        let g0 = missing.gate("G0");
        assert!(g0.fails("g02", "split_mismatch"));
        assert_eq!(g0.count("unmatched_monarch"), 3);
        assert_eq!(g0.count("unmatched_statement"), 1);
        assert_eq!(g0.count("split_mismatch"), 1);
    }

    #[test]
    fn g0_reports_whether_each_split_confirms_the_recipe_legs() {
        let with = |verdict: SplitRecipe| {
            let mut input = split_input(true);
            input.entities[0].split_recipe = vec![("s1".into(), verdict)];
            evaluate(&split_key(true), &input, None, None)
        };
        let agrees = with(SplitRecipe::Agrees);
        let g0 = agrees.gate("G0");
        assert_eq!(g0.status, Status::Pass, "{:?}", g0.failures);
        assert_eq!(g0.count("split_recipe_agree"), 1);
        assert_eq!(g0.count("split_recipe_mismatch"), 0);
        let differs = with(SplitRecipe::Mismatch);
        assert!(differs.gate("G0").fails("g02", "split_recipe_mismatch"));
        assert_eq!(differs.gate("G0").count("split_recipe_mismatch"), 1);
        // No recipe legs yet (not committed, no statement): counted, not failed.
        let none = with(SplitRecipe::NoRecipe);
        assert_eq!(none.gate("G0").status, Status::Pass);
        assert_eq!(none.gate("G0").count("split_recipe_none"), 1);
        // Facts collected before slice 11 carry no verdicts: still none.
        let old = evaluate(&split_key(true), &split_input(true), None, None);
        assert_eq!(old.gate("G0").count("split_recipe_none"), 1);
    }
}
