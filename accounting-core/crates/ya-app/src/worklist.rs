//! Worklist read model (U34). One operation for `ya serve`, and later for
//! MCP, the CLI, and any other screen.
//!
//! Domain rules live in the kernel (`review`) and in `accounting-recipes`
//! (`draft_flags`). This module loads rows, classifies them, and checks that
//! the strip sums. It does not write. JSON and HTML are two views of the
//! same report. Neither carries a description, a merchant, or an amount.
//!
//! Needs answer is a sub-state the classifier already understands. This slice
//! stores no typed questions, so every group is passed `unanswered_question:
//! false` and that count stays 0 until a later slice records questions.

use std::collections::{BTreeMap, BTreeSet};

use accounting_kernel::v2::{
    group_strip, match_observations, parse_review_state, place, stricter, substate, tally,
    worklist_facts, DraftParticipant, GroupFacts, GroupStrip, InterpretedSubState, Kernel,
    MatchObservation, ObservationFacts, ReviewState, StripCounts, StripPlace, WindowedGroup,
    WorklistFacts,
};
use accounting_recipes::v2::{draft_flags, suggest, MemberAmount, Suggestion, VERSION};
use serde_json::{json, Value};

use crate::error::AppError;
use crate::html::esc;

/// One non-hint observation on the strip. No source text and no amount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorklistRow {
    pub id: String,
    pub occurred_date: String,
    pub lane: &'static str,
    pub substate: Option<&'static str>,
    pub recipe_id: Option<String>,
    pub group_id: Option<String>,
}

/// The as-of stamp: latest commit, import-run count, and the recipe rules version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsOf {
    pub commit_seq: i64,
    pub recorded_at: Option<String>,
    pub import_runs: i64,
    pub rules_version: &'static str,
}

/// The strip, the group line, and one row per non-hint observation in the month.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorklistReport {
    pub month: Option<String>,
    pub as_of: AsOf,
    pub strip: StripCounts,
    pub groups: GroupStrip,
    pub rows: Vec<WorklistRow>,
}

/// Read the worklist. `month` is `YYYY-MM`; anything else means every month.
/// Hint-feed ids that are not ULIDs are ignored, the same way `worklist_counts` ignores them.
pub fn load(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    month: Option<&str>,
) -> Result<WorklistReport, AppError> {
    load_parts(kernel, hint_feed_ids, month).map(|parts| parts.report)
}

/// The report plus the rows it was built from, for the review page (slice 7).
/// One computation, so the page and the strip always agree.
pub(crate) struct WorklistParts {
    pub report: WorklistReport,
    pub facts: WorklistFacts,
    pub matched: Vec<MatchObservation>,
    pub suggestions: Vec<Suggestion>,
    pub drafts: Vec<BuiltDraft>,
}

pub(crate) fn load_parts(
    kernel: &Kernel,
    hint_feed_ids: &[String],
    month: Option<&str>,
) -> Result<WorklistParts, AppError> {
    let month = month.map(str::trim).filter(|value| is_month(value));
    let facts = worklist_facts(kernel, hint_feed_ids)?;
    let matched = match_observations(kernel, hint_feed_ids)?;
    let suggestions = free_suggestions(&facts, &matched);
    let drafts = build_drafts(&facts.draft_participants);
    let report = assemble(&facts, &suggestions, &drafts, month)?;
    if !report.strip.holds(report.rows.len()) || !report.groups.holds() {
        return Err(AppError::new("worklist", "strip sums do not add up"));
    }
    Ok(WorklistParts {
        report,
        facts,
        matched,
        suggestions,
        drafts,
    })
}

/// Suggestions over the unreviewed, non-voided rows only.
fn free_suggestions(facts: &WorklistFacts, matched: &[MatchObservation]) -> Vec<Suggestion> {
    let unreviewed: BTreeSet<&str> = facts
        .observations
        .iter()
        .filter(|row| !row.voided && row.review_state.as_deref() == Some("unreviewed"))
        .map(|row| row.id.as_str())
        .collect();
    let free: Vec<_> = matched
        .iter()
        .filter(|row| unreviewed.contains(row.id.as_str()))
        .cloned()
        .collect();
    suggest(&free, &[])
}

