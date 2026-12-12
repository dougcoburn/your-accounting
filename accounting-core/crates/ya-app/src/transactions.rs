//! Read-only imported-observation list for `ya serve`. GET only. No
//! descriptions or amounts are logged.

use accounting_kernel::v2::{
    FinancialAccountRow, Kernel, ObservationListRow, ObservationMonthCount, ObservationPage,
    WorklistCounts,
};

use crate::error::AppError;
use crate::html::esc;
use crate::scan_detail::money;

/// Default (and maximum) rows on one page.
pub const PAGE_SIZE: u32 = 200;

#[derive(Debug, Clone, Default)]
pub struct TransactionFilter {
    pub account: Option<String>,
    pub month: Option<String>,
    pub page: u32,
}

impl TransactionFilter {
    /// Query string (`account`, `month=YYYY-MM`, `page`). Unknown or empty
    /// values are ignored. `page` starts at 1.
    pub fn from_query(query: &[(String, String)]) -> Self {
        let mut filter = Self {
            page: 1,
            ..Self::default()
        };
        for (key, value) in query {
            let value = value.trim();
            match key.as_str() {
                "account" if is_account_id(value) => filter.account = Some(value.to_string()),
                "month" if is_month(value) => filter.month = Some(value.to_string()),
                "page" => {
                    if let Ok(page) = value.parse::<u32>() {
                        if page >= 1 {
                            filter.page = page;
                        }
                    }
                }
                _ => {}
            }
        }
        filter
    }

    pub fn offset(&self) -> u32 {
        self.page.saturating_sub(1).saturating_mul(PAGE_SIZE)
    }

    /// The same filters as a query string, with an optional page override.
    pub fn query(&self, page: Option<u32>) -> String {
        let mut parts = Vec::new();
        if let Some(account) = &self.account {
            parts.push(format!("account={account}"));
        }
        if let Some(month) = &self.month {
            parts.push(format!("month={month}"));
        }
        let page = page.unwrap_or(self.page);
        if page > 1 {
            parts.push(format!("page={page}"));
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("?{}", parts.join("&"))
        }
    }
}

fn is_month(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return false;
    }
    let Ok(year) = value[..4].parse::<u32>() else {
        return false;
    };
    let Ok(month) = value[5..].parse::<u32>() else {
        return false;
    };
    year >= 1000 && (1..=12).contains(&month)
}

fn is_account_id(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J'..=b'K' | b'M' | b'N' | b'P'..=b'T' | b'V'..=b'Z'))
}

/// Source label for a feed kind. Unknown kinds are shown as-is.
pub fn source_label(kind: &str) -> &str {
    match kind {
        "bankstmt_json" => "statement",
        "monarch_csv" => "Monarch",
        "manual" => "manual",
        other => other,
    }
}

/// Load one page. An account id that is not this entity's is treated as
/// matching nothing (empty list, no months).
pub fn load(
    kernel: &Kernel,
    filter: &TransactionFilter,
) -> Result<(ObservationPage, Vec<FinancialAccountRow>), AppError> {
    let accounts = kernel.list_financial_accounts()?;
    let account = filter.account.as_deref().and_then(|id| {
        accounts
            .iter()
            .any(|account| account.id == id)
            .then_some(id)
    });
    // A typo or a stale link names no account here: show nothing, not everything.
    if filter.account.is_some() && account.is_none() {
        return Ok((
            ObservationPage {
                items: Vec::new(),
                total: 0,
                months: Vec::new(),
            },
            accounts,
        ));
    }
    let page =
        kernel.list_observations(account, filter.month.as_deref(), PAGE_SIZE, filter.offset())?;
    Ok((page, accounts))
}

