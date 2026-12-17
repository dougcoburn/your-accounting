//! Amazon order evidence and splits (slice 12).
//!
//! The Amazon "Request Your Data" export (the Your Orders.zip layout) has no
//! card-charge records. Three of its CSV files are evidence: Order History
//! (one row per item), Digital Content Orders and Refund Details. They are
//! stored as kernel evidence in the importing entity. Charges are inferred on
//! read as shipment groups keyed by (Order ID, Ship Date), each the sum of
//! subtotal + tax + shipping - discounts over its items, and matched to card
//! or bank outflows: 1:1 first, then n:1 (several charges, one card line) and
//! 1:n (one charge, several card lines), to the cent, inside
//! AMAZON_WINDOW_DAYS. The subset search is bounded and a tie is refused.
//!
//! Each item gets a category and an entity from saved item rules (ASIN, then
//! product-name regex, then seller, then department), with a per-item
//! override in review. Items that share category and entity collapse into one
//! leg, so most charges stay single-leg. Refunds map back to the original
//! item's category and entity.
//!
//! Everything here except the kernel and file functions is pure. Nothing here
//! logs; errors name a code and a column, never an amount or product.

use std::collections::{BTreeMap, BTreeSet};

use accounting_kernel::v2::{
    days_apart, evidence_bytes, evidence_documents, match_observations, observation_descriptions,
    Kernel, MatchObservation, NewEvidence,
};
use accounting_recipes::v2::AMAZON_WINDOW_DAYS;
use regex::Regex;

use crate::error::AppError;
use crate::mortgage::{split_agrees, LegSource};

/// Media type of the marker an order commit links to its card lines: the
/// category and entity each item was booked to, so a later refund maps back.
pub const CLASSES_MEDIA_TYPE: &str = "application/vnd.ya.amazon-item-classes+json";

/// An amount that is not money (the column is reported, never the value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadAmount;

/// (order id, ASIN) of an item.
pub type ItemKey = (String, String);
/// (entity slug, category id) an item was booked to.
pub type BookedClass = (String, Option<String>);
/// Per card line: (item amounts, leg amounts, every leg shares category and entity).
pub type LineFact = (Vec<i64>, Vec<i64>, bool);

/// Larger files are refused before parsing.
pub const MAX_BYTES: usize = 32 * 1024 * 1024;
/// The n:1 and 1:n search: at most this many charges or card lines in one
/// block, and at most this many candidates around one line or charge.
pub const MAX_PARTS: usize = 4;
pub const MAX_CANDIDATES: usize = 12;
/// A 1:1 component larger than this, or a search past MAX_STEPS, is refused.
pub const MAX_COMPONENT: usize = 6;
pub const MAX_STEPS: usize = 200_000;

// ---------------------------------------------------------------- files

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileKind {
    OrderHistory,
    DigitalOrders,
    RefundDetails,
}

impl FileKind {
    pub const ALL: [FileKind; 3] = [
        FileKind::OrderHistory,
        FileKind::DigitalOrders,
        FileKind::RefundDetails,
    ];

    pub fn media_type(self) -> &'static str {
        match self {
            Self::OrderHistory => "application/vnd.ya.amazon-order-history+csv",
            Self::DigitalOrders => "application/vnd.ya.amazon-digital-orders+csv",
            Self::RefundDetails => "application/vnd.ya.amazon-refund-details+csv",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::OrderHistory => "order_history",
            Self::DigitalOrders => "digital_orders",
            Self::RefundDetails => "refund_details",
        }
    }

    /// The path inside the export, for a directory import.
    pub fn export_path(self) -> &'static str {
        match self {
            Self::OrderHistory => "Your Amazon Orders/Order History.csv",
            Self::DigitalOrders => "Your Amazon Orders/Digital Content Orders.csv",
            Self::RefundDetails => "Your Returns & Refunds/Refund Details.csv",
        }
    }

    fn required(self) -> &'static [&'static str] {
        match self {
            Self::OrderHistory => &[
                "order id",
                "order date",
                "ship date",
                "asin",
                "product name",
                "shipment item subtotal",
                "shipment item subtotal tax",
                "shipping charge",
                "total discounts",
                "currency",
            ],
            Self::DigitalOrders => &[
                "order id",
                "order date",
                "product name",
                "transaction amount",
            ],
            Self::RefundDetails => &["order id", "refund amount", "refund date"],
        }
    }
}

/// Why a file does not parse: a code and a column, never a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileError {
    pub code: &'static str,
    pub column: &'static str,
}

impl FileError {
    fn new(code: &'static str, column: &'static str) -> Self {
        Self { code, column }
    }
}

impl From<FileError> for AppError {
    fn from(err: FileError) -> Self {
        AppError::new(
            "amazon_file",
            format!("code={} column={}", err.code, err.column),
        )
    }
}

/// RFC 4180 records: quoted fields, doubled quotes, CRLF or LF, a BOM.
/// Blank lines are skipped. Pure.
pub fn parse_csv(text: &str) -> Result<Vec<Vec<String>>, FileError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut records = Vec::new();
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    let mut end_record = |fields: &mut Vec<String>, field: &mut String| {
        fields.push(std::mem::take(field));
        let record = std::mem::take(fields);
        if !(record.len() == 1 && record[0].trim().is_empty()) {
            records.push(record);
        }
    };
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() => in_quotes = true,
            ',' => fields.push(std::mem::take(&mut field)),
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => end_record(&mut fields, &mut field),
            _ => field.push(ch),
        }
    }
    if in_quotes {
        return Err(FileError::new("csv", "quote"));
    }
    if !field.is_empty() || !fields.is_empty() {
        end_record(&mut fields, &mut field);
    }
    // Leading comment lines (a fixture's synthetic marker) are not data.
    let comments = records
        .iter()
        .take_while(|row| {
            row.first()
                .is_some_and(|cell| cell.trim_start().starts_with('#'))
        })
        .count();
    records.drain(..comments);
    Ok(records)
}

struct Table {
    index: BTreeMap<String, usize>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn new(mut records: Vec<Vec<String>>) -> Option<Self> {
        if records.is_empty() {
            return None;
        }
        let header = records.remove(0);
        let index = header
            .iter()
            .enumerate()
            .map(|(i, name)| (name.trim().to_ascii_lowercase(), i))
            .collect();
        Some(Self {
            index,
            rows: records,
        })
    }

    fn has(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }

    fn get<'a>(&self, row: &'a [String], name: &str) -> &'a str {
        self.index
            .get(name)
            .and_then(|i| row.get(*i))
            .map(|s| s.trim())
            .unwrap_or("")
    }

    fn first<'a>(&self, row: &'a [String], names: &[&str]) -> &'a str {
        names
            .iter()
            .map(|name| self.get(row, name))
            .find(|value| !value.is_empty())
            .unwrap_or("")
    }
}

/// The amount cell with surrounding quotes, `$`, commas and whitespace
/// removed. Pure.
fn amount_token(raw: &str) -> String {
    raw.trim()
        .trim_matches(|c| c == '\'' || c == '"')
        .chars()
        .filter(|c| *c != '$' && *c != ',' && !c.is_whitespace())
        .collect()
}

/// True when `raw` is a missing Amazon amount: empty, or a placeholder
/// (`-`, `n/a`, `Not Available`, `Not Applicable`). Comparison ignores
/// quotes, `$`, commas and whitespace, and is case-insensitive. Pure.
///
/// Every money column the importer reads uses this through [`parse_amount`]:
/// Shipment Item Subtotal, Shipment Item Subtotal Tax, Shipping Charge,
/// Total Discounts, Transaction Amount and Refund Amount.
pub fn is_amount_placeholder(raw: &str) -> bool {
    matches!(
        amount_token(raw).to_ascii_lowercase().as_str(),
        "" | "-" | "n/a" | "notavailable" | "notapplicable"
    )
}

/// A money amount in minor units: optional quotes, $, commas and sign, up to
/// two decimals. A missing amount ([`is_amount_placeholder`]) is `Ok(None)`;
/// anything else that is not money is `Err`. Pure.
pub fn parse_amount(raw: &str) -> Result<Option<i64>, BadAmount> {
    if is_amount_placeholder(raw) {
        return Ok(None);
    }
    let mut text = amount_token(raw);
    let negative = text.starts_with('-') || (text.starts_with('(') && text.ends_with(')'));
    text = text
        .trim_start_matches('-')
        .trim_start_matches('(')
        .trim_end_matches(')')
        .to_string();
    let (whole, cents) = match text.split_once('.') {
        Some((w, c)) => (w, c),
        None => (text.as_str(), ""),
    };
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || cents.len() > 2
        || !cents.bytes().all(|b| b.is_ascii_digit())
        || whole.len() > 12
    {
        return Err(BadAmount);
    }
    let whole: i64 = whole.parse().map_err(|_| BadAmount)?;
    let cents: i64 = match cents.len() {
        0 => 0,
        1 => cents.parse::<i64>().map_err(|_| BadAmount)? * 10,
        _ => cents.parse().map_err(|_| BadAmount)?,
    };
    let value = whole * 100 + cents;
    Ok(Some(if negative { -value } else { value }))
}

/// A date: YYYY-MM-DD (with any time after it) or MM/DD/YYYY. Pure.
pub fn parse_day(raw: &str) -> Option<String> {
    let t = raw.trim().trim_matches('\'');
    let head = if t.len() >= 10 && t.as_bytes()[4] == b'-' {
        &t[..10]
    } else {
        t.split_whitespace().next().unwrap_or("")
    };
    crate::mortgage::parse_date(head)
}

