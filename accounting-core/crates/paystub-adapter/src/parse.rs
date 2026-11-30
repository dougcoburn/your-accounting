//! `pdftotext -layout` text of an ADP Workforce Now "Earnings Statement"
//! into printed stubs. One stub per "Earnings Statement" title; amounts are
//! read from the trailing numeric tokens of each row, never from fixed
//! character columns (they shift with digit width).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{PaystubError, Section};

pub const TEMPLATE: &str = "adp_workforce_now_earnings_statement";
const TITLE: &str = "Earnings Statement";

/// True when the text carries this template's signature: the title, the
/// header trio and the distinctive section headers.
pub fn looks_like_paystub(text: &str) -> bool {
    let has_title = text
        .lines()
        .any(|line| clean(line).trim_start().starts_with(TITLE));
    has_title
        && [
            "Pay Date:",
            "Period Start:",
            "Period End:",
            "W/H Taxes",
            "Net Pay",
        ]
        .iter()
        .all(|needle| text.contains(needle))
}

/// One printed line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrintedLine {
    pub section: Section,
    /// The label as printed (spaces collapsed).
    pub label: String,
    /// The label without the employer-paid `*` and filing-status suffix;
    /// this is what the label map matches.
    pub base_label: String,
    /// Filing-status suffix such as `M` or `S/0`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filing_status: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub memo_only: bool,
    pub current_minor: Option<i64>,
    pub ytd_minor: Option<i64>,
    /// Earnings: rate and hours/units when printed. Accruals: YTD taken
    /// and available. In hundredths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra: Vec<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_last4: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Totals {
    pub current_minor: Option<i64>,
    pub ytd_minor: Option<i64>,
}

/// One stub as printed. Employer name, address, employee name, company
/// code, employee number and department are read only to build `identity`
/// and are not kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrintedStub {
    pub template: String,
    /// 1-based page (stub position) in the file.
    #[serde(skip)]
    pub page: usize,
    /// sha256 hex of template, company code, employee number, pay date and
    /// voucher: the same paycheck in any file has the same identity.
    pub identity: String,
    pub pay_date: String,
    pub period_start: String,
    pub period_end: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processed_on: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pay_basis: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voucher: Option<String>,
    pub gross: Totals,
    pub net: Totals,
    pub lines: Vec<PrintedLine>,
    /// Rows that could not be read as a labelled amount line (count only).
    pub unreadable_rows: u32,
}

impl PrintedStub {
    /// sha256 hex of the printed content (not the page position).
    pub fn content_hash(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        hex(&Sha256::digest(&json))
    }

    pub fn lines_in(&self, section: Section) -> impl Iterator<Item = &PrintedLine> {
        self.lines
            .iter()
            .filter(move |line| line.section == section)
    }
}

/// sha256 hex of `bytes` (for example a whole PDF).
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn clean(line: &str) -> &str {
    line.trim_start_matches('\u{c}')
}

/// `-12.34`, `12.34`, `$1,234.56`, `(12.34)`, `12.34-` -> hundredths.
pub fn amount(token: &str) -> Option<i64> {
    let (negative, body) = match token.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) => (true, inner),
        None => match (token.strip_prefix('-'), token.strip_suffix('-')) {
            (Some(inner), _) => (true, inner),
            (None, Some(inner)) => (true, inner),
            (None, None) => (false, token),
        },
    };
    let body = body.strip_prefix('$').unwrap_or(body).replace(',', "");
    let (whole, cents) = body.split_once('.')?;
    if whole.is_empty()
        || cents.len() != 2
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !cents.bytes().all(|b| b.is_ascii_digit())
        || whole.len() > 12
    {
        return None;
    }
    let value = whole.parse::<i64>().ok()? * 100 + cents.parse::<i64>().ok()?;
    Some(if negative { -value } else { value })
}

/// `M/D/YYYY` or `MM/DD/YYYY` -> `YYYY-MM-DD`.
pub fn date(token: &str) -> Option<String> {
    let mut parts = token.split('/');
    let (m, d, y) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some()
        || y.len() != 4
        || m.is_empty()
        || d.is_empty()
        || m.len() > 2
        || d.len() > 2
    {
        return None;
    }
    let (m, d, y): (u32, u32, u32) = (m.parse().ok()?, d.parse().ok()?, y.parse().ok()?);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        _ => return None,
    };
    (1..=days)
        .contains(&d)
        .then(|| format!("{y:04}-{m:02}-{d:02}"))
}