pub fn to_json(report: &WorklistReport) -> Value {
    json!({
        "month": report.month,
        "as_of": {
            "commit_seq": report.as_of.commit_seq,
            "recorded_at": report.as_of.recorded_at,
            "import_runs": report.as_of.import_runs,
            "rules_version": report.as_of.rules_version,
        },
        "strip": {
            "unassigned": report.strip.unassigned,
            "suggested": report.strip.suggested,
            "interpreted": report.strip.interpreted,
            "draft": report.strip.draft,
            "needs_answer": report.strip.needs_answer,
            "blocked": report.strip.blocked,
            "ready": report.strip.ready,
            "reconciled": report.strip.reconciled,
            "voided": report.strip.voided,
            "population": report.strip.observation_total(),
        },
        "groups": {
            "suggested": report.groups.suggested,
            "interpreted": report.groups.interpreted,
            "draft": report.groups.draft,
            "needs_answer": report.groups.needs_answer,
            "blocked": report.groups.blocked,
            "ready": report.groups.ready,
            "reconciled": report.groups.reconciled,
            "open_partial_groups": report.groups.open_partial_groups,
            "expected_slots": report.groups.expected_slots,
        },
        "rows": report.rows.iter().map(|row| json!({
            "id": row.id,
            "occurred_date": row.occurred_date,
            "lane": row.lane,
            "substate": row.substate,
            "recipe_id": row.recipe_id,
            "group_id": row.group_id,
        })).collect::<Vec<_>>(),
    })
}

pub fn render(slug: &str, entity_name: &str, report: &WorklistReport) -> String {
    let query = month_query(report.month.as_deref());
    let mut body = format!("<h1>{} · Worklist</h1>", esc(entity_name));
    body.push_str(
        "<p class=\"muted\">Counts of observations by review state. Hint-feed rows are not included. \
Nothing is committed or voided here.</p>",
    );
    body.push_str(&format!("<p>{}</p>", esc(&as_of_line(&report.as_of))));
    body.push_str(&format!("<p>{}</p>", esc(&strip_line(&report.strip))));
    body.push_str(&format!("<p>{}</p>", esc(&interpreted_line(&report.strip))));
    body.push_str(&format!("<p>{}</p>", esc(&group_line(&report.groups))));
    body.push_str(&format!(
        "<p>Open partial groups {} · Expected slots {}</p>",
        report.groups.open_partial_groups, report.groups.expected_slots
    ));
    if report.strip.observation_total() == 0 {
        body.push_str("<p>No observations in this month.</p>");
    }
    body.push_str(&format!(
        "<form method=\"get\" action=\"/e/{}/worklist\" class=\"filters\">\
<label><span>Month</span><input type=\"month\" name=\"month\" value=\"{}\"></label>\
<button>Show</button></form>",
        esc(slug),
        esc(report.month.as_deref().unwrap_or(""))
    ));
    body.push_str(&format!(
        "<p><a href=\"/e/{}/worklist.json{}\">JSON</a> · \
<a href=\"/e/{}/transactions{}\">Imported transactions</a></p>",
        esc(slug),
        query,
        esc(slug),
        query
    ));
    body.push_str(&rows_table(&report.rows));
    body
}