fn normalized(raw: &str) -> String {
    raw.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// One item row (physical or digital). Text stays in memory and on the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderItem {
    pub order_id: String,
    pub order_date: String,
    /// The charge date: the ship date, or the order date for digital items.
    /// None while not shipped (no charge yet).
    pub ship_date: Option<String>,
    pub asin: String,
    pub product: String,
    pub department: String,
    pub seller: String,
    pub currency: String,
    /// subtotal + tax + shipping - discounts.
    pub amount_minor: i64,
    pub digital: bool,
}

/// One refund to a card or bank account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundRow {
    pub order_id: String,
    pub date: String,
    pub currency: String,
    pub amount_minor: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Export {
    pub items: Vec<OrderItem>,
    pub refunds: Vec<RefundRow>,
}

/// Which file a CSV is, from its headers (never its name). Pure.
pub fn detect(bytes: &[u8]) -> Result<FileKind, FileError> {
    let (kind, _) = parse_file(bytes)?;
    Ok(kind)
}

fn money(table: &Table, row: &[String], name: &'static str) -> Result<i64, FileError> {
    parse_amount(table.get(row, name))
        .map(|v| v.unwrap_or(0))
        .map_err(|_| FileError::new("amount", name))
}

/// Parse one export file. Cancelled rows, zero rows and gift-card refunds
/// are left out. Extra columns are ignored. Pure.
pub fn parse_file(bytes: &[u8]) -> Result<(FileKind, Export), FileError> {
    if bytes.len() > MAX_BYTES {
        return Err(FileError::new("too_large", "file"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| FileError::new("not_text", "file"))?;
    let table = Table::new(parse_csv(text)?).ok_or_else(|| FileError::new("empty", "file"))?;
    let kind = FileKind::ALL
        .into_iter()
        .find(|kind| kind.required().iter().all(|c| table.has(c)))
        .ok_or_else(|| FileError::new("not_amazon", "header"))?;
    let mut export = Export::default();
    for row in &table.rows {
        let order_id = table.get(row, "order id");
        if order_id.is_empty() {
            continue;
        }
        if normalized(table.get(row, "order status")).contains("cancel") {
            continue;
        }
        let currency = match table.first(row, &["currency", "base currency code"]) {
            "" => "USD",
            other => other,
        };
        if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(FileError::new("currency", "currency"));
        }
        match kind {
            FileKind::OrderHistory => {
                let order_date = parse_day(table.get(row, "order date"))
                    .ok_or_else(|| FileError::new("date", "order date"))?;
                let amount = money(&table, row, "shipment item subtotal")?
                    + money(&table, row, "shipment item subtotal tax")?
                    + money(&table, row, "shipping charge")?
                    - money(&table, row, "total discounts")?.abs();
                if amount <= 0 {
                    continue;
                }
                export.items.push(OrderItem {
                    order_id: order_id.to_string(),
                    order_date,
                    ship_date: parse_day(table.get(row, "ship date")),
                    asin: table.get(row, "asin").to_string(),
                    product: table.get(row, "product name").chars().take(200).collect(),
                    department: table.get(row, "department").to_string(),
                    seller: table
                        .first(row, &["seller", "seller name", "seller of record"])
                        .to_string(),
                    currency: currency.to_string(),
                    amount_minor: amount,
                    digital: false,
                });
            }
            FileKind::DigitalOrders => {
                let date = parse_day(table.get(row, "order date"))
                    .ok_or_else(|| FileError::new("date", "order date"))?;
                let amount = money(&table, row, "transaction amount")?;
                if amount <= 0 {
                    continue;
                }
                export.items.push(OrderItem {
                    order_id: order_id.to_string(),
                    order_date: date.clone(),
                    ship_date: Some(date),
                    asin: table.get(row, "asin").to_string(),
                    product: table.get(row, "product name").chars().take(200).collect(),
                    department: "digital".to_string(),
                    seller: table
                        .first(row, &["seller of record", "publisher", "seller"])
                        .to_string(),
                    currency: currency.to_string(),
                    amount_minor: amount,
                    digital: true,
                });
            }
            FileKind::RefundDetails => {
                if normalized(table.get(row, "disbursement type")).contains("gift") {
                    continue;
                }
                let date = parse_day(table.get(row, "refund date"))
                    .ok_or_else(|| FileError::new("date", "refund date"))?;
                let amount = money(&table, row, "refund amount")?.abs();
                if amount == 0 {
                    continue;
                }
                export.refunds.push(RefundRow {
                    order_id: order_id.to_string(),
                    date,
                    currency: currency.to_string(),
                    amount_minor: amount,
                });
            }
        }
    }
    Ok((kind, export))
}

/// One stored file, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFile {
    pub document_id: String,
    pub kind: FileKind,
    pub export: Export,
}

/// Merge stored files: for each order, the rows of the newest file of that
/// kind that has the order win, so a later export replaces an earlier one
/// and overlapping exports never double count. Sorted. Pure.
pub fn merge(files: &[StoredFile]) -> Export {
    let mut items: BTreeMap<(bool, String), Vec<OrderItem>> = BTreeMap::new();
    let mut refunds: BTreeMap<String, Vec<RefundRow>> = BTreeMap::new();
    for file in files {
        let mut seen: BTreeMap<(bool, String), Vec<OrderItem>> = BTreeMap::new();
        for item in &file.export.items {
            seen.entry((item.digital, item.order_id.clone()))
                .or_default()
                .push(item.clone());
        }
        items.extend(seen);
        let mut back: BTreeMap<String, Vec<RefundRow>> = BTreeMap::new();
        for refund in &file.export.refunds {
            back.entry(refund.order_id.clone())
                .or_default()
                .push(refund.clone());
        }
        refunds.extend(back);
    }
    let mut out = Export {
        items: items.into_values().flatten().collect(),
        refunds: refunds.into_values().flatten().collect(),
    };
    out.items.sort_by(|a, b| {
        (
            &a.order_id,
            &a.ship_date,
            &a.asin,
            &a.product,
            a.amount_minor,
        )
            .cmp(&(
                &b.order_id,
                &b.ship_date,
                &b.asin,
                &b.product,
                b.amount_minor,
            ))
    });
    out.refunds.sort_by(|a, b| {
        (&a.date, &a.order_id, a.amount_minor).cmp(&(&b.date, &b.order_id, b.amount_minor))
    });
    out
}

// ---------------------------------------------------------------- charges

/// An inferred charge: one shipment of one order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Charge {
    pub order_id: String,
    pub date: String,
    pub currency: String,
    pub amount_minor: i64,
    /// Indexes into the merged items.
    pub items: Vec<usize>,
}

/// Group shipped items by (Order ID, Ship Date). Unshipped items have no
/// charge yet. Sorted by date, then order. Pure.
pub fn charges(items: &[OrderItem]) -> Vec<Charge> {
    let mut groups: BTreeMap<(String, String, String, bool), Vec<usize>> = BTreeMap::new();
    for (index, item) in items.iter().enumerate() {
        let Some(date) = &item.ship_date else {
            continue;
        };
        groups
            .entry((
                date.clone(),
                item.order_id.clone(),
                item.currency.clone(),
                item.digital,
            ))
            .or_default()
            .push(index);
    }
    groups
        .into_iter()
        .filter_map(|((date, order_id, currency, _), members)| {
            let amount: i64 = members.iter().map(|i| items[*i].amount_minor).sum();
            (amount > 0).then_some(Charge {
                order_id,
                date,
                currency,
                amount_minor: amount,
                items: members,
            })
        })
        .collect()
}

// ---------------------------------------------------------------- matching

/// Something to match: an inferred charge or a refund.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub date: String,
    pub currency: String,
    pub amount_minor: i64,
}

/// A card or bank line (amount positive).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub id: String,
    pub date: String,
    pub currency: String,
    pub amount_minor: i64,
}

/// Targets matched to lines: 1:1, n:1 or 1:n.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub targets: Vec<usize>,
    /// Line ids, sorted.
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matching {
    pub blocks: Vec<Block>,
    /// Targets and lines refused because more than one assignment fits.
    pub tied_targets: BTreeSet<usize>,
    pub tied_lines: BTreeSet<String>,
    /// How many searches hit a bound (refused, never guessed).
    pub bounded: usize,
}

fn gap(a: &str, b: &str) -> Option<i64> {
    days_apart(a, b).map(i64::abs)
}

fn near(a: &str, b: &str) -> bool {
    gap(a, b).is_some_and(|d| d <= AMAZON_WINDOW_DAYS)
}

