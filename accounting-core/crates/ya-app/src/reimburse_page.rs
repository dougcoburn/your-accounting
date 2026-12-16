//! HTML for the reimbursements and inter-entity account pages (ADR 0013).
//! No JavaScript; every dynamic value goes through esc; writes are POST
//! forms the web layer answers with 303.

use crate::cross_entity::DueAccount;
use crate::html::{esc, hidden, option};
use crate::registry::RegisteredEntity;
use crate::reimburse::{PairAccounts, Reimbursements, Settlement};
use crate::review::PreviewLine;
use crate::review_page::{amount_text, notice_html};

fn lines_table(lines: &[PreviewLine]) -> String {
    let mut out = String::from("<table><thead><tr><th>Entity</th><th>Ledger account</th><th class=\"num\">Debit</th><th class=\"num\">Credit</th></tr></thead><tbody>");
    for line in lines {
        let amount = amount_text(Some(line.amount_minor), Some(&line.currency));
        let (debit, credit) = if line.side == "debit" {
            (amount, String::new())
        } else {
            (String::new(), amount)
        };
        out.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
            esc(&line.group),
            esc(&line.account_name),
            esc(&debit),
            esc(&credit)
        ));
    }
    out.push_str("</tbody></table>");
    out
}

fn finding_text(code: &str) -> &'static str {
    match code {
        "missing_half" => "The other entity's half is missing.",
        "expectation_mismatch" => "The two halves disagree on the inter-entity amount.",
        "unknown_counterpart" => "The other entity is not registered.",
        "claims_unattributed" => "A due-to/due-from line is not attributed to a claim.",
        _ => "Needs a look.",
    }
}