pub fn render(
    slug: &str,
    entity_name: &str,
    filter: &TransactionFilter,
    page: &ObservationPage,
    accounts: &[FinancialAccountRow],
    worklist: WorklistCounts,
) -> String {
    let mut body = format!("<h1>{} · Imported transactions</h1>", esc(entity_name));
    body.push_str(
        "<p class=\"muted\">Source rows imported from statements or Monarch, with current amounts and dates. \
This page is read-only: nothing is edited, voided or posted here.</p>",
    );
    body.push_str(&format!(
        "<p>Worklist: {} unreviewed, {} interpreted, {} reconciled. Hint-feed rows are not included. \
<a href=\"/e/{}/worklist\">Worklist strip</a></p>",
        worklist.unreviewed, worklist.interpreted, worklist.reconciled, esc(slug)
    ));
    body.push_str(&filter_form(slug, filter, accounts));
    body.push_str(&month_nav(slug, filter, &page.months));
    body.push_str(&summary(filter, page));
    body.push_str(&rows_table(&page.items));
    body.push_str(&pager(slug, filter, page.total));
    body
}

fn filter_form(slug: &str, filter: &TransactionFilter, accounts: &[FinancialAccountRow]) -> String {
    let mut options = option("", "All accounts", filter.account.is_none());
    for account in accounts {
        let label = match &account.last4 {
            Some(last4) => format!("{} (…{last4})", account.name),
            None => account.name.clone(),
        };
        let selected = filter.account.as_deref() == Some(account.id.as_str());
        options.push_str(&option(&account.id, &label, selected));
    }
    format!(
        "<form method=\"get\" action=\"/e/{}/transactions\" class=\"filters\">\
<label><span>Account</span><select name=\"account\">{options}</select></label>\
<label><span>Month</span><input type=\"month\" name=\"month\" value=\"{}\"></label>\
<button>Show</button></form>",
        esc(slug),
        esc(filter.month.as_deref().unwrap_or(""))
    )
}

fn option(value: &str, label: &str, selected: bool) -> String {
    crate::html::option(value, label, selected)
}

fn month_nav(slug: &str, filter: &TransactionFilter, months: &[ObservationMonthCount]) -> String {
    if months.is_empty() {
        return String::new();
    }
    let mut out = String::from("<p class=\"muted\">By month:");
    for item in months {
        let mut target = filter.clone();
        target.month = Some(item.month.clone());
        target.page = 1;
        let href = format!("/e/{}/transactions{}", esc(slug), target.query(None));
        if filter.month.as_deref() == Some(item.month.as_str()) {
            out.push_str(&format!(
                " <a class=\"on\" href=\"{}\">{} ({})</a>",
                href,
                esc(&item.month),
                item.count
            ));
        } else {
            out.push_str(&format!(
                " <a href=\"{}\">{} ({})</a>",
                href,
                esc(&item.month),
                item.count
            ));
        }
    }
    if filter.month.is_some() {
        let mut all = filter.clone();
        all.month = None;
        all.page = 1;
        out.push_str(&format!(
            " <a href=\"/e/{}/transactions{}\">All months</a>",
            esc(slug),
            all.query(None)
        ));
    }
    out.push_str("</p>");
    out
}

fn summary(filter: &TransactionFilter, page: &ObservationPage) -> String {
    if page.total == 0 {
        return "<p class=\"muted\">No imported transactions match this filter.</p>".to_string();
    }
    let start = u64::from(filter.offset()) + 1;
    let end = start - 1 + page.items.len() as u64;
    format!(
        "<p class=\"muted\">Showing {start}–{end} of {}.</p>",
        page.total
    )
}

fn rows_table(items: &[ObservationListRow]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut rows = String::new();
    for item in items {
        let posted = item
            .posted_date
            .as_deref()
            .map(esc)
            .unwrap_or_else(|| "—".to_string());
        let amount = signed_amount(item);
        let description = if item.description.is_empty() {
            "<span class=\"muted\">—</span>".to_string()
        } else {
            esc(&item.description)
        };
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td><td>{}</td><td>{}</td></tr>",
            esc(&item.occurred_date),
            posted,
            account_cell(item),
            description,
            esc(&amount),
            esc(source_label(&item.feed_kind)),
            state_cell(item)
        ));
    }
    format!(
        "<table><tr><th>Occurred</th><th>Posted</th><th>Account</th><th>Description</th>\
<th>Amount</th><th>Source</th><th>State</th></tr>{rows}</table>"
    )
}