/// Match targets to lines, deterministically. Stage 1 pairs equal amounts
/// inside the window: in each connected component the assignment that pairs
/// the most, then has the smallest total day gap, wins only if it is the only
/// one; otherwise the whole component is a tie. Stage 2 finds, for each line
/// left, sets of 2..=MAX_PARTS targets left that sum to it (n:1), and for each
/// target left, sets of 2..=MAX_PARTS lines left (1:n). A candidate is kept
/// only if no other candidate shares a target or line with it. Candidates
/// are searched among at most MAX_CANDIDATES neighbours. Pure.
pub fn match_targets(targets: &[Target], lines: &[Line]) -> Matching {
    let mut out = Matching::default();
    let fits = |t: &Target, l: &Line| t.currency == l.currency && near(&t.date, &l.date);
    // Stage 1: components of equal-amount edges.
    let edges: Vec<Vec<usize>> = targets
        .iter()
        .map(|t| {
            (0..lines.len())
                .filter(|j| fits(t, &lines[*j]) && lines[*j].amount_minor == t.amount_minor)
                .collect()
        })
        .collect();
    let mut seen_t = vec![false; targets.len()];
    let mut used_t = vec![false; targets.len()];
    let mut used_l = vec![false; lines.len()];
    for start in 0..targets.len() {
        if seen_t[start] || edges[start].is_empty() {
            continue;
        }
        // Collect the component.
        let (mut ct, mut cl) = (vec![start], BTreeSet::new());
        seen_t[start] = true;
        let mut k = 0;
        while k < ct.len() {
            for &j in &edges[ct[k]] {
                if cl.insert(j) {
                    for (i, e) in edges.iter().enumerate() {
                        if !seen_t[i] && e.contains(&j) {
                            seen_t[i] = true;
                            ct.push(i);
                        }
                    }
                }
            }
            k += 1;
        }
        ct.sort_unstable();
        let refuse = |out: &mut Matching, ct: &[usize], cl: &BTreeSet<usize>| {
            out.tied_targets.extend(ct.iter().copied());
            out.tied_lines
                .extend(cl.iter().map(|j| lines[*j].id.clone()));
        };
        if ct.len() > MAX_COMPONENT || cl.len() > MAX_COMPONENT {
            out.bounded += 1;
            refuse(&mut out, &ct, &cl);
            for &i in &ct {
                used_t[i] = true;
            }
            for &j in &cl {
                used_l[j] = true;
            }
            continue;
        }
        let mut best: Option<(usize, i64, Vec<Option<usize>>)> = None;
        let mut best_count = 0;
        let mut steps = 0;
        let mut pick = vec![None; ct.len()];
        #[allow(clippy::too_many_arguments)]
        fn walk(
            at: usize,
            ct: &[usize],
            edges: &[Vec<usize>],
            targets: &[Target],
            lines: &[Line],
            pick: &mut Vec<Option<usize>>,
            taken: &mut BTreeSet<usize>,
            best: &mut Option<(usize, i64, Vec<Option<usize>>)>,
            best_count: &mut usize,
            steps: &mut usize,
        ) {
            *steps += 1;
            if *steps > MAX_STEPS {
                return;
            }
            if at == ct.len() {
                let size = pick.iter().flatten().count();
                let cost: i64 = pick
                    .iter()
                    .enumerate()
                    .filter_map(|(k, j)| j.and_then(|j| gap(&targets[ct[k]].date, &lines[j].date)))
                    .sum();
                let better = match best {
                    None => true,
                    Some((s, c, _)) => size > *s || (size == *s && cost < *c),
                };
                let same = matches!(best, Some((s, c, _)) if size == *s && cost == *c);
                if better {
                    *best = Some((size, cost, pick.clone()));
                    *best_count = 1;
                } else if same {
                    *best_count += 1;
                }
                return;
            }
            for &j in &edges[ct[at]] {
                if taken.insert(j) {
                    pick[at] = Some(j);
                    walk(
                        at + 1,
                        ct,
                        edges,
                        targets,
                        lines,
                        pick,
                        taken,
                        best,
                        best_count,
                        steps,
                    );
                    taken.remove(&j);
                }
            }
            pick[at] = None;
            walk(
                at + 1,
                ct,
                edges,
                targets,
                lines,
                pick,
                taken,
                best,
                best_count,
                steps,
            );
        }
        walk(
            0,
            &ct,
            &edges,
            targets,
            lines,
            &mut pick,
            &mut BTreeSet::new(),
            &mut best,
            &mut best_count,
            &mut steps,
        );
        if steps > MAX_STEPS {
            out.bounded += 1;
        }
        match best {
            Some((_, _, chosen)) if best_count == 1 && steps <= MAX_STEPS => {
                for (k, j) in chosen.iter().enumerate() {
                    if let Some(j) = j {
                        used_t[ct[k]] = true;
                        used_l[*j] = true;
                        out.blocks.push(Block {
                            targets: vec![ct[k]],
                            lines: vec![lines[*j].id.clone()],
                        });
                    }
                }
            }
            _ => {
                refuse(&mut out, &ct, &cl);
                for &i in &ct {
                    used_t[i] = true;
                }
                for &j in &cl {
                    used_l[j] = true;
                }
            }
        }
    }
    // Stage 2: n:1 and 1:n among what is left.
    let mut candidates: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    for (j, line) in lines.iter().enumerate() {
        if used_l[j] {
            continue;
        }
        let near_t: Vec<usize> = (0..targets.len())
            .filter(|i| !used_t[*i] && fits(&targets[*i], line))
            .collect();
        if near_t.len() > MAX_CANDIDATES {
            out.bounded += 1;
            continue;
        }
        for set in subsets(&near_t, line.amount_minor, |i| targets[i].amount_minor) {
            candidates.push((set, vec![j]));
        }
    }
    for (i, target) in targets.iter().enumerate() {
        if used_t[i] {
            continue;
        }
        let near_l: Vec<usize> = (0..lines.len())
            .filter(|j| !used_l[*j] && fits(target, &lines[*j]))
            .collect();
        if near_l.len() > MAX_CANDIDATES {
            out.bounded += 1;
            continue;
        }
        for set in subsets(&near_l, target.amount_minor, |j| lines[j].amount_minor) {
            candidates.push((vec![i], set));
        }
    }
    for (k, (ts, ls)) in candidates.iter().enumerate() {
        let clash = candidates.iter().enumerate().any(|(other, (ots, ols))| {
            other != k && (ts.iter().any(|t| ots.contains(t)) || ls.iter().any(|l| ols.contains(l)))
        });
        if clash {
            out.tied_targets.extend(ts.iter().copied());
            out.tied_lines
                .extend(ls.iter().map(|j| lines[*j].id.clone()));
            continue;
        }
        let mut ids: Vec<String> = ls.iter().map(|j| lines[*j].id.clone()).collect();
        ids.sort();
        out.blocks.push(Block {
            targets: ts.clone(),
            lines: ids,
        });
    }
    out.blocks.sort_by(|a, b| a.lines.cmp(&b.lines));
    out
}

/// Sets of 2..=MAX_PARTS members whose amounts sum to total. Pure.
fn subsets(members: &[usize], total: i64, amount: impl Fn(usize) -> i64) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    fn go(
        from: usize,
        members: &[usize],
        left: i64,
        amount: &dyn Fn(usize) -> i64,
        stack: &mut Vec<usize>,
        out: &mut Vec<Vec<usize>>,
    ) {
        if left == 0 && stack.len() >= 2 {
            out.push(stack.clone());
            return;
        }
        if stack.len() == MAX_PARTS || left <= 0 {
            return;
        }
        for k in from..members.len() {
            stack.push(members[k]);
            go(
                k + 1,
                members,
                left - amount(members[k]),
                amount,
                stack,
                out,
            );
            stack.pop();
        }
    }
    go(0, members, total, &amount, &mut stack, &mut out);
    out
}

// ---------------------------------------------------------------- rules

/// What a saved item rule matches, narrowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RuleKind {
    Asin,
    ProductRegex,
    Seller,
    Department,
}

impl RuleKind {
    pub const ALL: [RuleKind; 4] = [
        Self::Asin,
        Self::ProductRegex,
        Self::Seller,
        Self::Department,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::Asin => "asin",
            Self::ProductRegex => "product_regex",
            Self::Seller => "seller",
            Self::Department => "department",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Asin => "ASIN",
            Self::ProductRegex => "Product name regex",
            Self::Seller => "Seller",
            Self::Department => "Department",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.code() == code)
    }
}

/// A saved item rule (registry.sqlite): condition and effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRule {
    pub id: String,
    pub kind: RuleKind,
    pub pattern: String,
    /// The entity (slug) the item belongs to.
    pub entity: String,
    /// The category (a ledger account of that entity), if the rule sets one.
    pub category_id: Option<String>,
}

/// A stable rule id from what the rule says. Pure.
pub fn rule_id(entity_id: &str, kind: RuleKind, pattern: &str) -> String {
    crate::paycheck::instance_id(&sha256_hex(
        format!(
            "ya-amazon-rule/1\0{entity_id}\0{}\0{}",
            kind.code(),
            pattern.trim()
        )
        .as_bytes(),
    ))
}

/// Check a rule before it is saved: a pattern, a valid regex, a slug. Pure.
pub fn check_rule(kind: RuleKind, pattern: &str, entity: &str) -> Result<(), &'static str> {
    if pattern.trim().is_empty() || pattern.chars().count() > 200 {
        return Err("amazon_rule_pattern");
    }
    if kind == RuleKind::ProductRegex {
        crate::rules::compile_pattern(pattern)?;
    }
    if !crate::registry::valid_slug(entity) {
        return Err("amazon_rule_entity");
    }
    Ok(())
}

/// Where an item's category and entity came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassSource {
    Rule(RuleKind),
    /// Rules at the deciding level disagree: unresolved.
    Conflict,
    /// No rule: the home entity, no category.
    Unruled,
    Override,
    /// The class a committed order recorded for this item (refunds).
    Committed,
}

impl ClassSource {
    pub fn code(self) -> &'static str {
        match self {
            Self::Rule(RuleKind::Asin) => "rule:asin",
            Self::Rule(RuleKind::ProductRegex) => "rule:product_regex",
            Self::Rule(RuleKind::Seller) => "rule:seller",
            Self::Rule(RuleKind::Department) => "rule:department",
            Self::Conflict => "rule_conflict",
            Self::Unruled => "no_rule",
            Self::Override => "override",
            Self::Committed => "committed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    pub entity: String,
    pub category: Option<String>,
    pub source: ClassSource,
    pub rule_ids: Vec<String>,
}

/// Rules compiled once.
pub struct Classifier<'a> {
    rules: Vec<(&'a ItemRule, Option<Regex>)>,
    home: String,
}

impl<'a> Classifier<'a> {
    pub fn new(rules: &'a [ItemRule], home: &str) -> Self {
        Self {
            rules: rules
                .iter()
                .map(|rule| {
                    let regex = (rule.kind == RuleKind::ProductRegex)
                        .then(|| crate::rules::compile_pattern(&rule.pattern).ok())
                        .flatten();
                    (rule, regex)
                })
                .collect(),
            home: home.to_string(),
        }
    }