/// The whitespace token after `label` on any line of the stub.
fn after<'a>(lines: &[&'a str], label: &str) -> Option<&'a str> {
    lines.iter().find_map(|line| {
        let at = line.find(label)?;
        line[at + label.len()..].split_whitespace().next()
    })
}

struct Row {
    label: String,
    numbers: Vec<i64>,
    last4: Option<String>,
    memo_only: bool,
    voucher: Option<String>,
}

fn row(line: &str) -> Row {
    let mut text = line.to_string();
    let mut voucher = None;
    if let Some(at) = text.find("Voucher No.") {
        voucher = text[at + "Voucher No.".len()..]
            .split_whitespace()
            .next()
            .map(str::to_string);
        text.truncate(at);
    }
    let mut memo_only = false;
    if let Some(at) = text.find("*Memo Only") {
        memo_only = true;
        text.truncate(at);
    }
    let mut last4 = None;
    if let Some(at) = text.find("A/C:") {
        last4 = account_last4(&text[at + 4..]);
        text.truncate(at);
    }
    // A lone `$` (a currency column printed apart from the amount) is not a
    // label word; a trailing percent (a split's percent column) is not an
    // amount and must not stop the amounts from being read.
    let mut tokens: Vec<&str> = text
        .split_whitespace()
        .filter(|token| *token != "$")
        .collect();
    while tokens.last().is_some_and(|token| token.ends_with('%')) {
        tokens.pop();
    }
    let mut numbers = Vec::new();
    while let Some(value) = tokens.last().and_then(|token| amount(token)) {
        numbers.push(value);
        tokens.pop();
    }
    numbers.reverse();
    Row {
        label: tokens.join(" "),
        numbers,
        last4,
        memo_only,
        voucher,
    }
}

/// The last 4 digits after `A/C:`, masked or not: `1111`, `xxxx1111`,
/// `****1111`, ` ...1111`. Fewer than 4 digits is no last 4.
fn account_last4(rest: &str) -> Option<String> {
    let token = rest
        .split_whitespace()
        .take(2)
        .find(|token| token.bytes().any(|b| b.is_ascii_digit()))?;
    let digits: Vec<char> = token.chars().filter(char::is_ascii_digit).collect();
    (digits.len() >= 4).then(|| digits[digits.len() - 4..].iter().collect())
}

/// Split the employer-paid marker and a filing-status suffix off a label.
fn base_label(label: &str) -> (String, Option<String>) {
    let mut base = label.trim();
    if let Some(stripped) = base.strip_suffix('*') {
        if !stripped.ends_with('*') {
            base = stripped.trim_end();
        }
    }
    if let Some(open) = base.rfind('(') {
        if let Some(inner) = base[open + 1..].strip_suffix(')') {
            if !inner.is_empty() && !inner.eq_ignore_ascii_case("hours") && inner.len() <= 12 {
                return (base[..open].trim_end().to_string(), Some(inner.to_string()));
            }
        }
    }
    (base.to_string(), None)
}

fn money(section: Section, row: &Row) -> PrintedLine {
    let (base, filing_status) = base_label(&row.label);
    let n = row.numbers.len();
    let (current, ytd, extra) = match n {
        0 => (None, None, Vec::new()),
        1 => (None, Some(row.numbers[0]), Vec::new()),
        _ => (
            Some(row.numbers[n - 2]),
            Some(row.numbers[n - 1]),
            row.numbers[..n - 2].to_vec(),
        ),
    };
    PrintedLine {
        section,
        label: row.label.clone(),
        base_label: base,
        filing_status,
        memo_only: row.memo_only,
        current_minor: current,
        ytd_minor: ytd,
        extra,
        account_last4: row.last4.clone(),
    }
}

fn accrual(row: &Row) -> PrintedLine {
    let (current, ytd, extra) = match row.numbers.as_slice() {
        [ytd, taken, available] => (None, Some(*ytd), vec![*taken, *available]),
        [current, ytd, taken, available] => (Some(*current), Some(*ytd), vec![*taken, *available]),
        other => (None, None, other.to_vec()),
    };
    PrintedLine {
        section: Section::Accrual,
        label: row.label.clone(),
        base_label: row.label.clone(),
        filing_status: None,
        memo_only: false,
        current_minor: current,
        ytd_minor: ytd,
        extra,
        account_last4: None,
    }
}

fn header_date(
    lines: &[&str],
    label: &'static str,
    field: &'static str,
) -> Result<String, PaystubError> {
    after(lines, label)
        .and_then(date)
        .ok_or(PaystubError::Header { field })
}