/// The reimbursements page: claims, net positions, half problems, and bank
/// line pairs that may settle claims.
pub fn render_reimbursements(view: &Reimbursements, notice: Option<&str>) -> String {
    let slug = view.entity.slug.as_str();
    let name_of = |s: &str| {
        view.pairs
            .iter()
            .find(|(slug, _, _)| slug == s)
            .map(|(_, name, _)| name.clone())
            .unwrap_or_else(|| {
                if s == slug {
                    view.entity.name.clone()
                } else {
                    s.to_string()
                }
            })
    };
    let mut body = format!("<h1>Reimbursements \u{b7} {}</h1>", esc(&view.entity.name));
    body.push_str(&notice_html(notice));
    body.push_str(&format!(
        "<p class=\"muted\">Claims between entities (ADR 0013). A claim is Open until reimbursements net it to zero. Net positions are for display; nothing posts them. <a href=\"/e/{}/inter-entity\">Inter-entity accounts</a></p>",
        esc(slug)
    ));
    let unresolved: Vec<String> = view
        .pairs
        .iter()
        .filter(|(_, _, ok)| !ok)
        .map(|(_, name, _)| name.clone())
        .collect();
    if !unresolved.is_empty() {
        body.push_str(&format!(
            "<p class=\"warn\">Inter-entity accounts are not set up with: {}.</p>",
            esc(&unresolved.join(", "))
        ));
    }

    body.push_str("<section><h2>Net position</h2>");
    if view.net.is_empty() {
        body.push_str("<p class=\"muted\">No open claims.</p>");
    } else {
        body.push_str("<table><thead><tr><th>Other entity</th><th>Position</th><th class=\"num\">Amount</th></tr></thead><tbody>");
        for (other, currency, net) in &view.net {
            let position = match net.signum() {
                1 => "owes this entity",
                -1 => "is owed by this entity",
                _ => "even",
            };
            body.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td class=\"num\">{}</td></tr>",
                esc(&name_of(other)),
                position,
                esc(&amount_text(Some(net.abs()), Some(currency)))
            ));
        }
        body.push_str("</tbody></table>");
    }
    body.push_str("</section>");

    body.push_str("<section><h2>Claims</h2>");
    if view.claims.is_empty() {
        body.push_str("<p class=\"muted\">No claims yet. Book a line to another entity on the review page to open one.</p>");
    } else {
        body.push_str("<table><thead><tr><th>Opened</th><th>Other entity</th><th>Direction</th><th>Claim</th><th class=\"num\">Original</th><th class=\"num\">Open</th><th>Status</th></tr></thead><tbody>");
        for claim in &view.claims {
            body.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td><code>{}</code></td><td class=\"num\">{}</td><td class=\"num\">{}</td><td>{}</td></tr>",
                esc(&claim.opened_date),
                esc(&name_of(&claim.counterpart)),
                if claim.direction == "receivable" { "Due from" } else { "Due to" },
                esc(&claim.instance),
                esc(&amount_text(Some(claim.original_minor), Some(&claim.currency))),
                esc(&amount_text(Some(claim.remaining_minor), Some(&claim.currency))),
                if claim.status() == "open" { "Open" } else { "Completed" }
            ));
        }
        body.push_str("</tbody></table>");
    }
    body.push_str("</section>");

    if !view.findings.is_empty() {
        body.push_str("<section><h2>Halves to fix</h2><table><thead><tr><th>Claim</th><th>Other entity</th><th>Problem</th></tr></thead><tbody>");
        for finding in &view.findings {
            body.push_str(&format!(
                "<tr><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                esc(&finding.instance),
                esc(&name_of(&finding.counterpart)),
                esc(finding_text(finding.code))
            ));
        }
        body.push_str("</tbody></table>");
        if view.findings.iter().any(|f| f.writable) {
            body.push_str(&format!(
                "<form method=\"post\" action=\"/e/{}/reimbursements/halves\"><button>Write the missing halves</button> <span class=\"muted\">From the spec stored with this entity's half.</span></form>",
                esc(slug)
            ));
        }
        body.push_str("</section>");
    }

    body.push_str("<section><h2>Reimbursements to review</h2><p class=\"muted\">A bank outflow in the entity that owes and an inflow in the entity owed: same amount, within 7 days, at most the open claims. Review shows both halves before commit.</p>");
    if view.candidates.is_empty() {
        body.push_str("<p class=\"muted\">None found among unassigned bank lines.</p>");
    } else {
        body.push_str("<table><thead><tr><th>Pays</th><th>Paid</th><th>Out</th><th>In</th><th class=\"num\">Amount</th><th></th></tr></thead><tbody>");
        for candidate in &view.candidates {
            body.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td><td><a href=\"/e/{}/reimbursements/settle?key={}\">Review</a></td></tr>",
                esc(&name_of(&candidate.debtor)),
                esc(&name_of(&candidate.creditor)),
                esc(&candidate.debtor_date),
                esc(&candidate.creditor_date),
                esc(&amount_text(Some(candidate.amount_minor), Some(&candidate.currency))),
                esc(slug),
                esc(&candidate.key)
            ));
        }
        body.push_str("</tbody></table>");
    }
    body.push_str("</section>");
    body
}

/// One reimbursement: both halves and the claims it pays, then Commit.
pub fn render_settlement(slug: &str, view: &Settlement, notice: Option<&str>) -> String {
    let mut body = format!(
        "<h1>Reimbursement \u{b7} {} pays {}</h1>",
        esc(&view.debtor.name),
        esc(&view.creditor.name)
    );
    body.push_str(&notice_html(notice));
    body.push_str(&format!(
        "<section><h2>Claims paid (oldest first)</h2><p>{} in total.</p><table><thead><tr><th>Claim</th><th class=\"num\">Paid</th></tr></thead><tbody>",
        esc(&amount_text(Some(view.amount_minor), Some(&view.currency)))
    ));
    for (instance, amount) in &view.allocations {
        body.push_str(&format!(
            "<tr><td><code>{}</code></td><td class=\"num\">{}</td></tr>",
            esc(instance),
            esc(&amount_text(Some(*amount), Some(&view.currency)))
        ));
    }
    body.push_str("</tbody></table></section>");
    body.push_str("<section><h2>Journal preview: both halves</h2>");
    body.push_str(&lines_table(&view.lines));
    body.push_str("</section>");
    body.push_str(&format!(
        "<section><form method=\"post\" action=\"/e/{}/reimbursements/settle\">{}{}{}<button>Commit both halves</button></form></section>",
        esc(slug),
        hidden("key", &view.key),
        hidden("drev", &view.debtor_revision.to_string()),
        hidden("crev", &view.creditor_revision.to_string())
    ));
    body.push_str(&format!(
        "<p><a href=\"/e/{}/reimbursements\">Back to reimbursements</a></p>",
        esc(slug)
    ));
    body
}