    /// The narrowest rule kind with a match decides; rules of that kind
    /// that disagree are a conflict. No rule: the home entity, unresolved.
    pub fn classify(&self, item: &OrderItem) -> Class {
        for kind in RuleKind::ALL {
            let hits: Vec<&ItemRule> = self
                .rules
                .iter()
                .filter(|(rule, regex)| {
                    rule.kind == kind
                        && match kind {
                            RuleKind::Asin => {
                                !item.asin.is_empty()
                                    && rule.pattern.trim().eq_ignore_ascii_case(item.asin.trim())
                            }
                            RuleKind::ProductRegex => regex
                                .as_ref()
                                .is_some_and(|r| r.is_match(&normalized(&item.product))),
                            RuleKind::Seller => {
                                !item.seller.is_empty()
                                    && normalized(&rule.pattern) == normalized(&item.seller)
                            }
                            RuleKind::Department => {
                                !item.department.is_empty()
                                    && normalized(&rule.pattern) == normalized(&item.department)
                            }
                        }
                })
                .map(|(rule, _)| *rule)
                .collect();
            let Some(first) = hits.first() else {
                continue;
            };
            let rule_ids = hits.iter().map(|r| r.id.clone()).collect();
            if hits
                .iter()
                .all(|r| r.entity == first.entity && r.category_id == first.category_id)
            {
                return Class {
                    entity: first.entity.clone(),
                    category: first.category_id.clone(),
                    source: ClassSource::Rule(kind),
                    rule_ids,
                };
            }
            return Class {
                entity: self.home.clone(),
                category: None,
                source: ClassSource::Conflict,
                rule_ids,
            };
        }
        Class {
            entity: self.home.clone(),
            category: None,
            source: ClassSource::Unruled,
            rule_ids: Vec::new(),
        }
    }
}

/// The reviewer's pick for one line of a group: category and/or entity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pick {
    pub category: Option<String>,
    pub entity: Option<String>,
}

/// Picks by line index.
pub type Picks = BTreeMap<usize, Pick>;

/// Apply a pick: what it names replaces the class. Pure.
pub fn apply_pick(class: &Class, pick: Option<&Pick>) -> Class {
    let Some(pick) = pick.filter(|p| p.category.is_some() || p.entity.is_some()) else {
        return class.clone();
    };
    Class {
        entity: pick.entity.clone().unwrap_or_else(|| class.entity.clone()),
        category: pick.category.clone().or_else(|| class.category.clone()),
        source: ClassSource::Override,
        rule_ids: Vec::new(),
    }
}

// ---------------------------------------------------------------- legs

/// One posting line of a charge or refund: every line that shares entity
/// and category, collapsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmazonLeg {
    pub entity: String,
    pub category: Option<String>,
    pub amount_minor: i64,
    pub source: LegSource,
    /// Indexes of the group's lines in this leg.
    pub lines: Vec<usize>,
}

/// Collapse lines (amount, class) into legs by (entity, category), in first
/// line order. A leg with an overridden line is an override; else evidence.
/// Pure.
pub fn collapse(lines: &[(i64, Class)]) -> Vec<AmazonLeg> {
    let mut legs: Vec<AmazonLeg> = Vec::new();
    for (index, (amount, class)) in lines.iter().enumerate() {
        let source = if class.source == ClassSource::Override {
            LegSource::Override
        } else {
            LegSource::Evidence
        };
        match legs
            .iter_mut()
            .find(|leg| leg.entity == class.entity && leg.category == class.category)
        {
            Some(leg) => {
                leg.amount_minor += amount;
                leg.lines.push(index);
                if source == LegSource::Override {
                    leg.source = LegSource::Override;
                }
            }
            None => legs.push(AmazonLeg {
                entity: class.entity.clone(),
                category: class.category.clone(),
                amount_minor: *amount,
                source,
                lines: vec![index],
            }),
        }
    }
    legs
}

/// Which original item a refund belongs to: the only item of the order, or
/// all items when they share one class, or the only item whose amount equals
/// the refund. None when it cannot be told. Pure.
pub fn refund_class(
    refund: &RefundRow,
    order_items: &[(&OrderItem, Class)],
) -> Option<(usize, Class)> {
    let first = order_items.first()?;
    if order_items
        .iter()
        .all(|(_, c)| c.entity == first.1.entity && c.category == first.1.category)
    {
        return Some((0, first.1.clone()));
    }
    let exact: Vec<usize> = order_items
        .iter()
        .enumerate()
        .filter(|(_, (item, _))| item.amount_minor == refund.amount_minor)
        .map(|(i, _)| i)
        .collect();
    match exact.as_slice() {
        [one] => Some((*one, order_items[*one].1.clone())),
        _ => None,
    }
}

// ---------------------------------------------------------------- a group

/// One line on an Amazon group: an item of a charge, or the refund.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupLine {
    pub order_id: String,
    pub date: String,
    pub asin: String,
    pub product: String,
    pub department: String,
    pub amount_minor: i64,
    pub class: Class,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupKind {
    Order,
    Refund,
}

/// The review page's view of one Amazon group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmazonDetail {
    pub kind: GroupKind,
    /// The card or bank lines, sorted.
    pub observation_ids: Vec<String>,
    pub currency: String,
    pub payment_minor: i64,
    pub lines: Vec<GroupLine>,
    pub legs: Vec<AmazonLeg>,
    /// The entity whose books hold the card line.
    pub home: String,
    /// Some(agrees) when a Monarch split covers the (single) card line.
    pub monarch_agrees: Option<bool>,
}

impl AmazonDetail {
    pub fn legs_minor(&self) -> i64 {
        self.legs.iter().map(|l| l.amount_minor).sum()
    }

    /// Why Commit refuses, or None.
    pub fn commit_block(&self) -> Option<&'static str> {
        if self.lines.is_empty() || self.legs.is_empty() {
            return Some("amazon_no_items");
        }
        if self.legs.iter().any(|l| l.category.is_none()) {
            return Some("item_unresolved");
        }
        if self.legs_minor() != self.payment_minor {
            return Some("leg_sum");
        }
        None
    }

    /// Board flags.
    pub fn flags(&self) -> Vec<&'static str> {
        let mut flags = Vec::new();
        if self
            .lines
            .iter()
            .any(|l| l.class.source == ClassSource::Conflict)
        {
            flags.push("rule_conflict");
        }
        if self.legs.iter().any(|l| l.category.is_none()) {
            flags.push("item_unresolved");
        }
        if self.legs.iter().any(|l| l.entity != self.home) {
            flags.push("cross_entity_leg");
        }
        if self.monarch_agrees == Some(false) {
            flags.push("monarch_split_differs");
        }
        flags
    }

    /// Is this a split: more than one leg? One leg means every line shares
    /// category and entity.
    pub fn is_split(&self) -> bool {
        self.legs.len() > 1
    }
}

/// Does a Monarch split agree with the Amazon evidence on one card line?
/// It agrees when its rows match the items or the legs by amount, or when
/// the legs collapse to one (every item shares category and entity: the
/// rows sum to the line, so they cannot disagree on where it goes). Pure.
pub fn monarch_agrees(monarch: &[i64], items: &[i64], legs: &[i64]) -> bool {
    legs.len() <= 1 || split_agrees(monarch, items) || split_agrees(monarch, legs)
}

// ---------------------------------------------------------------- books

/// Inputs from the registry: this entity's slug and saved item rules.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AmazonInputs {
    pub home: String,
    pub rules: Vec<ItemRule>,
    /// (slug, name) of every entity, for the entity picker.
    pub entities: Vec<(String, String)>,
}

/// Every stored Amazon file that still parses, oldest first, and how many
/// stored documents no longer parse.
pub fn stored(kernel: &Kernel) -> Result<(Vec<StoredFile>, usize), AppError> {
    let mut out = Vec::new();
    let mut unreadable = 0;
    for kind in FileKind::ALL {
        for doc in evidence_documents(kernel, kind.media_type())? {
            let parsed = evidence_bytes(kernel, &doc.id)
                .ok()
                .flatten()
                .and_then(|bytes| parse_file(&bytes).ok())
                .filter(|(found, _)| *found == kind);
            match parsed {
                Some((_, export)) => out.push(StoredFile {
                    document_id: doc.id,
                    kind,
                    export,
                }),
                None => unreadable += 1,
            }
        }
    }
    out.sort_by(|a, b| a.document_id.cmp(&b.document_id));
    Ok((out, unreadable))
}

fn card_or_cash(kind: &str) -> bool {
    matches!(kind, "credit_card" | "checking" | "savings" | "cash")
}

/// Is a card line an Amazon one? Its description, lowercased, names
/// amazon or amzn. In memory only. Pure.
pub fn amazon_description(description: &str) -> bool {
    let lower = description.to_lowercase();
    lower.contains("amazon") || lower.contains("amzn")
}

/// What one board reads: the merged export, the charges, and both matchings.
#[derive(Debug, Clone, Default)]
pub struct AmazonBooks {
    pub export: Export,
    pub charges: Vec<Charge>,
    pub orders: Matching,
    pub refunds: Matching,
    /// The card lines considered, by id.
    pub lines: BTreeMap<String, MatchObservation>,
    pub unreadable: usize,
    pub files: Vec<(FileKind, String)>,
    /// (order id, ASIN) to the (entity, category) a committed order booked.
    pub committed: BTreeMap<ItemKey, BookedClass>,
}