fn assemble(
    facts: &WorklistFacts,
    suggestions: &[Suggestion],
    drafts: &[BuiltDraft],
    month: Option<&str>,
) -> Result<WorklistReport, AppError> {
    let dates: BTreeMap<&str, &str> = facts
        .observations
        .iter()
        .map(|row| (row.id.as_str(), row.occurred_date.as_str()))
        .collect();
    let mut suggested: BTreeMap<&str, &str> = BTreeMap::new();
    let mut suggested_groups = 0i64;
    for suggestion in suggestions {
        let in_window = match month {
            None => true,
            Some(month) => suggestion.observation_ids.iter().any(|id| {
                dates
                    .get(id.as_str())
                    .is_some_and(|date| in_month(date, month))
            }),
        };
        if in_window {
            suggested_groups += 1;
        }
        for id in &suggestion.observation_ids {
            suggested.insert(id.as_str(), suggestion.recipe_id);
        }
    }

    let draft_windows: Vec<WindowedGroup> = drafts
        .iter()
        .map(|draft| WindowedGroup {
            facts: draft.facts.clone(),
            in_window: any_in_month(draft.dates.iter().map(String::as_str), month),
        })
        .collect();
    let recipe_by_group: BTreeMap<&str, &str> = facts
        .reconciled_groups
        .iter()
        .map(|group| (group.group_id.as_str(), group.recipe_id.as_str()))
        .collect();
    let mut links_by_group: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut reconciled_of: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
    for link in &facts.reconciled_links {
        links_by_group
            .entry(link.group_id.as_str())
            .or_default()
            .push(link.occurred_date.as_str());
        let Some(recipe) = recipe_by_group.get(link.group_id.as_str()) else {
            continue;
        };
        reconciled_of
            .entry(link.observation_id.as_str())
            .and_modify(|current| {
                if link.group_id.as_str() < current.0 {
                    *current = (link.group_id.as_str(), *recipe);
                }
            })
            .or_insert((link.group_id.as_str(), *recipe));
    }
    let reconciled_groups = facts
        .reconciled_groups
        .iter()
        .filter(|group| {
            let dates = links_by_group.get(group.group_id.as_str());
            any_in_month(dates.into_iter().flatten().copied(), month)
        })
        .count() as i64;

    let mut places = Vec::new();
    let mut rows = Vec::new();
    for obs in &facts.observations {
        if !any_in_month(std::iter::once(obs.occurred_date.as_str()), month) {
            continue;
        }
        let review_state = if obs.voided {
            ReviewState::Unreviewed
        } else {
            parse_review_state(obs.review_state.as_deref().unwrap_or("unreviewed"))
                .unwrap_or(ReviewState::Unreviewed)
        };
        let mine: Vec<&BuiltDraft> = drafts
            .iter()
            .filter(|draft| draft.member_ids.iter().any(|id| id == &obs.id))
            .collect();
        let draft_facts = if review_state == ReviewState::Interpreted {
            mine.iter().map(|draft| draft.facts.clone()).collect()
        } else {
            Vec::new()
        };
        let facts_row = ObservationFacts {
            hint: false,
            voided: obs.voided,
            review_state,
            in_suggestion: suggested.contains_key(obs.id.as_str()),
            drafts: draft_facts,
        };
        let Some(lane) = place(&facts_row) else {
            continue;
        };
        let (recipe_id, group_id) =
            row_ids(obs.id.as_str(), lane, &suggested, &mine, &reconciled_of);
        places.push(lane);
        rows.push(WorklistRow {
            id: obs.id.clone(),
            occurred_date: obs.occurred_date.clone(),
            lane: lane.lane(),
            substate: lane.substate().map(InterpretedSubState::code),
            recipe_id,
            group_id,
        });
    }
    let strip = tally(&places);
    let groups = group_strip(suggested_groups, &draft_windows, reconciled_groups);
    Ok(WorklistReport {
        month: month.map(str::to_string),
        as_of: AsOf {
            commit_seq: facts.stamp.commit_seq,
            recorded_at: facts.stamp.recorded_at.clone(),
            import_runs: facts.stamp.import_runs,
            rules_version: VERSION,
        },
        strip,
        groups,
        rows,
    })
}

pub(crate) struct BuiltDraft {
    pub id: String,
    pub recipe_id: String,
    pub facts: GroupFacts,
    pub member_ids: Vec<String>,
    pub expected_roles: Vec<String>,
    pub dates: Vec<String>,
}

fn build_drafts(participants: &[DraftParticipant]) -> Vec<BuiltDraft> {
    let mut grouped: BTreeMap<&str, Vec<&DraftParticipant>> = BTreeMap::new();
    for participant in participants {
        grouped
            .entry(participant.group_id.as_str())
            .or_default()
            .push(participant);
    }
    grouped
        .into_iter()
        .map(|(id, members)| {
            let recipe_id = members
                .first()
                .map(|member| member.recipe_id.clone())
                .unwrap_or_default();
            let mut filled = Vec::new();
            let mut expected = Vec::new();
            let mut amounts = Vec::new();
            let mut member_ids = Vec::new();
            let mut dates = Vec::new();
            let mut incomplete_amount = false;
            for member in members {
                let Some(observation_id) =
                    member.observation_id.as_ref().filter(|_| !member.expected)
                else {
                    expected.push(member.role.clone());
                    continue;
                };
                filled.push(member.role.clone());
                member_ids.push(observation_id.clone());
                if let Some(date) = &member.occurred_date {
                    dates.push(date.clone());
                }
                match (&member.direction, member.amount_minor, &member.currency) {
                    (Some(direction), Some(amount), Some(currency)) if !currency.is_empty() => {
                        amounts.push(MemberAmount {
                            direction: direction.clone(),
                            amount_minor: amount,
                            currency: currency.clone(),
                        });
                    }
                    _ => incomplete_amount = true,
                }
            }
            let mut flags = draft_flags(&recipe_id, &filled, &expected, &amounts);
            if incomplete_amount {
                flags.residual_nonzero = true;
            }
            BuiltDraft {
                id: id.to_string(),
                recipe_id,
                expected_roles: expected.clone(),
                facts: GroupFacts {
                    expected_slots: flags.expected_slots,
                    slot_unfilled: flags.slot_unfilled,
                    residual_nonzero: flags.residual_nonzero,
                    unanswered_question: false,
                },
                member_ids,
                dates,
            }
        })
        .collect()
}