fn signed_amount(item: &ObservationListRow) -> String {
    let signed = match item.direction.as_str() {
        "outflow" => -item.amount_minor,
        _ => item.amount_minor,
    };
    let value = money(signed);
    if item.currency == "USD" {
        value
    } else {
        format!("{value} {}", item.currency)
    }
}

fn account_cell(item: &ObservationListRow) -> String {
    if let Some(name) = &item.account_name {
        match &item.account_last4 {
            Some(last4) => format!("{} (…{})", esc(name), esc(last4)),
            None => esc(name),
        }
    } else if let Some(role) = &item.cross_check_role {
        format!("<span class=\"muted\">{}</span>", esc(role))
    } else {
        "—".to_string()
    }
}

fn state_cell(item: &ObservationListRow) -> String {
    if let Some(reason) = &item.void_reason {
        let reason = match reason.as_str() {
            "extraction_error" => "extraction error",
            other => other,
        };
        format!(
            "<span class=\"skip\">Voided</span> <span class=\"muted\">{}</span>",
            esc(reason)
        )
    } else if item.revision_count > 0 {
        let snapshots = item.revision_count + 1;
        format!(
            "<span class=\"warn\">Revised</span> <span class=\"muted\">current of {snapshots} snapshots</span>"
        )
    } else {
        "<span class=\"ok\">Current</span>".to_string()
    }
}

fn pager(slug: &str, filter: &TransactionFilter, total: i64) -> String {
    let size = i64::from(PAGE_SIZE);
    let pages = ((total + size - 1) / size).max(1);
    if pages <= 1 {
        return String::new();
    }
    let mut out = String::from("<p class=\"muted\">");
    if filter.page > 1 {
        out.push_str(&format!(
            "<a href=\"/e/{}/transactions{}\">Newer</a>",
            esc(slug),
            filter.query(Some(filter.page - 1))
        ));
    } else {
        out.push_str("Newer");
    }
    out.push_str(" · ");
    if i64::from(filter.page) < pages {
        out.push_str(&format!(
            "<a href=\"/e/{}/transactions{}\">Older</a>",
            esc(slug),
            filter.query(Some(filter.page + 1))
        ));
    } else {
        out.push_str("Older");
    }
    out.push_str("</p>");
    out
}

/// A link from the accounts page to this list, filtered to one account.
pub fn account_link(slug: &str, account_id: &str) -> String {
    format!(
        "<a href=\"/e/{}/transactions?account={}\">Imported transactions</a>",
        esc(slug),
        esc(account_id)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_round_trips_and_rejects_junk() {
        let filter = TransactionFilter::from_query(&[
            ("account".into(), "01ARZ3NDEKTSV4RRFFQ69GACCT".into()),
            ("month".into(), "2025-06".into()),
            ("page".into(), "3".into()),
            ("month".into(), "2025-13".into()),
        ]);
        assert_eq!(
            filter.account.as_deref(),
            Some("01ARZ3NDEKTSV4RRFFQ69GACCT")
        );
        assert_eq!(filter.month.as_deref(), Some("2025-06"));
        assert_eq!(filter.page, 3);
        assert_eq!(
            filter.query(None),
            "?account=01ARZ3NDEKTSV4RRFFQ69GACCT&month=2025-06&page=3"
        );
        assert!(
            TransactionFilter::from_query(&[("account".into(), "not-an-id".into())])
                .account
                .is_none()
        );
        assert!(
            TransactionFilter::from_query(&[("month".into(), "25-6".into())])
                .month
                .is_none()
        );
    }

    #[test]
    fn source_labels() {
        assert_eq!(source_label("bankstmt_json"), "statement");
        assert_eq!(source_label("monarch_csv"), "Monarch");
        assert_eq!(source_label("manual"), "manual");
    }
}