/// Read the stored export and match it to this entity's Amazon card lines
/// (live, not hint rows), committed or not, so a block is stable after a
/// commit. Computed on read; nothing is stored.
pub fn books(kernel: &Kernel, hint_feed_ids: &[String]) -> Result<AmazonBooks, AppError> {
    let (files, unreadable) = stored(kernel)?;
    if files.is_empty() {
        return Ok(AmazonBooks {
            unreadable,
            ..AmazonBooks::default()
        });
    }
    let export = merge(&files);
    let charges = charges(&export.items);
    let committed = committed_classes(kernel)?;
    let rows: Vec<MatchObservation> = match_observations(kernel, hint_feed_ids)?
        .into_iter()
        .filter(|row| card_or_cash(&row.account_kind))
        .collect();
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let amazon: BTreeSet<String> = observation_descriptions(kernel, &ids)?
        .into_iter()
        .filter(|(_, description)| amazon_description(description))
        .map(|(id, _)| id)
        .collect();
    let rows: Vec<MatchObservation> = rows
        .into_iter()
        .filter(|row| amazon.contains(&row.id))
        .collect();
    let as_line = |row: &MatchObservation| Line {
        id: row.id.clone(),
        date: row.occurred_date.clone(),
        currency: row.currency.clone(),
        amount_minor: row.amount_minor.abs(),
    };
    let outflows: Vec<Line> = rows
        .iter()
        .filter(|r| r.direction == "outflow")
        .map(as_line)
        .collect();
    let inflows: Vec<Line> = rows
        .iter()
        .filter(|r| r.direction == "inflow")
        .map(as_line)
        .collect();
    let charge_targets: Vec<Target> = charges
        .iter()
        .map(|c| Target {
            date: c.date.clone(),
            currency: c.currency.clone(),
            amount_minor: c.amount_minor,
        })
        .collect();
    let refund_targets: Vec<Target> = export
        .refunds
        .iter()
        .map(|r| Target {
            date: r.date.clone(),
            currency: r.currency.clone(),
            amount_minor: r.amount_minor,
        })
        .collect();
    Ok(AmazonBooks {
        orders: match_targets(&charge_targets, &outflows),
        refunds: refund_matching(&refund_targets, &inflows),
        charges,
        export,
        lines: rows.into_iter().map(|r| (r.id.clone(), r)).collect(),
        unreadable,
        files: files
            .iter()
            .map(|f| (f.kind, f.document_id.clone()))
            .collect(),
        committed,
    })
}

/// The marker an order commit links to its card lines. Pure.
pub fn classes_marker(observation_ids: &[String], lines: &[GroupLine]) -> Vec<u8> {
    let items: Vec<serde_json::Value> = lines
        .iter()
        .map(|line| {
            serde_json::json!({
                "order_id": line.order_id,
                "asin": line.asin,
                "entity": line.class.entity,
                "category": line.class.category,
            })
        })
        .collect();
    serde_json::json!({
        "version": 1,
        "observations": observation_ids,
        "items": items,
    })
    .to_string()
    .into_bytes()
}

/// Parse a marker: ((order id, ASIN), (entity, category)) per item. Pure.
pub fn parse_classes_marker(bytes: &[u8]) -> Option<Vec<(ItemKey, BookedClass)>> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let mut out = Vec::new();
    for item in value.get("items")?.as_array()? {
        let text = |key: &str| item.get(key).and_then(|v| v.as_str()).map(str::to_string);
        out.push((
            (text("order_id")?, text("asin")?),
            (text("entity")?, text("category")),
        ));
    }
    Some(out)
}

/// Item classes recorded by committed orders (markers linked to a line).
pub fn committed_classes(kernel: &Kernel) -> Result<BTreeMap<ItemKey, BookedClass>, AppError> {
    let mut out = BTreeMap::new();
    let mut docs = evidence_documents(kernel, CLASSES_MEDIA_TYPE)?;
    docs.sort_by(|a, b| (&a.recorded_at, &a.id).cmp(&(&b.recorded_at, &b.id)));
    for doc in docs.into_iter().filter(|d| !d.observation_ids.is_empty()) {
        let parsed = evidence_bytes(kernel, &doc.id)
            .ok()
            .flatten()
            .and_then(|bytes| parse_classes_marker(&bytes));
        for (key, class) in parsed.unwrap_or_default() {
            out.insert(key, class);
        }
    }
    Ok(out)
}

/// Refunds match 1:1 only.
fn refund_matching(targets: &[Target], lines: &[Line]) -> Matching {
    let mut m = match_targets(targets, lines);
    let (keep, drop): (Vec<Block>, Vec<Block>) = m
        .blocks
        .into_iter()
        .partition(|b| b.targets.len() == 1 && b.lines.len() == 1);
    for block in drop {
        m.tied_targets.extend(block.targets);
        m.tied_lines.extend(block.lines);
    }
    m.blocks = keep;
    m
}

/// The lines and legs of one order block. Pure.
pub fn order_detail(
    books: &AmazonBooks,
    block: &Block,
    inputs: &AmazonInputs,
    picks: &Picks,
    monarch: &[i64],
) -> AmazonDetail {
    let classifier = Classifier::new(&inputs.rules, &inputs.home);
    let mut lines = Vec::new();
    for &c in &block.targets {
        let charge = &books.charges[c];
        for &i in &charge.items {
            let item = &books.export.items[i];
            let class = apply_pick(&classifier.classify(item), picks.get(&lines.len()));
            lines.push(GroupLine {
                order_id: item.order_id.clone(),
                date: charge.date.clone(),
                asin: item.asin.clone(),
                product: item.product.clone(),
                department: item.department.clone(),
                amount_minor: item.amount_minor,
                class,
            });
        }
    }
    finish(books, block, inputs, GroupKind::Order, lines, monarch)
}

/// The line and leg of one refund block. Pure.
pub fn refund_detail(
    books: &AmazonBooks,
    block: &Block,
    inputs: &AmazonInputs,
    picks: &Picks,
) -> AmazonDetail {
    let classifier = Classifier::new(&inputs.rules, &inputs.home);
    let refund = &books.export.refunds[block.targets[0]];
    let order_items: Vec<(&OrderItem, Class)> = books
        .export
        .items
        .iter()
        .filter(|item| item.order_id == refund.order_id)
        .map(|item| {
            let key = (item.order_id.clone(), item.asin.clone());
            let class = match books.committed.get(&key) {
                Some((entity, category)) => Class {
                    entity: entity.clone(),
                    category: category.clone(),
                    source: ClassSource::Committed,
                    rule_ids: Vec::new(),
                },
                None => classifier.classify(item),
            };
            (item, class)
        })
        .collect();
    let found = refund_class(refund, &order_items);
    let (asin, product, department, class) = match (&found, order_items.len()) {
        (Some((i, class)), n) => {
            let item = order_items[*i].0;
            let label = if n > 1 && order_items.iter().all(|(_, c)| c == class) {
                format!("{} (and {} more items)", item.product, n - 1)
            } else {
                item.product.clone()
            };
            (
                item.asin.clone(),
                label,
                item.department.clone(),
                class.clone(),
            )
        }
        _ => (
            String::new(),
            format!("Refund ({} items; pick a category)", order_items.len()),
            String::new(),
            Class {
                entity: inputs.home.clone(),
                category: None,
                source: ClassSource::Unruled,
                rule_ids: Vec::new(),
            },
        ),
    };
    let line = GroupLine {
        order_id: refund.order_id.clone(),
        date: refund.date.clone(),
        asin,
        product,
        department,
        amount_minor: refund.amount_minor,
        class: apply_pick(&class, picks.get(&0)),
    };
    finish(books, block, inputs, GroupKind::Refund, vec![line], &[])
}

fn finish(
    books: &AmazonBooks,
    block: &Block,
    inputs: &AmazonInputs,
    kind: GroupKind,
    lines: Vec<GroupLine>,
    monarch: &[i64],
) -> AmazonDetail {
    let pairs: Vec<(i64, Class)> = lines
        .iter()
        .map(|l| (l.amount_minor, l.class.clone()))
        .collect();
    let legs = collapse(&pairs);
    let observations: Vec<&MatchObservation> = block
        .lines
        .iter()
        .filter_map(|id| books.lines.get(id))
        .collect();
    let monarch_agrees = (!monarch.is_empty() && block.lines.len() == 1).then(|| {
        let items: Vec<i64> = lines.iter().map(|l| l.amount_minor).collect();
        let leg_amounts: Vec<i64> = legs.iter().map(|l| l.amount_minor).collect();
        monarch_agrees(monarch, &items, &leg_amounts)
    });
    AmazonDetail {
        kind,
        observation_ids: block.lines.clone(),
        currency: observations
            .first()
            .map(|o| o.currency.clone())
            .unwrap_or_else(|| "USD".to_string()),
        payment_minor: observations.iter().map(|o| o.amount_minor.abs()).sum(),
        lines,
        legs,
        home: inputs.home.clone(),
        monarch_agrees,
    }
}

/// The ASIN rules Remember saves: one per overridden item with an ASIN and a
/// category. Pure.
pub fn remembered_rules(entity_id: &str, detail: &AmazonDetail) -> Vec<ItemRule> {
    let mut out: Vec<ItemRule> = Vec::new();
    for line in &detail.lines {
        let (ClassSource::Override, Some(category)) = (line.class.source, &line.class.category)
        else {
            continue;
        };
        let asin = line.asin.trim();
        if asin.is_empty() || out.iter().any(|r| r.pattern.eq_ignore_ascii_case(asin)) {
            continue;
        }
        out.push(ItemRule {
            id: rule_id(entity_id, RuleKind::Asin, asin),
            kind: RuleKind::Asin,
            pattern: asin.to_string(),
            entity: line.class.entity.clone(),
            category_id: Some(category.clone()),
        });
    }
    out
}

