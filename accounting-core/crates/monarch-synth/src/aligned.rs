//! September–November aligned pair: one invented ledger as a Monarch CSV,
//! statement JSON, a counts-only review key, and two paystubs.
//!
//! The default October fixture is a different generator. This mode does not
//! read it and does not change its bytes.

use std::path::PathBuf;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{assert_no_long_digit_run, write_record, COLUMNS, MARKER, OWNER, REVIEWED_BY};

const KEY_SCHEMA: &str = "ya-review-key/1";

pub fn default_aligned_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/review/aligned")
}

/// First 16 hex characters of SHA-256(`ya-review-key/1`, NUL, Monarch id).
pub fn row_ref(monarch_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(KEY_SCHEMA.as_bytes());
    hasher.update([0u8]);
    hasher.update(monarch_id.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Relative path and file bytes, in a stable order.
pub fn aligned_files() -> Vec<(String, String)> {
    let ledger = ledger();
    let files = vec![
        ("monarch.csv".to_string(), monarch_csv(&ledger)),
        (
            "statements/september.json".to_string(),
            statement_json(&ledger, "2025-09"),
        ),
        (
            "statements/october.json".to_string(),
            statement_json(&ledger, "2025-10"),
        ),
        (
            "statements/november.json".to_string(),
            statement_json(&ledger, "2025-11"),
        ),
        ("key.json".to_string(), key_json(&ledger)),
        ("paystubs/mapped.txt".to_string(), mapped_paystub()),
        ("paystubs/unmapped.txt".to_string(), unmapped_paystub()),
        ("README.md".to_string(), readme()),
    ];
    for (name, body) in &files {
        assert_no_long_digit_run(name, body);
    }
    files
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Account {
    Checking,
    Card,
    Savings,
    Payroll,
}

struct Event {
    id: String,
    date: &'static str,
    merchant: &'static str,
    category: &'static str,
    account: Account,
    /// Signed minor units. Negative is an outflow.
    amount_minor: i64,
    tags: &'static str,
    pending: bool,
    monarch: bool,
    statement: bool,
    /// October key group, when this row is a member.
    group: Option<&'static str>,
    unmatched: Option<&'static str>,
}

fn ledger() -> Vec<Event> {
    let rows = [
        row(
            "m-sep-books",
            "2025-09-20",
            "Quill Books (fictional)",
            "Shopping",
            Account::Card,
            -1_850,
            "e-household",
            false,
            true,
            true,
            None,
            None,
        ),
        row(
            "m-sep-payoff",
            "2025-09-30",
            "Card Payoff (fictional)",
            "Credit Card Payment",
            Account::Checking,
            -45_000,
            "e-household",
            false,
            true,
            true,
            Some("g01"),
            None,
        ),
        row(
            "m-sep-outside",
            "2025-09-02",
            "Moss Depot (fictional)",
            "Shopping",
            Account::Checking,
            -800,
            "e-household",
            false,
            true,
            false,
            None,
            Some("outside_period"),
        ),
        row(
            "s-sep-only",
            "2025-09-15",
            "Fern Market (fictional)",
            "Groceries",
            Account::Checking,
            -2_000,
            "",
            false,
            false,
            true,
            None,
            None,
        ),
        row(
            "m-oct-payoff",
            "2025-10-02",
            "Card Payoff (fictional)",
            "Credit Card Payment",
            Account::Card,
            45_000,
            "e-household",
            false,
            true,
            true,
            Some("g01"),
            None,
        ),
        row(
            "m-oct-grocer",
            "2025-10-04",
            "Moth Market (fictional)",
            "Groceries",
            Account::Card,
            -6_418,
            "e-household",
            false,
            true,
            true,
            Some("g02"),
            None,
        ),
        row(
            "m-oct-cafe-a",
            "2025-10-06",
            "Fern Cafe (fictional)",
            "Coffee Shops",
            Account::Card,
            -475,
            "e-household",
            false,
            true,
            true,
            Some("g03"),
            None,
        ),
        row(
            "m-oct-cafe-b",
            "2025-10-06",
            "Fern Cafe (fictional)",
            "Coffee Shops",
            Account::Card,
            -475,
            "e-household",
            false,
            true,
            true,
            Some("g03"),
            None,
        ),
        row(
            "m-oct-shop-a",
            "2025-10-08",
            "Copper Supply (fictional)",
            "Shopping",
            Account::Card,
            -1_200,
            "e-household",
            false,
            true,
            true,
            Some("g04"),
            None,
        ),
        row(
            "m-oct-shop-b",
            "2025-10-08",
            "Pewter Electronics (fictional)",
            "Electronics",
            Account::Card,
            -1_200,
            "e-household",
            false,
            true,
            true,
            Some("g04"),
            None,
        ),
        row(
            "m-oct-refund",
            "2025-10-12",
            "Quill Books (fictional)",
            "Shopping",
            Account::Card,
            1_850,
            "e-household",
            false,
            true,
            true,
            Some("g05"),
            None,
        ),
        row(
            "m-oct-transfer",
            "2025-10-28",
            "Savings Transfer (fictional)",
            "Transfer",
            Account::Checking,
            -10_000,
            "e-household",
            false,
            true,
            true,
            Some("g06"),
            None,
        ),
        row(
            "m-oct-pending",
            "2025-10-15",
            "Lantern Diner (fictional)",
            "Restaurants",
            Account::Card,
            -940,
            "e-household",
            true,
            true,
            false,
            None,
            Some("pending"),
        ),
        row(
            "m-oct-reimburse",
            "2025-10-18",
            "Nettle Workshop (fictional)",
            "Shopping",
            Account::Card,
            -2_200,
            "e-acme",
            false,
            true,
            true,
            Some("g07"),
            None,
        ),
        row(
            "m-oct-ungrouped",
            "2025-10-21",
            "Aster Press (fictional)",
            "Charity",
            Account::Checking,
            -600,
            "e-household",
            false,
            true,
            true,
            None,
            None,
        ),
        row(
            "m-oct-payroll",
            "2025-10-15",
            "Acme Corp Payroll",
            "Paychecks",
            Account::Payroll,
            100_000,
            "e-household",
            false,
            true,
            false,
            None,
            Some("no_statement"),
        ),
        // g08: Monarch split one card line into three category rows (split hint).
        row(
            "m-oct-split-a",
            "2025-10-24",
            "Tansy Outfitters (fictional)",
            "Clothing",
            Account::Card,
            -4_731,
            "e-household",
            false,
            true,
            false,
            Some("g08"),
            None,
        ),
        row(
            "m-oct-split-b",
            "2025-10-24",
            "Tansy Outfitters (fictional)",
            "Gifts",
            Account::Card,
            -2_919,
            "e-household",
            false,
            true,
            false,
            Some("g08"),
            None,
        ),
        row(
            "m-oct-split-c",
            "2025-10-24",
            "Tansy Outfitters (fictional)",
            "Home Improvement",
            Account::Card,
            -1_350,
            "e-household",
            false,
            true,
            false,
            Some("g08"),
            None,
        ),
        row(
            "s-oct-split",
            "2025-10-24",
            "Tansy Outfitters (fictional)",
            "Shopping",
            Account::Card,
            -9_000,
            "",
            false,
            false,
            true,
            None,
            None,
        ),
        row(
            "m-nov-transfer",
            "2025-11-02",
            "Savings Transfer (fictional)",
            "Transfer",
            Account::Savings,
            10_000,
            "e-household",
            false,
            true,
            true,
            Some("g06"),
            None,
        ),
        row(
            "s-nov-only",
            "2025-11-03",
            "Moss Depot (fictional)",
            "Shopping",
            Account::Checking,
            -500,
            "",
            false,
            false,
            true,
            None,
            None,
        ),
    ];
    let mut events: Vec<Event> = rows.into_iter().map(Event::from).collect();
    for event in &mut events {
        event.id = safe_id(&event.id);
    }
    check_counts(&events);
    events
}

struct RawEvent {
    id: &'static str,
    date: &'static str,
    merchant: &'static str,
    category: &'static str,
    account: Account,
    amount_minor: i64,
    tags: &'static str,
    pending: bool,
    monarch: bool,
    statement: bool,
    group: Option<&'static str>,
    unmatched: Option<&'static str>,
}

#[allow(clippy::too_many_arguments)]
fn row(
    id: &'static str,
    date: &'static str,
    merchant: &'static str,
    category: &'static str,
    account: Account,
    amount_minor: i64,
    tags: &'static str,
    pending: bool,
    monarch: bool,
    statement: bool,
    group: Option<&'static str>,
    unmatched: Option<&'static str>,
) -> RawEvent {
    RawEvent {
        id,
        date,
        merchant,
        category,
        account,
        amount_minor,
        tags,
        pending,
        monarch,
        statement,
        group,
        unmatched,
    }
}

impl From<RawEvent> for Event {
    fn from(raw: RawEvent) -> Self {
        Self {
            id: raw.id.to_string(),
            date: raw.date,
            merchant: raw.merchant,
            category: raw.category,
            account: raw.account,
            amount_minor: raw.amount_minor,
            tags: raw.tags,
            pending: raw.pending,
            monarch: raw.monarch,
            statement: raw.statement,
            group: raw.group,
            unmatched: raw.unmatched,
        }
    }
}

fn check_counts(events: &[Event]) {
    let october = |event: &Event| event.date.starts_with("2025-10");
    let monarch_rows = events
        .iter()
        .filter(|event| event.monarch && october(event))
        .count();
    let grouped = events
        .iter()
        .filter(|event| event.monarch && october(event) && event.group.is_some())
        .count();
    let ungrouped = events
        .iter()
        .filter(|event| {
            event.monarch && october(event) && event.group.is_none() && event.unmatched.is_none()
        })
        .count();
    let unmatched = events
        .iter()
        .filter(|event| event.unmatched.is_some())
        .count();
    let statement_lines = events
        .iter()
        .filter(|event| event.statement && october(event))
        .count();
    assert_eq!(monarch_rows, 15);
    assert_eq!(grouped, 12);
    assert_eq!(ungrouped, 1);
    assert_eq!(unmatched, 3);
    assert_eq!(statement_lines, 11);
}

fn safe_id(base: &str) -> String {
    for suffix in ["", "a", "b", "c", "d", "e", "f", "g", "h"] {
        let id = format!("{base}{suffix}");
        if !digit_run(&id, 5) && !digit_run(&row_ref(&id), 5) {
            return id;
        }
    }
    panic!("no safe monarch id for {base}");
}

fn digit_run(text: &str, limit: usize) -> bool {
    let mut run = 0;
    for byte in text.bytes() {
        if byte.is_ascii_digit() {
            run += 1;
            if run >= limit {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn monarch_csv(events: &[Event]) -> String {
    let mut rows: Vec<&Event> = events.iter().filter(|event| event.monarch).collect();
    rows.sort_by(|left, right| {
        left.date
            .cmp(right.date)
            .then_with(|| left.id.cmp(&right.id))
    });
    let mut out = String::new();
    out.push_str(MARKER);
    out.push('\n');
    out.push_str(&COLUMNS.join(","));
    out.push('\n');
    for event in rows {
        let reviewed = if event.pending { "" } else { "Reviewed" };
        let reviewed_at = if event.pending {
            ""
        } else {
            "2025-10-16 09:00:00"
        };
        let reviewed_by = if event.pending { "" } else { REVIEWED_BY };
        write_record(
            &mut out,
            &[
                event.date,
                event.merchant,
                event.category,
                account_cell(event.account),
                "ACH MEMO",
                "",
                &money(event.amount_minor),
                event.tags,
                OWNER,
                reviewed,
                reviewed_at,
                reviewed_by,
                if event.pending { "true" } else { "false" },
                &event.id,
            ],
        );
    }
    out
}

fn account_cell(account: Account) -> &'static str {
    match account {
        Account::Checking => "Pebble Checking (...2210)",
        Account::Card => "Cinder Visa (...5582)",
        Account::Savings => "Harbor Savings (...3340)",
        Account::Payroll => "Payroll Tracking",
    }
}

fn money(minor: i64) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

fn plain_money(minor: i64) -> String {
    let abs = minor.unsigned_abs();
    format!("{}.{:02}", abs / 100, abs % 100)
}

fn statement_json(events: &[Event], month: &str) -> String {
    let (start, end, openings) = match month {
        "2025-09" => ("2025-09-01", "2025-09-30", (100_000, 50_000, 20_000)),
        "2025-10" => ("2025-10-01", "2025-10-31", (53_000, 51_850, 20_000)),
        "2025-11" => ("2025-11-01", "2025-11-30", (42_400, 25_968, 20_000)),
        _ => panic!("month"),
    };
    let accounts = [
        ("Pebble Checking", "deposit", "2210", openings.0),
        ("Cinder Visa", "card", "5582", openings.1),
        ("Harbor Savings", "deposit", "3340", openings.2),
    ];
    let mut txn_n = month_txn_base(month);
    let mut account_values = Vec::new();
    for (product, kind, last4, opening) in accounts {
        let account = match last4 {
            "2210" => Account::Checking,
            "5582" => Account::Card,
            "3340" => Account::Savings,
            _ => panic!("account"),
        };
        let mut txns: Vec<&Event> = events
            .iter()
            .filter(|event| {
                event.statement && event.account == account && event.date.starts_with(month)
            })
            .collect();
        txns.sort_by(|left, right| {
            left.date
                .cmp(right.date)
                .then_with(|| left.id.cmp(&right.id))
        });
        let movement: i64 = txns.iter().map(|event| event.amount_minor).sum();
        let closing = match kind {
            "deposit" => opening + movement,
            "card" => opening - movement,
            _ => panic!("kind"),
        };
        let expected = expected_closing(month, last4);
        assert_eq!(closing, expected, "{month} {last4}");
        let mut transactions = Vec::new();
        for (index, event) in txns.iter().enumerate() {
            let direction = if event.amount_minor > 0 {
                "credit"
            } else {
                "debit"
            };
            transactions.push(json!({
                "index": index,
                "transaction_id": txn_id(txn_n),
                "section": if direction == "credit" { "deposits" } else { "purchases" },
                "date": event.date,
                "transaction_date": event.date,
                "description": event.merchant,
                "description_lines": [event.merchant],
                "amount": plain_money(event.amount_minor),
                "direction": direction,
            }));
            txn_n += 1;
        }
        account_values.push(json!({
            "account": {
                "product": product,
                "kind": kind,
                "account_key": last4,
                "number_last4": last4,
            },
            "period": { "start": start, "end": end },
            "summary": {
                "beginning_balance": plain_money(opening),
                "ending_balance": plain_money(closing),
            },
            "transactions": transactions,
        }));
    }
    let doc = json!({
        "_synthetic": true,
        "schema_version": "1.1.0",
        "parser_version": "0.2.0",
        "bank": "example",
        "layout": "example.combined",
        "statement_period": { "start": start, "end": end },
        "accounts": account_values,
        "ignored_sections": [],
    });
    pretty(&doc)
}

fn month_txn_base(month: &str) -> u32 {
    match month {
        "2025-09" => 1,
        "2025-10" => 20,
        "2025-11" => 40,
        _ => 0,
    }
}

fn expected_closing(month: &str, last4: &str) -> i64 {
    match (month, last4) {
        ("2025-09", "2210") => 53_000,
        ("2025-09", "5582") => 51_850,
        ("2025-09", "3340") => 20_000,
        ("2025-10", "2210") => 42_400,
        ("2025-10", "5582") => 25_968,
        ("2025-10", "3340") => 20_000,
        ("2025-11", "2210") => 41_900,
        ("2025-11", "5582") => 25_968,
        ("2025-11", "3340") => 30_000,
        _ => panic!("closing"),
    }
}

fn txn_id(n: u32) -> String {
    let body = format!("{n:08}");
    let mut out = String::new();
    for (index, ch) in body.chars().enumerate() {
        out.push(ch);
        // Hex letters only, so the id stays a statement transaction id.
        out.push((b'a' + u8::try_from(index % 6).unwrap_or(0)) as char);
    }
    out.push_str("e1f2a3b4c5d6e7f8");
    assert_eq!(out.len(), 32);
    assert!(!digit_run(&out, 5), "{out}");
    out
}

fn key_json(events: &[Event]) -> String {
    let groups = [
        (
            "g01",
            "card_payoff",
            false,
            json!({"direction": "prior", "slots": 1}),
            false,
        ),
        ("g02", "card_purchase", false, Value::Null, false),
        ("g03", "card_purchase", false, Value::Null, true),
        ("g04", "card_purchase", false, Value::Null, false),
        ("g05", "refund", false, Value::Null, false),
        (
            "g06",
            "transfer",
            false,
            json!({"direction": "later", "slots": 1}),
            false,
        ),
        ("g07", "reimbursement", true, Value::Null, false),
        ("g08", "card_purchase", false, Value::Null, false),
    ];
    let mut group_values = Vec::new();
    for (id, recipe, deferred, partial, ambiguous_ok) in groups {
        let mut refs: Vec<String> = events
            .iter()
            .filter(|event| event.group == Some(id))
            .map(|event| row_ref(&event.id))
            .collect();
        refs.sort();
        let mut group = json!({
            "id": id,
            "recipe": recipe,
            "division": "household",
            "rows": refs,
            "deferred": deferred,
            "partial": partial,
            "ambiguous_ok": ambiguous_ok,
        });
        // g08's three Monarch rows are one statement line (a split hint).
        // The other groups leave splits out, as keys written before it do.
        if id == "g08" {
            group["splits"] = json!([group["rows"].clone()]);
        }
        group_values.push(group);
    }
    let mut unmatched: Vec<&Event> = events
        .iter()
        .filter(|event| event.unmatched.is_some())
        .collect();
    unmatched.sort_by(|left, right| left.id.cmp(&right.id));
    let rows: Vec<Value> = unmatched
        .iter()
        .map(|event| {
            json!({
                "ref": row_ref(&event.id),
                "expected_unmatched": event.unmatched,
            })
        })
        .collect();
    let mut ungrouped: Vec<Value> = events
        .iter()
        .filter(|event| {
            event.monarch
                && event.date.starts_with("2025-10")
                && event.group.is_none()
                && event.unmatched.is_none()
        })
        .map(|event| json!({ "ref": row_ref(&event.id), "expect": "unassigned" }))
        .collect();
    ungrouped.sort_by(|left, right| left["ref"].as_str().cmp(&right["ref"].as_str()));
    let doc = json!({
        "_synthetic": true,
        "schema": KEY_SCHEMA,
        "month": "2025-10",
        "totals": {
            "monarch_rows": 15,
            "grouped_rows": 12,
            "ungrouped_rows": 1,
            "groups": 8,
            "expected_unmatched_rows": 3,
            "statement_lines": 11,
        },
        "groups": group_values,
        "rows": rows,
        "ungrouped": ungrouped,
    });
    pretty(&doc)
}

fn pretty(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).expect("json");
    text.push('\n');
    text
}

fn readme() -> String {
    format!(
        "{MARKER}\n\
\n\
Aligned September, October and November hint feed. Invented merchants and amounts.\n\
The October key is counts and group ids. It names no merchant, amount or account.\n\
\n\
| group | recipe | notes |\n\
| --- | --- | --- |\n\
| g01 | card_payoff | partial prior, one slot |\n\
| g02 | card_purchase | one card purchase |\n\
| g03 | card_purchase | ambiguous tie, ambiguous_ok |\n\
| g04 | card_purchase | ambiguous tie, not ambiguous_ok |\n\
| g05 | refund | earlier-month purchase stays outside this group |\n\
| g06 | transfer | partial later, one slot |\n\
| g07 | reimbursement | deferred |\n\
| g08 | card_purchase | split hint: three Monarch rows, one statement line |\n\
\n\
October counts: monarch rows 15, statement lines 11, grouped 12, ungrouped 1, expected unmatched 3, groups 8.\n\
\n\
paystubs/mapped.txt is recipe-ready and has three deposit legs.\n\
paystubs/unmapped.txt has one unmapped deduction label, so it is not recipe-ready.\n\
g04 is an ambiguous tie the key does not accept, so ya review-gate fails G0 for it.\n"
    )
}

fn mapped_paystub() -> String {
    paystub(
        "10/15/2025",
        "10/01/2025",
        "10/15/2025",
        "10/14/2025",
        "1002DD",
        "5555.00",
        "1355.00",
        "",
    )
}

fn unmapped_paystub() -> String {
    paystub(
        "10/31/2025",
        "10/16/2025",
        "10/31/2025",
        "10/30/2025",
        "1003DD",
        "5545.00",
        "1345.00",
        "  Widget Plan                                                               10.00       10.00\n",
    )
}

#[allow(clippy::too_many_arguments)]
fn paystub(
    pay_date: &str,
    start: &str,
    end: &str,
    processed: &str,
    voucher: &str,
    net: &str,
    deposit: &str,
    extra_deduction: &str,
) -> String {
    format!(
        "{MARKER}\n\
Earnings Statement                                                                      EMPLOYEE, EXAMPLE\n\
  Pay Date:          {pay_date}          Company: Z9Y88 - ACME CORP                                           Emp #: E100\n\
  Period Start:      {start}          100 MAIN STREET                                        Dept: ENG - Engineering\n\
  Period End:        {end}          EXAMPLESVILLE XX 0000\n\
                                                                                                         Pay Basis: Salary\n\
\n\
                                                 Rate Hours/Units Current Period Year To Date\n\
Earnings\n\
  Regular                                                                 8000.00     8000.00\n\
  Bonus                                                                      0.00        0.00\n\
  On Call Weekend Pay                                                      400.00      400.00\n\
\n\
                          Gross Pay                                       8400.00     8400.00\n\
W/H Taxes\n\
 Federal W/H(M)                                                           1200.00     1200.00\n\
 Medicare                                                                  120.00      120.00\n\
 Social Security                                                             0.00        0.00\n\
 Example State W/H(S/0)                                                    400.00      400.00\n\
\n\
Deductions\n\
  401k %                                                                   800.00      800.00\n\
  Roth 401k %                                                              200.00      200.00\n\
  HSA Family                                                               100.00      100.00\n\
  Accident High EE                                                           0.00        0.00\n\
  Vision                                                                    10.00       10.00\n\
  Voluntary Life                                                            15.00       15.00\n\
{extra_deduction}\
                               Net Pay                                    {net}     {net} Voucher No. {voucher}\n\
Net Pay Distribution\n\
  Direct Deposit Net Check                                                {deposit}     {deposit} A/C:1111\n\
  Direct Dep. Distribution 1                                              2400.00     2400.00 A/C:2222\n\
  Direct Dep. Distribution 2                                              1800.00     1800.00 A/C:3333\n\
\n\
Employee Benefits, Allowances, and Other                          Current Period Year To Date YTD Taken Available\n\
 ER AD&D Life Memo *                                                        1.00        13.00 *Memo Only\n\
 ER Dental Memo *                                                          50.00      550.00 *Memo Only\n\
 ER HSA Family *                                                          350.00     3500.00 *Memo Only\n\
 ER Long Term Disability *                                                  8.00        88.00 *Memo Only\n\
 ER Medical Memo *                                                        600.00     6600.00 *Memo Only\n\
 ER Short Term Disability *                                                10.00      110.00 *Memo Only\n\
 Flex PTO ** (Hours)                                                                   -40.00        0.00  -40.00\n\
\n\
  **Accruals balances are accurate as of processing {processed} 08:00 am\n"
    )
}