fn due_text(due: &DueAccount) -> String {
    match due {
        DueAccount::Saved(_, name) => format!("{name} (saved)"),
        DueAccount::Named(_, name) => format!("{name} (by name)"),
        DueAccount::Invalid => "saved account is gone or the wrong kind".to_string(),
        DueAccount::Missing => "not set up".to_string(),
    }
}

/// Inter-entity accounts: per other entity, this entity's due-from
/// (receivable) and due-to (payable), and how the other side resolves.
pub fn render_pairs(
    entity: &RegisteredEntity,
    rows: &[PairAccounts],
    notice: Option<&str>,
) -> String {
    let slug = entity.slug.as_str();
    let mut body = format!(
        "<h1>Inter-entity accounts \u{b7} {}</h1>",
        esc(&entity.name)
    );
    body.push_str(&notice_html(notice));
    body.push_str("<p class=\"muted\">Each pair of entities needs, in each entity's books, a due-from account (a receivable: what the other entity owes) and a due-to account (a payable: what it is owed). Saved choices win; otherwise an account named \u{201c}Due from &lt;entity&gt;\u{201d} or \u{201c}Due to &lt;entity&gt;\u{201d} is used. Commit refuses until both entities resolve.</p>");
    if rows.is_empty() {
        body.push_str("<p class=\"muted\">No other entity is registered.</p>");
    }
    for row in rows {
        let other = &row.counterpart;
        body.push_str(&format!(
            "<section><h2>With {}</h2><table><tbody><tr><th>This entity: due from</th><td>{}</td></tr><tr><th>This entity: due to</th><td>{}</td></tr><tr><th>{}: due from this entity</th><td>{}</td></tr><tr><th>{}: due to this entity</th><td>{}</td></tr></tbody></table>",
            esc(&other.name),
            esc(&due_text(&other.due_from)),
            esc(&due_text(&other.due_to)),
            esc(&other.name),
            esc(&due_text(&other.their_due_from)),
            esc(&other.name),
            esc(&due_text(&other.their_due_to))
        ));
        let mut from = option("", "(pick one)", other.due_from.id().is_none());
        for (id, name) in &row.receivables {
            from.push_str(&option(id, name, other.due_from.id() == Some(id.as_str())));
        }
        let mut to = option("", "(pick one)", other.due_to.id().is_none());
        for (id, name) in &row.payables {
            to.push_str(&option(id, name, other.due_to.id() == Some(id.as_str())));
        }
        body.push_str(&format!(
            "<div class=\"row\"><form method=\"post\" action=\"/e/{}/inter-entity\">{}<label><span>Due from</span><select name=\"due_from\">{}</select></label><label><span>Due to</span><select name=\"due_to\">{}</select></label><button>Save</button></form><form method=\"post\" action=\"/e/{}/inter-entity/create\">{}<button class=\"alt\">Create \u{201c}Due from/Due to {}\u{201d} here</button></form></div>",
            esc(slug),
            hidden("counterpart", &other.slug),
            from,
            to,
            esc(slug),
            hidden("counterpart", &other.slug),
            esc(&other.name)
        ));
        if other.their_due_from.id().is_none() || other.their_due_to.id().is_none() {
            body.push_str(&format!(
                "<p class=\"warn\">{} also needs its accounts toward this entity: <a href=\"/e/{}/inter-entity\">open its page</a>.</p>",
                esc(&other.name),
                esc(&other.slug)
            ));
        }
        body.push_str("</section>");
    }
    body.push_str(&format!(
        "<p><a href=\"/e/{}/reimbursements\">Reimbursements</a></p>",
        esc(slug)
    ));
    body
}