/// Per single card line covered by order evidence: (item amounts, leg
/// amounts, every leg shares category and entity). For the review gate.
pub fn line_facts(books: &AmazonBooks, inputs: &AmazonInputs) -> BTreeMap<String, LineFact> {
    let mut out = BTreeMap::new();
    for block in books.orders.blocks.iter().filter(|b| b.lines.len() == 1) {
        let detail = order_detail(books, block, inputs, &Picks::new(), &[]);
        out.insert(
            block.lines[0].clone(),
            (
                detail.lines.iter().map(|l| l.amount_minor).collect(),
                detail.legs.iter().map(|l| l.amount_minor).collect(),
                !detail.is_split(),
            ),
        );
    }
    out
}

// ---------------------------------------------------------------- import

/// What importing one file did. Counts only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileReport {
    pub kind: FileKind,
    pub rows: usize,
    pub new_document: bool,
}

/// After an import: counts of the merged evidence and its matching.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub items: usize,
    pub charges: usize,
    pub matched_charges: usize,
    pub tied_charges: usize,
    pub refunds: usize,
    pub matched_refunds: usize,
    pub bounded: usize,
    pub unreadable: usize,
}

pub fn summary(books: &AmazonBooks) -> Summary {
    Summary {
        items: books.export.items.len(),
        charges: books.charges.len(),
        matched_charges: books.orders.blocks.iter().map(|b| b.targets.len()).sum(),
        tied_charges: books.orders.tied_targets.len(),
        refunds: books.export.refunds.len(),
        matched_refunds: books.refunds.blocks.len(),
        bounded: books.orders.bounded + books.refunds.bounded,
        unreadable: books.unreadable,
    }
}

/// Store one export file as evidence (deduplicated by content). Refused
/// before anything is written when it does not parse.
pub fn import_file(kernel: &mut Kernel, bytes: &[u8]) -> Result<FileReport, AppError> {
    let (kind, export) = parse_file(bytes)?;
    let rows = export.items.len() + export.refunds.len();
    let hash = sha256_hex(bytes);
    if evidence_documents(kernel, kind.media_type())?
        .iter()
        .any(|doc| doc.sha256 == hash)
    {
        return Ok(FileReport {
            kind,
            rows,
            new_document: false,
        });
    }
    let fail = |err: accounting_kernel::v2::Error| {
        AppError::new("commit_refused", format!("code={}", err.code.as_str()))
    };
    let revision = kernel.revision()?;
    let mut tx = kernel.begin_transaction(Some(revision)).map_err(fail)?;
    tx.put_evidence(NewEvidence {
        bytes: bytes.to_vec(),
        filename: Some(format!("amazon-{}.csv", kind.code())),
        media_type: Some(kind.media_type().to_string()),
    })
    .map_err(fail)?;
    tx.commit().map_err(fail)?;
    Ok(FileReport {
        kind,
        rows,
        new_document: true,
    })
}

/// Import files into a registered entity and summarise: the web upload, the
/// CLI and the MCP tool share it. Every file is parsed before any is stored.
pub fn import_into(
    books_dir: &crate::service::Books,
    slug: &str,
    files: &[Vec<u8>],
) -> Result<(Vec<FileReport>, Summary), AppError> {
    for bytes in files {
        parse_file(bytes)?;
    }
    let hint_ids: Vec<String> = books_dir
        .config()?
        .and_then(|config| config.hint_feed_id)
        .into_iter()
        .collect();
    let (_, mut kernel) = books_dir.entity_kernel(slug)?;
    let mut reports = Vec::new();
    for bytes in files {
        reports.push(import_file(&mut kernel, bytes)?);
    }
    let read = books(&kernel, &hint_ids)?;
    Ok((reports, summary(&read)))
}

/// Save an item rule for a registered entity (the web form and tools share
/// it). The category, when given, must be an expense category of the rule's
/// target entity. Returns true when the rule is new.
pub fn save_rule(
    books_dir: &crate::service::Books,
    slug: &str,
    kind: &str,
    pattern: &str,
    target: &str,
    category: Option<&str>,
) -> Result<bool, AppError> {
    let refuse = |code: &'static str| AppError::new(code, format!("code={code}"));
    let kind = RuleKind::parse(kind).ok_or_else(|| refuse("amazon_rule_kind"))?;
    let pattern = pattern.trim();
    check_rule(kind, pattern, target).map_err(refuse)?;
    let registry = books_dir.registry()?;
    let home = registry
        .get(slug)?
        .ok_or_else(|| AppError::new("entity", "no registered entity has that short name"))?;
    if registry.get(target)?.is_none() {
        return Err(refuse("amazon_rule_entity"));
    }
    let category = category.map(str::trim).filter(|c| !c.is_empty());
    if let Some(id) = category {
        let (_, kernel) = books_dir.entity_kernel(target)?;
        if !crate::review::categories(&kernel, "expense")?
            .iter()
            .any(|(found, _)| found == id)
        {
            return Err(refuse("bad_category"));
        }
    }
    registry.insert_amazon_rule(
        &home.entity_id,
        &ItemRule {
            id: rule_id(&home.entity_id, kind, pattern),
            kind,
            pattern: pattern.to_string(),
            entity: target.to_string(),
            category_id: category.map(str::to_string),
        },
    )
}

/// The registry inputs of one entity's Amazon groups.
pub fn inputs(
    registry: &crate::registry::Registry,
    entity: &crate::registry::RegisteredEntity,
) -> Result<AmazonInputs, AppError> {
    Ok(AmazonInputs {
        home: entity.slug.clone(),
        rules: registry.amazon_rules(&entity.entity_id)?,
        entities: registry
            .list()?
            .into_iter()
            .map(|e| (e.slug, e.name))
            .collect(),
    })
}