fn stub(page: usize, lines: &[&str]) -> Result<PrintedStub, PaystubError> {
    let pay_date = header_date(lines, "Pay Date:", "pay_date")?;
    let period_start = header_date(lines, "Period Start:", "period_start")?;
    let period_end = header_date(lines, "Period End:", "period_end")?;
    let company = after(lines, "Company:").unwrap_or("");
    let employee = after(lines, "Emp #:").unwrap_or("");
    let pay_basis = lines.iter().find_map(|line| {
        let at = line.find("Pay Basis:")?;
        let value = line[at + "Pay Basis:".len()..].trim();
        (!value.is_empty()).then(|| value.to_string())
    });
    let processed_on = lines.iter().find_map(|line| {
        let at = line.find("accurate as of processing")?;
        let mut words = line[at + "accurate as of processing".len()..].split_whitespace();
        let day = date(words.next()?)?;
        let time = words.next()?;
        let (h, m) = time.split_once(':')?;
        let (mut h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
        match words.next().map(str::to_ascii_lowercase).as_deref() {
            Some("pm") if h < 12 => h += 12,
            Some("am") if h == 12 => h = 0,
            Some("am") | Some("pm") => {}
            _ => return None,
        }
        (h < 24 && m < 60).then(|| format!("{day}T{h:02}:{m:02}:00"))
    });

    let mut section: Option<Section> = None;
    let mut gross = Totals {
        current_minor: None,
        ytd_minor: None,
    };
    let mut net = Totals {
        current_minor: None,
        ytd_minor: None,
    };
    let mut voucher = None;
    let mut out = Vec::new();
    let mut unreadable = 0;
    let mut seen_body = false;
    // A row pdftotext wrapped: its label alone on one line and its amounts
    // (with no label) on the next, in either order.
    let mut pending_label: Option<String> = None;
    let mut orphan: Option<Row> = None;
    for raw in lines {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("**") {
            continue;
        }
        let header = matches!(
            line,
            "Earnings" | "W/H Taxes" | "Deductions" | "Net Pay Distribution"
        ) || line.starts_with("Employee Benefits");
        if header {
            unreadable += u32::from(pending_label.take().is_some());
            unreadable += u32::from(orphan.take().is_some());
        }
        match line {
            "Earnings" => {
                section = Some(Section::Earnings);
                seen_body = true;
                continue;
            }
            "W/H Taxes" => {
                section = Some(Section::Taxes);
                continue;
            }
            "Deductions" => {
                section = Some(Section::Deductions);
                continue;
            }
            "Net Pay Distribution" => {
                section = Some(Section::Distribution);
                continue;
            }
            _ => {}
        }
        if line.starts_with("Employee Benefits") {
            section = Some(Section::EmployerPaid);
            continue;
        }
        if !seen_body || (line.contains("Current Period") && line.contains("Year To Date")) {
            continue;
        }
        let mut parsed = row(line);
        if parsed.numbers.is_empty() && parsed.label.is_empty() && parsed.last4.is_some() {
            // `A/C:####` (a smaller font) pushed onto its own line.
            match out.last_mut() {
                Some(
                    previous @ PrintedLine {
                        section: Section::Distribution,
                        account_last4: None,
                        ..
                    },
                ) => {
                    previous.account_last4 = parsed.last4;
                }
                _ => unreadable += 1,
            }
            continue;
        }
        if parsed.numbers.is_empty() && !parsed.label.is_empty() && section.is_some() {
            if let Some(mut amounts) = orphan.take() {
                amounts.label = parsed.label;
                if amounts.last4.is_none() {
                    amounts.last4 = parsed.last4;
                }
                parsed = amounts;
            } else {
                pending_label = Some(match pending_label.take() {
                    Some(start) => format!("{start} {}", parsed.label),
                    None => parsed.label,
                });
                continue;
            }
        } else if !parsed.numbers.is_empty() && parsed.label.is_empty() && section.is_some() {
            match pending_label.take() {
                Some(label) => parsed.label = label,
                None => {
                    unreadable += u32::from(orphan.replace(parsed).is_some());
                    continue;
                }
            }
        } else {
            unreadable += u32::from(pending_label.take().is_some());
            unreadable += u32::from(orphan.take().is_some());
        }
        if parsed.label == "Gross Pay" {
            gross = totals(&parsed);
            continue;
        }
        if parsed.label == "Net Pay" {
            net = totals(&parsed);
            voucher = parsed.voucher.clone();
            section = None;
            continue;
        }
        let Some(current_section) = section else {
            unreadable += 1;
            continue;
        };
        if parsed.label.is_empty() || parsed.numbers.is_empty() {
            unreadable += 1;
            continue;
        }
        let line = match current_section {
            Section::EmployerPaid if parsed.memo_only => money(Section::EmployerPaid, &parsed),
            Section::EmployerPaid
                if parsed.label.contains("(Hours)") || parsed.numbers.len() >= 3 =>
            {
                accrual(&parsed)
            }
            Section::EmployerPaid => money(Section::Other, &parsed),
            other => money(other, &parsed),
        };
        out.push(line);
    }
    unreadable += u32::from(pending_label.is_some()) + u32::from(orphan.is_some());
    if gross.current_minor.is_none() {
        return Err(PaystubError::Header { field: "gross_pay" });
    }
    if net.current_minor.is_none() {
        return Err(PaystubError::Header { field: "net_pay" });
    }
    let identity = {
        let mut hasher = Sha256::new();
        for part in [
            TEMPLATE,
            company,
            employee,
            &pay_date,
            voucher.as_deref().unwrap_or(&period_end),
        ] {
            hasher.update(part.as_bytes());
            hasher.update([0u8]);
        }
        hex(&hasher.finalize())
    };
    Ok(PrintedStub {
        template: TEMPLATE.to_string(),
        page,
        identity,
        pay_date,
        period_start,
        period_end,
        processed_on,
        pay_basis,
        voucher,
        gross,
        net,
        lines: out,
        unreadable_rows: unreadable,
    })
}

fn totals(row: &Row) -> Totals {
    let n = row.numbers.len();
    match n {
        0 => Totals {
            current_minor: None,
            ytd_minor: None,
        },
        1 => Totals {
            current_minor: Some(row.numbers[0]),
            ytd_minor: None,
        },
        _ => Totals {
            current_minor: Some(row.numbers[n - 2]),
            ytd_minor: Some(row.numbers[n - 1]),
        },
    }
}

/// Every stub in the text, in file order (usually newest first).
pub fn parse_stubs(text: &str) -> Result<Vec<PrintedStub>, PaystubError> {
    let lines: Vec<&str> = text.lines().map(clean).collect();
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.trim_start().starts_with(TITLE))
        .map(|(at, _)| at)
        .collect();
    if starts.is_empty() {
        return Err(PaystubError::NotAPaystub);
    }
    let mut stubs = Vec::with_capacity(starts.len());
    for (index, start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(lines.len());
        stubs.push(stub(index + 1, &lines[*start..end]).map_err(|err| err.on_page(index + 1))?);
    }
    Ok(stubs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_and_dates() {
        assert_eq!(amount("8000.00"), Some(800_000));
        assert_eq!(amount("-40.00"), Some(-4_000));
        assert_eq!(amount("$1,234.56"), Some(123_456));
        assert_eq!(amount("12.34-"), Some(-1_234));
        assert_eq!(account_last4("xxxx1111"), Some("1111".to_string()));
        assert_eq!(account_last4(" ****2222 "), Some("2222".to_string()));
        assert_eq!(account_last4("12"), None);
        assert_eq!(amount("(1.50)"), Some(-150));
        assert_eq!(amount("1002DD"), None);
        assert_eq!(amount("1"), None);
        assert_eq!(amount("1.5"), None);
        assert_eq!(date("6/12/2024").as_deref(), Some("2024-06-12"));
        assert_eq!(date("06/28/2024").as_deref(), Some("2024-06-28"));
        assert_eq!(date("02/30/2024"), None);
        assert_eq!(date("2024-06-28"), None);
    }

    #[test]
    fn rows_split_label_amounts_and_trailers() {
        let r = row("Direct Dep. Distribution 2      1800.00    19800.00 A/C:3333");
        assert_eq!(r.label, "Direct Dep. Distribution 2");
        assert_eq!(r.numbers, vec![180_000, 1_980_000]);
        assert_eq!(r.last4.as_deref(), Some("3333"));
        let r = row("Net Pay    5555.00    53410.00 Voucher No. 1002DD");
        assert_eq!(r.voucher.as_deref(), Some("1002DD"));
        assert_eq!(r.numbers.len(), 2);
        let r = row("ER HSA Family *     350.00      3850.00 *Memo Only");
        assert!(r.memo_only);
        assert_eq!(r.label, "ER HSA Family *");
        assert_eq!(
            base_label("ER HSA Family *"),
            ("ER HSA Family".to_string(), None)
        );
        assert_eq!(
            base_label("Example State W/H(S/0)"),
            ("Example State W/H".to_string(), Some("S/0".to_string()))
        );
        assert_eq!(base_label("Flex PTO ** (Hours)").1, None);
    }

    #[test]
    fn signature() {
        assert!(!looks_like_paystub("Statement period\nBeginning balance"));
    }
}
