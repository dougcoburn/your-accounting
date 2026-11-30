//! Classify printed lines with the label map, check the stub, and build
//! the `paycheck_gross_to_net` input.

use serde::Serialize;

use crate::labels::LabelMap;
use crate::parse::{PrintedLine, PrintedStub};
use crate::Section;

/// A warning or issue about a stub. Issues mean the stub does not add up;
/// warnings mean something needs the owner (an unmapped label, a gap).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `current` or `ytd`, for an arithmetic check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_minor: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub printed_minor: Option<i64>,
    /// 1-based stub positions a cross-stub finding refers to.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pages: Vec<usize>,
    pub explanation: String,
}

impl Finding {
    fn new(code: &'static str, explanation: impl Into<String>) -> Self {
        Self {
            code,
            section: None,
            label: None,
            column: None,
            expected_minor: None,
            printed_minor: None,
            pages: Vec::new(),
            explanation: explanation.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckedLine {
    #[serde(flatten)]
    pub line: PrintedLine,
    /// The recipe role, or `None` when the label map does not know it.
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Amount {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filing_status: Option<String>,
    pub amount_minor: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ytd_minor: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DepositLeg {
    pub label: String,
    pub account_last4: Option<String>,
    pub amount_minor: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ytd_minor: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct YearToDate {
    pub gross_minor: Option<i64>,
    pub taxes_minor: Option<i64>,
    pub deductions_minor: Option<i64>,
    pub net_pay_minor: Option<i64>,
    pub pre_tax_401k_minor: i64,
    pub roth_401k_minor: i64,
    pub hsa_employee_minor: i64,
    pub hsa_employer_minor: i64,
}

/// Input for the `paycheck_gross_to_net` recipe (U28), in minor units of
/// `currency`. Every printed line is kept, `0.00` ones included (the U28
/// payroll cross-check needs them). Employer-paid memo items are listed
/// apart and are not part of the gross-to-net arithmetic; the employer HSA
/// memo is its own slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PaycheckGrossToNet {
    pub recipe: &'static str,
    /// Pay date: the source-document date and the effective date.
    pub effective_date: String,
    pub period_start: String,
    pub period_end: String,
    pub currency: &'static str,
    pub gross_minor: i64,
    pub earnings: Vec<Amount>,
    /// One line per tax (federal, Medicare, Social Security, state, ...).
    pub taxes: Vec<Amount>,
    pub pre_tax_401k_minor: i64,
    pub roth_401k_minor: i64,
    pub hsa_employee_minor: i64,
    pub hsa_employer_minor: i64,
    /// Benefit deductions (vision, life, accident, ...) and other
    /// employee deductions.
    pub benefit_deductions: Vec<Amount>,
    /// Employer-paid memo items other than the employer HSA (R-19 group).
    pub employer_paid: Vec<Amount>,
    pub net_pay_minor: i64,
    pub deposits: Vec<DepositLeg>,
    pub ytd: YearToDate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckedStub {
    #[serde(skip)]
    pub printed: PrintedStub,
    pub lines: Vec<CheckedLine>,
    pub warnings: Vec<Finding>,
    pub issues: Vec<Finding>,
    /// `Some` when the stub adds up and every money label has a role.
    pub recipe_input: Option<PaycheckGrossToNet>,
}

impl CheckedStub {
    pub fn recipe_ready(&self) -> bool {
        self.recipe_input.is_some()
    }
}

fn sum<'a>(lines: impl Iterator<Item = &'a PrintedLine>, ytd: bool) -> Option<i64> {
    let mut total: i64 = 0;
    for line in lines {
        let value = if ytd {
            line.ytd_minor
        } else {
            line.current_minor
        };
        total = total.checked_add(value?)?;
    }
    Some(total)
}

fn arithmetic(
    issues: &mut Vec<Finding>,
    code: &'static str,
    column: &'static str,
    expected: Option<i64>,
    printed: Option<i64>,
    explanation: &str,
) {
    match (expected, printed) {
        (Some(expected), Some(printed)) if expected != printed => {
            let mut finding = Finding::new(code, explanation);
            finding.column = Some(column);
            finding.expected_minor = Some(expected);
            finding.printed_minor = Some(printed);
            issues.push(finding);
        }
        (None, _) | (_, None) if column == "current" => {
            let mut finding = Finding::new(
                "amount_unreadable",
                "A line on this stub has no readable current amount, so the gross-to-net check could not run.",
            );
            finding.column = Some(column);
            issues.push(finding);
        }
        _ => {}
    }
}

/// Classify and check one stub.
pub fn check_stub(printed: PrintedStub, map: &LabelMap) -> CheckedStub {
    let mut warnings = Vec::new();
    let mut issues = Vec::new();
    let mut lines = Vec::with_capacity(printed.lines.len());
    for line in &printed.lines {
        let mapped = matches!(
            line.section,
            Section::Earnings | Section::Taxes | Section::Deductions | Section::EmployerPaid
        );
        let role = if mapped {
            map.role(line.section, &line.base_label).map(str::to_string)
        } else if line.section == Section::Distribution {
            Some("net_pay_distribution".to_string())
        } else if line.section == Section::Accrual {
            Some("accrual_hours".to_string())
        } else {
            None
        };
        if mapped && role.is_none() {
            let mut finding = Finding::new(
                "unmapped_label",
                format!(
                    "No recipe role for this {} label. It still counts in the net-pay check. Map it with map_paystub_label (or <data>/local/paystub-labels.toml).",
                    line.section.as_str()
                ),
            );
            finding.section = Some(line.section.as_str());
            finding.label = Some(line.base_label.clone());
            warnings.push(finding);
        }
        if line.section == Section::Other {
            let mut finding = Finding::new(
                "unclassified_benefit_row",
                "A benefits-section money row that is not marked memo only. It is kept out of the net-pay check; review it on the stub.",
            );
            finding.section = Some("other");
            finding.label = Some(line.base_label.clone());
            warnings.push(finding);
        }
        if line.section == Section::Distribution && line.account_last4.is_none() {
            let mut finding = Finding::new(
                "deposit_without_last4",
                "A net pay distribution row has no A/C last 4, so it cannot be linked to an account.",
            );
            finding.label = Some(line.base_label.clone());
            warnings.push(finding);
        }
        lines.push(CheckedLine {
            line: line.clone(),
            role,
        });
    }
    if printed.unreadable_rows > 0 {
        warnings.push(Finding::new(
            "unreadable_rows",
            format!(
                "{} row(s) could not be read as a label with amounts; check the stub by hand.",
                printed.unreadable_rows
            ),
        ));
    }

    for (ytd, column) in [(false, "current"), (true, "ytd")] {
        let gross = if ytd {
            printed.gross.ytd_minor
        } else {
            printed.gross.current_minor
        };
        let net = if ytd {
            printed.net.ytd_minor
        } else {
            printed.net.current_minor
        };
        arithmetic(
            &mut issues,
            "earnings_do_not_sum_to_gross",
            column,
            sum(printed.lines_in(Section::Earnings), ytd),
            gross,
            "The earnings lines do not add up to Gross Pay.",
        );
        let taxes = sum(printed.lines_in(Section::Taxes), ytd);
        let deductions = sum(printed.lines_in(Section::Deductions), ytd);
        let expected = gross
            .zip(taxes)
            .and_then(|(g, t)| g.checked_sub(t))
            .zip(deductions)
            .and_then(|(gt, d)| gt.checked_sub(d));
        arithmetic(
            &mut issues,
            "net_pay_mismatch",
            column,
            expected,
            net,
            "Gross Pay minus W/H taxes minus deductions is not Net Pay (employer memo lines are not subtracted).",
        );
        if printed.lines_in(Section::Distribution).next().is_some() {
            arithmetic(
                &mut issues,
                "deposits_do_not_sum_to_net",
                column,
                net,
                sum(printed.lines_in(Section::Distribution), ytd),
                "The Net Pay Distribution legs do not add up to Net Pay.",
            );
        } else if !ytd {
            warnings.push(Finding::new(
                "no_deposit_legs",
                "No Net Pay Distribution rows: net pay was not split into deposits (perhaps a paper check).",
            ));
        }
    }
    issues.dedup_by(|a, b| a.code == "amount_unreadable" && b.code == "amount_unreadable");

    let unmapped = warnings.iter().any(|w| w.code == "unmapped_label");
    let recipe_input = (issues.is_empty() && !unmapped)
        .then(|| recipe_input(&printed, &lines))
        .flatten();
    CheckedStub {
        printed,
        lines,
        warnings,
        issues,
        recipe_input,
    }
}

fn amount(line: &CheckedLine) -> Option<Amount> {
    Some(Amount {
        label: line.line.base_label.clone(),
        role: line.role.clone(),
        filing_status: line.line.filing_status.clone(),
        amount_minor: line.line.current_minor?,
        ytd_minor: line.line.ytd_minor,
    })
}

fn recipe_input(printed: &PrintedStub, lines: &[CheckedLine]) -> Option<PaycheckGrossToNet> {
    let in_section = |section: Section| lines.iter().filter(move |l| l.line.section == section);
    let role_total = |role: &str, ytd: bool| -> i64 {
        lines
            .iter()
            .filter(|l| l.role.as_deref() == Some(role))
            .filter_map(|l| {
                if ytd {
                    l.line.ytd_minor
                } else {
                    l.line.current_minor
                }
            })
            .sum()
    };
    let slot_roles = ["pre_tax_401k", "roth_401k", "hsa_employee"];
    let earnings = in_section(Section::Earnings)
        .map(amount)
        .collect::<Option<Vec<_>>>()?;
    let taxes = in_section(Section::Taxes)
        .map(amount)
        .collect::<Option<Vec<_>>>()?;
    let benefit_deductions = in_section(Section::Deductions)
        .filter(|l| !slot_roles.contains(&l.role.as_deref().unwrap_or("")))
        .map(amount)
        .collect::<Option<Vec<_>>>()?;
    let employer_paid = in_section(Section::EmployerPaid)
        .filter(|l| l.role.as_deref() != Some("hsa_employer"))
        .map(amount)
        .collect::<Option<Vec<_>>>()?;
    let deposits = in_section(Section::Distribution)
        .map(|l| {
            Some(DepositLeg {
                label: l.line.base_label.clone(),
                account_last4: l.line.account_last4.clone(),
                amount_minor: l.line.current_minor?,
                ytd_minor: l.line.ytd_minor,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let ytd_sum = |section: Section| sum(printed.lines_in(section), true);
    Some(PaycheckGrossToNet {
        recipe: "paycheck_gross_to_net",
        effective_date: printed.pay_date.clone(),
        period_start: printed.period_start.clone(),
        period_end: printed.period_end.clone(),
        currency: "USD",
        gross_minor: printed.gross.current_minor?,
        earnings,
        taxes,
        pre_tax_401k_minor: role_total("pre_tax_401k", false),
        roth_401k_minor: role_total("roth_401k", false),
        hsa_employee_minor: role_total("hsa_employee", false),
        hsa_employer_minor: role_total("hsa_employer", false),
        benefit_deductions,
        employer_paid,
        net_pay_minor: printed.net.current_minor?,
        deposits,
        ytd: YearToDate {
            gross_minor: printed.gross.ytd_minor,
            taxes_minor: ytd_sum(Section::Taxes),
            deductions_minor: ytd_sum(Section::Deductions),
            net_pay_minor: printed.net.ytd_minor,
            pre_tax_401k_minor: role_total("pre_tax_401k", true),
            roth_401k_minor: role_total("roth_401k", true),
            hsa_employee_minor: role_total("hsa_employee", true),
            hsa_employer_minor: role_total("hsa_employer", true),
        },
    })
}

/// Earlier stub's year to date plus the later stub's current equals the
/// later stub's year to date, for Gross Pay and Net Pay, when two stubs of
/// the same year sit next to each other by pay date. A miss is a warning
/// (a stub may simply be missing from the file), not an issue.
pub fn ytd_continuity(stubs: &[PrintedStub]) -> Vec<Finding> {
    let mut order: Vec<&PrintedStub> = stubs.iter().collect();
    order.sort_by(|a, b| a.pay_date.cmp(&b.pay_date));
    let mut out = Vec::new();
    for pair in order.windows(2) {
        let (earlier, later) = (pair[0], pair[1]);
        if earlier.pay_date.get(..4) != later.pay_date.get(..4) {
            continue;
        }
        for (name, e, l) in [
            ("gross_pay", &earlier.gross, &later.gross),
            ("net_pay", &earlier.net, &later.net),
        ] {
            let expected = e.ytd_minor.zip(l.current_minor).map(|(a, b)| a + b);
            if let (Some(expected), Some(printed)) = (expected, l.ytd_minor) {
                if expected != printed {
                    let mut finding = Finding::new(
                        "ytd_gap",
                        format!(
                            "The earlier stub's {name} year to date plus the later stub's current is not the later year to date: a paycheck between them may be missing, or one was corrected."
                        ),
                    );
                    finding.label = Some(name.to_string());
                    finding.column = Some("ytd");
                    finding.expected_minor = Some(expected);
                    finding.printed_minor = Some(printed);
                    finding.pages = vec![earlier.page, later.page];
                    out.push(finding);
                }
            }
        }
    }
    out
}