/// The export files under a directory (the unzipped Your Orders layout) or
/// the file itself. Paths only; reading is the caller's.
pub fn export_paths(path: &std::path::Path) -> Vec<std::path::PathBuf> {
    if !path.is_dir() {
        return vec![path.to_path_buf()];
    }
    FileKind::ALL
        .iter()
        .map(|kind| path.join(kind.export_path()))
        .filter(|p| p.is_file())
        .collect()
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDERS: &str = include_str!(
        "../../../../fixtures/amazon/Your Orders/Your Amazon Orders/Order History.csv"
    );
    const DIGITAL: &str = include_str!(
        "../../../../fixtures/amazon/Your Orders/Your Amazon Orders/Digital Content Orders.csv"
    );
    const REFUNDS: &str = include_str!(
        "../../../../fixtures/amazon/Your Orders/Your Returns & Refunds/Refund Details.csv"
    );

    fn export() -> Export {
        let files: Vec<StoredFile> = [ORDERS, DIGITAL, REFUNDS]
            .iter()
            .enumerate()
            .map(|(i, text)| {
                let (kind, export) = parse_file(text.as_bytes()).expect("parse");
                StoredFile {
                    document_id: format!("doc{i}"),
                    kind,
                    export,
                }
            })
            .collect();
        merge(&files)
    }

    fn line(id: &str, date: &str, amount: i64) -> Line {
        Line {
            id: id.into(),
            date: date.into(),
            currency: "USD".into(),
            amount_minor: amount,
        }
    }

    fn target(date: &str, amount: i64) -> Target {
        Target {
            date: date.into(),
            currency: "USD".into(),
            amount_minor: amount,
        }
    }

    #[test]
    fn money_dates_and_csv_parse_tolerantly() {
        assert_eq!(parse_amount("12.34"), Ok(Some(1_234)));
        assert_eq!(parse_amount("'$1,005.5'"), Ok(Some(100_550)));
        assert_eq!(parse_amount("-3.99"), Ok(Some(-399)));
        assert_eq!(parse_amount("0"), Ok(Some(0)));
        assert_eq!(parse_amount("Not Available"), Ok(None));
        assert_eq!(parse_amount(""), Ok(None));
        assert_eq!(parse_amount("12.345"), Err(BadAmount));
        assert_eq!(parse_amount("twelve"), Err(BadAmount));
        assert_eq!(
            parse_day("2025-10-03T18:00:00Z").as_deref(),
            Some("2025-10-03")
        );
        assert_eq!(parse_day("10/03/2025").as_deref(), Some("2025-10-03"));
        assert_eq!(parse_day("Not Available"), None);
        let rows = parse_csv("a,b\r\n\"x, \"\"y\"\"\",2\n\n").unwrap();
        assert_eq!(rows, vec![vec!["a", "b"], vec!["x, \"y\"", "2"]]);
        let rows = parse_csv("# synthetic\na,b\n1,2\n").unwrap();
        assert_eq!(rows, vec![vec!["a", "b"], vec!["1", "2"]]);
        assert_eq!(parse_csv("a,\"b\n").unwrap_err().code, "csv");
    }

    #[test]
    fn not_applicable_is_a_missing_amount_like_not_available_and_empty() {
        for raw in [
            "Not Applicable",
            "not applicable",
            "NOT APPLICABLE",
            "  Not Applicable  ",
            "\tNOT APPLICABLE\n",
            "'Not Applicable'",
            "\"Not Applicable\"",
            "Not Available",
            "not available",
            "  NOT AVAILABLE  ",
            "",
            "   ",
            "n/a",
            "N/A",
            "-",
            " - ",
        ] {
            assert!(is_amount_placeholder(raw), "{raw:?}");
            assert_eq!(parse_amount(raw), Ok(None), "{raw:?}");
        }
        assert!(!is_amount_placeholder("0"));
        assert!(!is_amount_placeholder("12.34"));
        assert!(!is_amount_placeholder("twelve"));
        assert!(!is_amount_placeholder("Not Applicabl"));
        assert_eq!(parse_amount("0"), Ok(Some(0)));
        assert_eq!(parse_amount("twelve"), Err(BadAmount));
        assert_eq!(parse_amount("Not Applicabl"), Err(BadAmount));
    }

    #[test]
    fn not_applicable_is_zero_on_every_money_column_and_junk_still_fails() {
        let digital = "\
# synthetic
Order ID,Order Date,Product Name,ASIN,Transaction Amount
D01-SYNTH00-0092,2025-11-03T10:00:00Z,Synthetic Preview Clip,B0SYNTHDG2,Not Applicable
D01-SYNTH00-0091,2025-11-02T10:00:00Z,Synthetic Audio Guide,B0SYNTHDG1,4.50
D01-SYNTH00-0093,2025-11-04T10:00:00Z,Synthetic Bonus Track,B0SYNTHDG3,not applicable
D01-SYNTH00-0094,2025-11-05T10:00:00Z,Synthetic Liner Notes,B0SYNTHDG4,\"  NOT APPLICABLE  \"
";
        let (_, export) = parse_file(digital.as_bytes()).expect("digital");
        assert_eq!(export.items.len(), 1);
        assert_eq!(export.items[0].order_id, "D01-SYNTH00-0091");
        assert_eq!(export.items[0].amount_minor, 450);
        assert!(export.items[0].digital);

        let orders = "\
# synthetic
Order ID,Order Date,Ship Date,ASIN,Product Name,Currency,Shipment Item Subtotal,Shipment Item Subtotal Tax,Shipping Charge,Total Discounts
900-SYNTH00-0201,2025-11-01T09:00:00Z,2025-11-02T09:00:00Z,B0SYNTHNA1,Synthetic Notebook,USD,10.00,Not Applicable, not applicable ,NOT APPLICABLE
900-SYNTH00-0202,2025-11-01T09:00:00Z,2025-11-02T09:00:00Z,B0SYNTHNA2,Synthetic Pencil,USD,Not Applicable,1.25,0,0
900-SYNTH00-0203,2025-11-01T09:00:00Z,2025-11-02T09:00:00Z,B0SYNTHNA3,Synthetic Eraser,USD,Not Applicable,Not Available,,-
";
        let (_, export) = parse_file(orders.as_bytes()).expect("orders");
        let amounts: Vec<(&str, i64)> = export
            .items
            .iter()
            .map(|item| (item.order_id.as_str(), item.amount_minor))
            .collect();
        assert_eq!(
            amounts,
            vec![("900-SYNTH00-0201", 1_000), ("900-SYNTH00-0202", 125)]
        );

        let refunds = "\
# synthetic
Order ID,Refund Amount,Refund Date,Currency
900-SYNTH00-0201,Not Applicable,2025-11-03T09:00:00Z,USD
900-SYNTH00-0202,3.25,2025-11-04T09:00:00Z,USD
";
        let (_, export) = parse_file(refunds.as_bytes()).expect("refunds");
        assert_eq!(export.refunds.len(), 1);
        assert_eq!(export.refunds[0].order_id, "900-SYNTH00-0202");
        assert_eq!(export.refunds[0].amount_minor, 325);

        let junk = "\
# synthetic
Order ID,Order Date,Product Name,Transaction Amount
D01-SYNTH00-0299,2025-11-01T10:00:00Z,Synthetic Album,twelve
";
        let err = parse_file(junk.as_bytes()).unwrap_err();
        assert_eq!((err.code, err.column), ("amount", "transaction amount"));

        let order = |subtotal, tax, shipping, discounts| {
            format!(
                "# synthetic\n\
Order ID,Order Date,Ship Date,ASIN,Product Name,Currency,Shipment Item Subtotal,Shipment Item Subtotal Tax,Shipping Charge,Total Discounts\n\
900-SYNTH00-0298,2025-11-01T09:00:00Z,2025-11-02T09:00:00Z,B0SYNTHNA9,Synthetic Notebook,USD,{subtotal},{tax},{shipping},{discounts}\n"
            )
        };
        for (csv, column) in [
            (order("twelve", "0", "0", "0"), "shipment item subtotal"),
            (
                order("10.00", "twelve", "0", "0"),
                "shipment item subtotal tax",
            ),
            (order("10.00", "0", "twelve", "0"), "shipping charge"),
            (order("10.00", "0", "0", "twelve"), "total discounts"),
        ] {
            let err = parse_file(csv.as_bytes()).unwrap_err();
            assert_eq!((err.code, err.column), ("amount", column));
        }

        let junk_refund = "\
# synthetic
Order ID,Refund Amount,Refund Date
900-SYNTH00-0297,twelve,2025-11-03T09:00:00Z
";
        let err = parse_file(junk_refund.as_bytes()).unwrap_err();
        assert_eq!((err.code, err.column), ("amount", "refund amount"));
    }

    #[test]
    fn the_three_files_are_told_apart_by_header_and_rows_are_filtered() {
        assert_eq!(detect(ORDERS.as_bytes()), Ok(FileKind::OrderHistory));
        assert_eq!(detect(DIGITAL.as_bytes()), Ok(FileKind::DigitalOrders));
        assert_eq!(detect(REFUNDS.as_bytes()), Ok(FileKind::RefundDetails));
        assert_eq!(
            detect(b"Date,Merchant,Amount\n").unwrap_err().code,
            "not_amazon"
        );
        let e = export();
        // 11 rows: one cancelled; the unshipped one stays (no charge yet).
        assert_eq!(e.items.iter().filter(|i| !i.digital).count(), 10);
        assert!(e.items.iter().any(|i| i.ship_date.is_none()));
        // One digital item; the free one is left out.
        assert_eq!(e.items.iter().filter(|i| i.digital).count(), 1);
        // The gift-card refund is left out.
        assert_eq!(e.refunds.len(), 1);
        assert_eq!(e.refunds[0].amount_minor, 1_944);
        let lamp = e.items.iter().find(|i| i.asin == "B0SYNTH0A1").unwrap();
        assert_eq!(
            lamp.amount_minor, 2_699,
            "subtotal + tax + shipping - discount"
        );
        let mug = e.items.iter().find(|i| i.asin == "B0SYNTH0B2").unwrap();
        assert!(mug.product.contains("\"Pair\""));
        // A malformed amount names the column, never the value.
        let bad = ORDERS.replacen("24.99", "2x.99", 1);
        let err = parse_file(bad.as_bytes()).unwrap_err();
        assert_eq!((err.code, err.column), ("amount", "shipment item subtotal"));
    }

    #[test]
    fn charges_are_shipments_and_a_newer_export_replaces_an_order() {
        let e = export();
        let c = charges(&e.items);
        let amounts: Vec<(&str, i64)> = c
            .iter()
            .map(|c| (c.date.as_str(), c.amount_minor))
            .collect();
        assert_eq!(
            amounts,
            vec![
                ("2025-10-03", 3_239),
                ("2025-10-05", 3_240),
                ("2025-10-07", 1_188),
                ("2025-10-09", 2_700),
                ("2025-10-12", 6_480),
                ("2025-10-15", 999),
                ("2025-10-20", 1_500),
                ("2025-10-20", 1_500),
            ]
        );
        // Importing an overlapping, newer export never double counts.
        let (kind, first) = parse_file(ORDERS.as_bytes()).unwrap();
        let newer = ORDERS.replace("Lumen Desk Lamp", "Lumen Desk Lamp v2");
        let (_, second) = parse_file(newer.as_bytes()).unwrap();
        let merged = merge(&[
            StoredFile {
                document_id: "a".into(),
                kind,
                export: first,
            },
            StoredFile {
                document_id: "b".into(),
                kind,
                export: second,
            },
        ]);
        assert_eq!(merged.items.len(), 10);
        assert!(merged.items.iter().any(|i| i.product.contains("v2")));
    }

    #[test]
    fn matching_is_one_to_one_then_n_to_one_and_one_to_n_and_refuses_ties() {
        let targets = vec![
            target("2025-10-03", 3_239),
            target("2025-10-05", 3_240),
            target("2025-10-07", 1_188),
            target("2025-10-09", 2_700),
            target("2025-10-12", 6_480),
            target("2025-10-20", 1_500),
            target("2025-10-20", 1_500),
        ];
        let lines = vec![
            line("a", "2025-10-04", 3_239),
            line("b", "2025-10-06", 3_240),
            line("c", "2025-10-10", 3_888),
            line("d1", "2025-10-13", 4_000),
            line("d2", "2025-10-14", 2_480),
            line("e1", "2025-10-21", 1_500),
            line("e2", "2025-10-21", 1_500),
            line("x", "2025-10-30", 777),
        ];
        let m = match_targets(&targets, &lines);
        let blocks: Vec<(Vec<usize>, Vec<&str>)> = m
            .blocks
            .iter()
            .map(|b| {
                (
                    b.targets.clone(),
                    b.lines.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            blocks,
            vec![
                (vec![0], vec!["a"]),
                (vec![1], vec!["b"]),
                (vec![2, 3], vec!["c"]),
                (vec![4], vec!["d1", "d2"]),
            ]
        );
        // Two equal charges and two equal lines the same day: a tie.
        assert_eq!(m.tied_targets, [5, 6].into());
        assert_eq!(m.tied_lines, ["e1".to_string(), "e2".to_string()].into());
        // Deterministic: the same input gives the same result.
        assert_eq!(match_targets(&targets, &lines), m);
    }

    #[test]
    fn the_closest_unique_assignment_wins_and_equal_distance_is_a_tie() {
        // One charge, two equal lines at different distances: the closer wins.
        let m = match_targets(
            &[target("2025-10-05", 3_240)],
            &[
                line("near", "2025-10-06", 3_240),
                line("far", "2025-10-10", 3_240),
            ],
        );
        assert_eq!(m.blocks[0].lines, vec!["near".to_string()]);
        // The far line is left; it does not join anything.
        assert!(m.tied_lines.is_empty());
        // Equal distance either side: refused.
        let m = match_targets(
            &[target("2025-10-05", 3_240)],
            &[
                line("before", "2025-10-04", 3_240),
                line("after", "2025-10-06", 3_240),
            ],
        );
        assert!(m.blocks.is_empty());
        assert_eq!(m.tied_targets, [0].into());
        // Outside the window: nothing.
        let m = match_targets(
            &[target("2025-10-05", 3_240)],
            &[line("late", "2025-10-20", 3_240)],
        );
        assert!(m.blocks.is_empty() && m.tied_targets.is_empty());
        // Two n:1 readings of one line: refused, never a guess.
        let m = match_targets(
            &[
                target("2025-10-01", 1_000),
                target("2025-10-01", 2_000),
                target("2025-10-02", 1_000),
            ],
            &[line("l", "2025-10-03", 3_000)],
        );
        assert!(m.blocks.is_empty());
        assert_eq!(m.tied_lines, ["l".to_string()].into());
    }

    #[test]
    fn the_subset_search_is_bounded() {
        let targets: Vec<Target> = (0..MAX_CANDIDATES + 1)
            .map(|i| target("2025-10-01", 100 + i as i64))
            .collect();
        let m = match_targets(&targets, &[line("l", "2025-10-02", 201)]);
        assert!(m.bounded >= 1);
        assert!(m.blocks.is_empty());
    }

    fn rule(
        id: &str,
        kind: RuleKind,
        pattern: &str,
        entity: &str,
        category: Option<&str>,
    ) -> ItemRule {
        ItemRule {
            id: id.into(),
            kind,
            pattern: pattern.into(),
            entity: entity.into(),
            category_id: category.map(str::to_string),
        }
    }

    #[test]
    fn rules_classify_narrowest_first_and_conflicts_stay_unresolved() {
        let e = export();
        let lamp = e.items.iter().find(|i| i.asin == "B0SYNTH0A1").unwrap();
        let rules = vec![
            rule(
                "r1",
                RuleKind::Department,
                "home & kitchen",
                "household",
                Some("HOME"),
            ),
            rule(
                "r2",
                RuleKind::ProductRegex,
                "desk lamp",
                "household",
                Some("OFFICE"),
            ),
            rule("r3", RuleKind::Asin, "b0synth0a1", "dragonfly", Some("DF")),
        ];
        let c = Classifier::new(&rules[..1], "household").classify(lamp);
        assert_eq!(c.category.as_deref(), Some("HOME"));
        assert_eq!(c.source, ClassSource::Rule(RuleKind::Department));
        let c = Classifier::new(&rules[..2], "household").classify(lamp);
        assert_eq!(c.category.as_deref(), Some("OFFICE"));
        let c = Classifier::new(&rules, "household").classify(lamp);
        assert_eq!(
            (c.entity.as_str(), c.category.as_deref()),
            ("dragonfly", Some("DF"))
        );
        assert_eq!(c.source.code(), "rule:asin");
        // Two department rules that disagree: unresolved, flagged.
        let clash = vec![
            rules[0].clone(),
            rule(
                "r4",
                RuleKind::Department,
                "Home  &  Kitchen",
                "household",
                Some("OTHER"),
            ),
        ];
        let c = Classifier::new(&clash, "household").classify(lamp);
        assert_eq!(c.source, ClassSource::Conflict);
        assert_eq!(c.category, None);
        // No rule: the home entity, no category.
        let c = Classifier::new(&[], "household").classify(lamp);
        assert_eq!((c.source, c.category.clone()), (ClassSource::Unruled, None));
        // An override replaces what it names.
        let pick = Pick {
            category: Some("PICKED".into()),
            entity: None,
        };
        let o = apply_pick(&c, Some(&pick));
        assert_eq!(
            (o.category.as_deref(), o.source),
            (Some("PICKED"), ClassSource::Override)
        );
        assert_eq!(apply_pick(&c, Some(&Pick::default())), c);
        assert_eq!(
            check_rule(RuleKind::ProductRegex, "(", "household"),
            Err("rule_regex_invalid")
        );
        assert_eq!(
            check_rule(RuleKind::Asin, " ", "household"),
            Err("amazon_rule_pattern")
        );
        assert_eq!(
            check_rule(RuleKind::Asin, "B0X", "Bad Slug"),
            Err("amazon_rule_entity")
        );
        assert_ne!(
            rule_id("E", RuleKind::Asin, "B0X"),
            rule_id("E", RuleKind::Seller, "B0X")
        );
    }

    fn class(entity: &str, category: Option<&str>, source: ClassSource) -> Class {
        Class {
            entity: entity.into(),
            category: category.map(str::to_string),
            source,
            rule_ids: Vec::new(),
        }
    }

    #[test]
    fn legs_collapse_when_items_share_category_and_entity() {
        let home = class(
            "household",
            Some("HOME"),
            ClassSource::Rule(RuleKind::Department),
        );
        let legs = collapse(&[(2_699, home.clone()), (540, home.clone())]);
        assert_eq!(legs.len(), 1, "one leg: most charges stay single-leg");
        assert_eq!(legs[0].amount_minor, 3_239);
        assert_eq!(legs[0].source, LegSource::Evidence);
        // A different category splits; so does a different entity.
        let books = class(
            "household",
            Some("BOOKS"),
            ClassSource::Rule(RuleKind::Department),
        );
        assert_eq!(collapse(&[(1_296, books), (1_944, home.clone())]).len(), 2);
        let df = class("dragonfly", Some("HOME"), ClassSource::Rule(RuleKind::Asin));
        assert_eq!(collapse(&[(1_000, df), (1_000, home.clone())]).len(), 2);
        // An overridden line makes its leg an override.
        let picked = class("household", Some("HOME"), ClassSource::Override);
        let legs = collapse(&[(100, home), (200, picked)]);
        assert_eq!(legs.len(), 1);
        assert_eq!(legs[0].source, LegSource::Override);
    }

    #[test]
    fn a_refund_maps_back_to_its_item_and_monarch_only_checks() {
        let e = export();
        let refund = &e.refunds[0];
        let home = class(
            "household",
            Some("HOME"),
            ClassSource::Rule(RuleKind::Department),
        );
        let books = class(
            "household",
            Some("BOOKS"),
            ClassSource::Rule(RuleKind::Department),
        );
        let order: Vec<&OrderItem> = e
            .items
            .iter()
            .filter(|i| i.order_id == refund.order_id)
            .collect();
        let pairs = vec![(order[0], books.clone()), (order[1], home.clone())];
        let (index, found) = refund_class(refund, &pairs).expect("the mug");
        assert_eq!(order[index].asin, "B0SYNTH0B2");
        assert_eq!(found.category.as_deref(), Some("HOME"));
        // Same class for every item: that class, whatever the amount.
        let same = vec![(order[0], home.clone()), (order[1], home.clone())];
        assert!(refund_class(
            &RefundRow {
                amount_minor: 1,
                ..refund.clone()
            },
            &same
        )
        .is_some());
        // Different classes and no exact item: unresolved.
        assert!(refund_class(
            &RefundRow {
                amount_minor: 1,
                ..refund.clone()
            },
            &pairs
        )
        .is_none());
        // Monarch: agrees on items or legs, or when the legs are one.
        assert!(monarch_agrees(&[2_699, 540], &[2_699, 540], &[3_239]));
        assert!(monarch_agrees(&[3_000, 239], &[2_699, 540], &[3_239]));
        assert!(monarch_agrees(
            &[1_296, 1_944],
            &[1_296, 1_944],
            &[1_296, 1_944]
        ));
        assert!(!monarch_agrees(
            &[1_000, 2_240],
            &[1_296, 1_944],
            &[1_296, 1_944]
        ));
    }

    #[test]
    fn a_detail_blocks_commit_until_every_leg_is_resolved() {
        let mut d = AmazonDetail {
            kind: GroupKind::Order,
            observation_ids: vec!["o".into()],
            currency: "USD".into(),
            payment_minor: 3_240,
            lines: vec![GroupLine {
                order_id: "x".into(),
                date: "2025-10-05".into(),
                asin: "a".into(),
                product: "p".into(),
                department: "d".into(),
                amount_minor: 3_240,
                class: class("household", None, ClassSource::Unruled),
            }],
            legs: Vec::new(),
            home: "household".into(),
            monarch_agrees: None,
        };
        assert_eq!(d.commit_block(), Some("amazon_no_items"));
        d.legs = collapse(&[(3_240, d.lines[0].class.clone())]);
        assert_eq!(d.commit_block(), Some("item_unresolved"));
        assert!(d.flags().contains(&"item_unresolved"));
        d.legs = collapse(&[(3_240, class("dragonfly", Some("C"), ClassSource::Override))]);
        // ADR 0013: another entity's leg commits as a cross-entity charge.
        assert_eq!(d.commit_block(), None);
        assert!(d.flags().contains(&"cross_entity_leg"));
        d.legs = collapse(&[(3_240, class("household", Some("C"), ClassSource::Override))]);
        assert_eq!(d.commit_block(), None);
        assert!(!d.is_split());
        d.monarch_agrees = Some(false);
        assert!(d.flags().contains(&"monarch_split_differs"));
    }
}