fn row_ids(
    observation_id: &str,
    lane: StripPlace,
    suggested: &BTreeMap<&str, &str>,
    drafts: &[&BuiltDraft],
    reconciled: &BTreeMap<&str, (&str, &str)>,
) -> (Option<String>, Option<String>) {
    match lane {
        StripPlace::Suggested => (
            suggested
                .get(observation_id)
                .map(|recipe| (*recipe).to_string()),
            None,
        ),
        StripPlace::Interpreted(_) => winning(drafts)
            .map(|draft| (Some(draft.recipe_id.clone()), Some(draft.id.clone())))
            .unwrap_or((None, None)),
        StripPlace::Reconciled => reconciled
            .get(observation_id)
            .map(|(group, recipe)| (Some((*recipe).to_string()), Some((*group).to_string())))
            .unwrap_or((None, None)),
        StripPlace::Unassigned | StripPlace::Voided => (None, None),
    }
}

fn winning<'a>(drafts: &[&'a BuiltDraft]) -> Option<&'a BuiltDraft> {
    drafts.iter().copied().reduce(|left, right| {
        let chosen = stricter(substate(&left.facts), substate(&right.facts));
        if chosen == substate(&left.facts) && chosen != substate(&right.facts) {
            return left;
        }
        if chosen == substate(&right.facts) && chosen != substate(&left.facts) {
            return right;
        }
        if left.id <= right.id {
            left
        } else {
            right
        }
    })
}

fn any_in_month<'a>(dates: impl IntoIterator<Item = &'a str>, month: Option<&str>) -> bool {
    match month {
        None => true,
        Some(month) => dates.into_iter().any(|date| in_month(date, month)),
    }
}

pub(crate) fn in_month(date: &str, month: &str) -> bool {
    date.len() == 10 && date.starts_with(month) && date.as_bytes().get(7) == Some(&b'-')
}

pub(crate) fn is_month(value: &str) -> bool {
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

fn month_query(month: Option<&str>) -> String {
    match month {
        Some(month) => format!("?month={month}"),
        None => String::new(),
    }
}

fn as_of_line(as_of: &AsOf) -> String {
    match &as_of.recorded_at {
        Some(recorded_at) => format!(
            "As of: commit {} · {recorded_at} · rules v{} · imports {}",
            as_of.commit_seq, as_of.rules_version, as_of.import_runs
        ),
        None => format!(
            "As of: commit {} · rules v{} · imports {}",
            as_of.commit_seq, as_of.rules_version, as_of.import_runs
        ),
    }
}

fn strip_line(strip: &StripCounts) -> String {
    format!(
        "Observations {} = Unassigned {} · Suggested {} · Interpreted {} · Reconciled {} · Voided {}",
        strip.observation_total(),
        strip.unassigned,
        strip.suggested,
        strip.interpreted,
        strip.reconciled,
        strip.voided
    )
}

fn interpreted_line(strip: &StripCounts) -> String {
    format!(
        "Interpreted {} = Draft {} · Needs answer {} · Blocked {} · Ready {}",
        strip.interpreted, strip.draft, strip.needs_answer, strip.blocked, strip.ready
    )
}

fn group_line(groups: &GroupStrip) -> String {
    format!(
        "Settlement groups {} = Suggested {} · Interpreted {} · Reconciled {}",
        groups.suggested + groups.interpreted + groups.reconciled,
        groups.suggested,
        groups.interpreted,
        groups.reconciled
    )
}

fn rows_table(rows: &[WorklistRow]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "<table><thead><tr><th>Occurred</th><th>State</th><th>Recipe</th><th>Group</th></tr></thead><tbody>",
    );
    for row in rows {
        let state = match row.substate {
            Some(sub) => format!("interpreted · {sub}"),
            None => row.lane.to_string(),
        };
        out.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td><code>{}</code></td></tr>",
            esc(&row.occurred_date),
            esc(&state),
            esc(row.recipe_id.as_deref().unwrap_or("")),
            esc(row.group_id.as_deref().unwrap_or(&row.id))
        ));
    }
    out.push_str("</tbody></table>");
    out
}
