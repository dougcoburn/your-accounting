//! Settlement groups (U26): draft, reconcile, dissolve.
//!
//! A group's state is its latest `settlement_group_states` row. A draft names
//! observations or an expected slot and never holds postings (INV-006). A
//! posting belongs to at most one group, ever (ADR 0006). Reconcile requires
//! a zero clearing residual inside the group (INV-008, AT-030); residuals do
//! not cancel across groups. The commit validator calls [`enforce_staged`]
//! before the seal.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, Connection};

use crate::v2::contexts::{observation_links_any, observed_legs, ObservedLeg};
use crate::v2::error::{Code, Error};
use crate::v2::sqlmap::{map_sql, SqlSite};
use crate::v2::store::Transaction;
use crate::v2::types::{is_ulid, require_ulid};

/// One member of a draft. An observation and an expected slot are never the
/// same row (schema CHECK). `role` is a short code such as `outflow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupMember {
    Observation {
        role: String,
        observation_id: String,
    },
    Expected {
        role: String,
        /// A JSON descriptor. It is stored and never copied into an error.
        expected_json: String,
    },
}

/// A new settlement group whose first state is `draft`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftGroup {
    pub id: Option<String>,
    pub recipe_id: String,
    pub recipe_version: String,
    pub recipe_instance_id: Option<String>,
    pub members: Vec<GroupMember>,
}

/// Reconcile an existing draft, or create a group whose first state is `reconciled`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconcileGroup {
    /// Existing draft. `None` creates a group and reconciles it in this commit.
    pub group_id: Option<String>,
    pub id: Option<String>,
    pub recipe_id: String,
    pub recipe_version: String,
    pub recipe_instance_id: Option<String>,
    pub posting_ids: Vec<String>,
}

impl Transaction<'_> {
    /// Insert a group and its first `draft` state. No postings are written.
    pub fn draft_group(&mut self, draft: DraftGroup) -> Result<String, Error> {
        self.ensure_open()?;
        let members = checked_members(self, &draft.members)?;
        let recipe = checked_recipe(
            self,
            &draft.recipe_id,
            &draft.recipe_version,
            draft.recipe_instance_id.as_deref(),
        )?;
        let id = self.allocate(draft.id)?;
        if group_exists(self, &id)? {
            return Err(self.fail(Error::new(Code::DuplicateId, &[], vec![id])));
        }
        let state_id = self.allocate(None)?;
        insert_group(self, &id, &recipe)?;
        insert_state(self, &state_id, &id, 1, "draft")?;
        insert_members(self, &state_id, &members)?;
        Ok(id)
    }

    /// Append another `draft` state. Draft may repeat; nothing else may.
    pub fn redraft_group(
        &mut self,
        group_id: &str,
        members: Vec<GroupMember>,
    ) -> Result<(), Error> {
        self.ensure_open()?;
        require_ulid(group_id).map_err(|err| self.fail(err))?;
        let members = checked_members(self, &members)?;
        let Some((seq, state)) = current_state(self, group_id)? else {
            return Err(self.fail(Error::new(
                Code::UnknownTarget,
                &[],
                vec![group_id.to_string()],
            )));
        };
        if state != "draft" {
            return Err(self.fail(Error::new(
                Code::InvalidGroupTransition,
                &["ADR 0006"],
                vec![group_id.to_string()],
            )));
        }
        let state_id = self.allocate(None)?;
        insert_state(self, &state_id, group_id, seq + 1, "draft")?;
        insert_members(self, &state_id, &members)?;
        Ok(())
    }

    /// Move a draft to `reconciled`, or open a group already reconciled.
    ///
    /// Does not create events or clearing postings. A draft that still has an
    /// expected slot, or an observation member not linked to one of
    /// `posting_ids`, is `RecipeIncomplete` (INV-008). Until the recipe
    /// contract (U25) names required roles, the draft's members are those roles.
    pub fn reconcile_group(&mut self, request: ReconcileGroup) -> Result<String, Error> {
        self.ensure_open()?;
        if request.posting_ids.is_empty() {
            let ids = request.group_id.into_iter().collect();
            return Err(self.fail(Error::new(Code::ReconciledGroupEmpty, &["INV-008"], ids)));
        }
        screen_postings(self, &request.posting_ids)?;
        if let Some(account) = clearing_imbalance(self.db(), &request.posting_ids)? {
            let mut ids = Vec::new();
            if let Some(group_id) = &request.group_id {
                ids.push(group_id.clone());
            }
            ids.push(account);
            return Err(self.fail(Error::new(
                Code::NonzeroClearingResidual,
                &["INV-008", "INV-017", "AT-030"],
                ids,
            )));
        }
        let (group_id, seq) = if let Some(group_id) = request.group_id.clone() {
            require_ulid(&group_id).map_err(|err| self.fail(err))?;
            let Some((seq, state)) = current_state(self, &group_id)? else {
                return Err(self.fail(Error::new(Code::UnknownTarget, &[], vec![group_id])));
            };
            if state != "draft" {
                return Err(self.fail(Error::new(
                    Code::InvalidGroupTransition,
                    &["ADR 0006"],
                    vec![group_id],
                )));
            }
            require_same_recipe(self, &group_id, &request)?;
            if let Some(missing) = draft_gap(self.db(), &group_id, &request.posting_ids)? {
                return Err(self.fail(Error::new(
                    Code::RecipeIncomplete,
                    &["INV-008"],
                    vec![group_id, missing],
                )));
            }
            (group_id, seq + 1)
        } else {
            let recipe = checked_recipe(
                self,
                &request.recipe_id,
                &request.recipe_version,
                request.recipe_instance_id.as_deref(),
            )?;
            let group_id = self.allocate(request.id)?;
            if group_exists(self, &group_id)? {
                return Err(self.fail(Error::new(Code::DuplicateId, &[], vec![group_id])));
            }
            insert_group(self, &group_id, &recipe)?;
            (group_id, 1)
        };
        let state_id = self.allocate(None)?;
        insert_state(self, &state_id, &group_id, seq, "reconciled")?;
        let commit_id = self.open_commit_id().to_string();
        for posting_id in &request.posting_ids {
            self.insert_staged(
                "INSERT INTO settlement_postings(group_id, posting_id, commit_id)
                 VALUES (?1, ?2, ?3)",
                params![group_id, posting_id, commit_id],
            )?;
        }
        Ok(group_id)
    }

    /// Append `dissolved`. A draft needs no reversal. A reconciled group must,
    /// in this same commit, reverse every leg, repost every non-voided observed
    /// leg, and put each reposted leg in a new reconciled group. Those checks
    /// run at `commit`.
    pub fn dissolve_group(&mut self, group_id: &str) -> Result<(), Error> {
        self.ensure_open()?;
        require_ulid(group_id).map_err(|err| self.fail(err))?;
        let Some((seq, state)) = current_state(self, group_id)? else {
            return Err(self.fail(Error::new(
                Code::UnknownTarget,
                &[],
                vec![group_id.to_string()],
            )));
        };
        if state == "dissolved" || (state != "draft" && state != "reconciled") {
            return Err(self.fail(Error::new(
                Code::InvalidGroupTransition,
                &["ADR 0006"],
                vec![group_id.to_string()],
            )));
        }
        let state_id = self.allocate(None)?;
        insert_state(self, &state_id, group_id, seq + 1, "dissolved")?;
        Ok(())
    }
}

struct RecipeRef {
    id: String,
    version: String,
    instance: Option<String>,
}

struct PreparedMember {
    role: String,
    observation_id: Option<String>,
    expected_json: Option<String>,
}

fn checked_members(
    tx: &mut Transaction<'_>,
    members: &[GroupMember],
) -> Result<Vec<PreparedMember>, Error> {
    if members.is_empty() {
        return Err(
            tx.fail(Error::new(Code::InvalidShape, &[], vec![]).with_token("draft_participant"))
        );
    }
    let mut prepared = Vec::with_capacity(members.len());
    let mut seen = BTreeSet::new();
    for member in members {
        let (role, observation_id, expected_json) = match member {
            GroupMember::Observation {
                role,
                observation_id,
            } => (role, Some(observation_id.clone()), None),
            GroupMember::Expected {
                role,
                expected_json,
            } => (role, None, Some(expected_json.clone())),
        };
        if !role_ok(role) {
            return Err(tx.fail(
                Error::new(Code::InvalidShape, &[], vec![]).with_token("draft_participant"),
            ));
        }
        if let Some(json) = &expected_json {
            if !json_ok(tx.db(), json)? {
                return Err(tx.fail(
                    Error::new(Code::InvalidShape, &[], vec![]).with_token("draft_participant"),
                ));
            }
        }
        if let Some(observation_id) = &observation_id {
            require_ulid(observation_id).map_err(|err| tx.fail(err))?;
            if !seen.insert(observation_id.clone()) {
                return Err(tx.fail(Error::new(
                    Code::DuplicateId,
                    &[],
                    vec![observation_id.clone()],
                )));
            }
            let present = one_i64(
                tx.db(),
                "SELECT count(*) FROM observations WHERE id = ?1",
                [observation_id.as_str()],
            )?;
            if present == 0 {
                return Err(tx.fail(Error::new(
                    Code::UnknownTarget,
                    &[],
                    vec![observation_id.clone()],
                )));
            }
        }
        prepared.push(PreparedMember {
            role: role.clone(),
            observation_id,
            expected_json,
        });
    }
    Ok(prepared)
}

fn role_ok(role: &str) -> bool {
    !role.is_empty()
        && role.len() <= 64
        && role
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn json_ok(conn: &Connection, value: &str) -> Result<bool, Error> {
    if value.len() > 512 {
        return Ok(false);
    }
    let flag = one_i64(conn, "SELECT json_valid(?1)", [value])?;
    Ok(flag == 1)
}

fn checked_recipe(
    tx: &mut Transaction<'_>,
    recipe_id: &str,
    recipe_version: &str,
    instance: Option<&str>,
) -> Result<RecipeRef, Error> {
    if recipe_id.is_empty() || recipe_version.is_empty() {
        return Err(tx.fail(Error::new(
            Code::UnknownRecipe,
            &[],
            vec![recipe_id.to_string()],
        )));
    }
    let found = one_i64(
        tx.db(),
        "SELECT count(*) FROM recipes WHERE id = ?1 AND version = ?2",
        params![recipe_id, recipe_version],
    )?;
    if found == 0 {
        return Err(tx.fail(Error::new(
            Code::UnknownRecipe,
            &[],
            vec![recipe_id.to_string()],
        )));
    }
    if let Some(instance) = instance {
        require_ulid(instance).map_err(|err| tx.fail(err))?;
    }
    Ok(RecipeRef {
        id: recipe_id.to_string(),
        version: recipe_version.to_string(),
        instance: instance.map(str::to_string),
    })
}

fn require_same_recipe(
    tx: &mut Transaction<'_>,
    group_id: &str,
    request: &ReconcileGroup,
) -> Result<(), Error> {
    let stored = recipe_of(tx.db(), group_id)?;
    let same = stored.id == request.recipe_id
        && stored.version == request.recipe_version
        && stored.instance.as_deref() == request.recipe_instance_id.as_deref();
    if same {
        Ok(())
    } else {
        Err(tx.fail(Error::new(
            Code::InvalidGroupTransition,
            &["ADR 0006"],
            vec![group_id.to_string()],
        )))
    }
}

fn recipe_of(conn: &Connection, group_id: &str) -> Result<RecipeRef, Error> {
    conn.query_row(
        "SELECT recipe_id, recipe_version, recipe_instance_id FROM settlement_groups WHERE id = ?1",
        [group_id],
        |row| {
            Ok(RecipeRef {
                id: row.get(0)?,
                version: row.get(1)?,
                instance: row.get(2)?,
            })
        },
    )
    .map_err(read_err)
}

fn screen_postings(tx: &mut Transaction<'_>, posting_ids: &[String]) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    for posting_id in posting_ids {
        if !is_ulid(posting_id) {
            return Err(tx.fail(Error::new(Code::InvalidId, &[], vec![])));
        }
        if !seen.insert(posting_id.clone()) {
            return Err(tx.fail(Error::new(Code::DuplicateId, &[], vec![posting_id.clone()])));
        }
        let row = posting_row(tx.db(), posting_id)?;
        let Some(row) = row else {
            return Err(tx.fail(Error::new(
                Code::UnknownTarget,
                &[],
                vec![posting_id.clone()],
            )));
        };
        if row.not_current {
            return Err(tx.fail(Error::new(
                Code::SettlementPostingNotCurrent,
                &["ADR 0006"],
                vec![posting_id.clone()],
            )));
        }
        if let Some(group_id) = row.settled_in {
            return Err(tx.fail(Error::new(
                Code::PostingAlreadySettled,
                &["ADR 0006"],
                vec![posting_id.clone(), group_id],
            )));
        }
    }
    Ok(())
}

struct PostingRow {
    not_current: bool,
    settled_in: Option<String>,
}

fn posting_row(conn: &Connection, posting_id: &str) -> Result<Option<PostingRow>, Error> {
    match conn.query_row(
        "SELECT (e.superseded_by IS NOT NULL OR e.reverses_id IS NOT NULL),
                (SELECT sp.group_id FROM settlement_postings sp WHERE sp.posting_id = p.id)
         FROM journal_postings p
         JOIN accounting_events e ON e.id = p.event_id
         WHERE p.id = ?1",
        [posting_id],
        |row| {
            Ok(PostingRow {
                not_current: row.get::<_, i64>(0)? != 0,
                settled_in: row.get(1)?,
            })
        },
    ) {
        Ok(row) => Ok(Some(row)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(err) => Err(read_err(err)),
    }
}

fn group_exists(tx: &Transaction<'_>, id: &str) -> Result<bool, Error> {
    Ok(one_i64(
        tx.db(),
        "SELECT count(*) FROM settlement_groups WHERE id = ?1",
        [id],
    )? > 0)
}

fn current_state(tx: &Transaction<'_>, group_id: &str) -> Result<Option<(i64, String)>, Error> {
    match tx.db().query_row(
        "SELECT seq, state FROM settlement_group_current WHERE group_id = ?1",
        [group_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ) {
        Ok(row) => Ok(Some(row)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(err) => Err(read_err(err)),
    }
}

fn insert_group(tx: &mut Transaction<'_>, id: &str, recipe: &RecipeRef) -> Result<(), Error> {
    let commit_id = tx.open_commit_id().to_string();
    let recorded_at = tx.open_recorded_at().to_string();
    tx.insert_staged(
        "INSERT INTO settlement_groups(
            id, recipe_id, recipe_version, recipe_instance_id, commit_id, recorded_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            recipe.id,
            recipe.version,
            recipe.instance,
            commit_id,
            recorded_at
        ],
    )
}

fn insert_state(
    tx: &mut Transaction<'_>,
    state_id: &str,
    group_id: &str,
    seq: i64,
    state: &str,
) -> Result<(), Error> {
    let commit_id = tx.open_commit_id().to_string();
    let recorded_at = tx.open_recorded_at().to_string();
    tx.insert_staged(
        "INSERT INTO settlement_group_states(
            id, group_id, seq, state, commit_id, recorded_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![state_id, group_id, seq, state, commit_id, recorded_at],
    )
}

fn insert_members(
    tx: &mut Transaction<'_>,
    state_id: &str,
    members: &[PreparedMember],
) -> Result<(), Error> {
    for member in members {
        let id = tx.allocate(None)?;
        tx.insert_staged(
            "INSERT INTO settlement_draft_participants(
                id, group_state_id, role, observation_id, expected_json
             ) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id,
                state_id,
                member.role,
                member.observation_id,
                member.expected_json
            ],
        )?;
    }
    Ok(())
}

/// `Some(observation id)` when an observation member is not linked to any of
/// `posting_ids`. An expected slot has no id, so the stand-in is the literal
/// `expected` and the JSON itself never leaves this function.
fn draft_gap(
    conn: &Connection,
    group_id: &str,
    posting_ids: &[String],
) -> Result<Option<String>, Error> {
    let Some(state_id) = one_string(
        conn,
        "SELECT s.id FROM settlement_group_states s
         JOIN settlement_group_current g ON g.group_id = s.group_id AND g.seq = s.seq
         WHERE s.group_id = ?1 AND s.state = 'draft'",
        [group_id],
    )?
    else {
        return Ok(None);
    };
    gap_on_state(conn, &state_id, posting_ids)
}

fn gap_on_state(
    conn: &Connection,
    state_id: &str,
    posting_ids: &[String],
) -> Result<Option<String>, Error> {
    let mut stmt = conn
        .prepare(
            "SELECT observation_id, expected_json IS NOT NULL
             FROM settlement_draft_participants WHERE group_state_id = ?1
             ORDER BY id",
        )
        .map_err(read_err)?;
    let rows = stmt
        .query_map([state_id], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(read_err)?;
    let mut members = Vec::new();
    for row in rows {
        members.push(row.map_err(read_err)?);
    }
    drop(stmt);
    for (observation_id, expected) in members {
        if expected != 0 {
            return Ok(Some("expected".to_string()));
        }
        if let Some(observation_id) = observation_id {
            if !observation_links_any(conn, &observation_id, posting_ids)? {
                return Ok(Some(observation_id));
            }
        }
    }
    Ok(None)
}

/// Group, claim, and assertion-currency rules for the open commit.
/// Called by the commit validator before the seal.
pub(crate) fn enforce_staged(conn: &Connection, commit_id: &str) -> Result<(), Error> {
    if let Some(group_id) = one_string(
        conn,
        "SELECT sp.group_id FROM settlement_postings sp
         WHERE sp.commit_id = ?1
           AND NOT EXISTS (
             SELECT 1 FROM settlement_group_states s
             WHERE s.group_id = sp.group_id AND s.commit_id = ?1 AND s.state = 'reconciled'
           )
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::DraftHasPostings,
            &["INV-006"],
            vec![group_id],
        ));
    }
    if let Some(group_id) = one_string(
        conn,
        "SELECT s.group_id FROM settlement_group_states s
         WHERE s.commit_id = ?1 AND s.state = 'reconciled'
           AND NOT EXISTS (SELECT 1 FROM settlement_postings sp WHERE sp.group_id = s.group_id)
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::ReconciledGroupEmpty,
            &["INV-008"],
            vec![group_id],
        ));
    }
    if let Some(group_id) = one_string(
        conn,
        "SELECT s.group_id FROM settlement_draft_participants dp
         JOIN settlement_group_states s ON s.id = dp.group_state_id
         WHERE s.commit_id = ?1 AND s.state <> 'draft'
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::InvalidGroupTransition,
            &["ADR 0006"],
            vec![group_id],
        ));
    }
    let reconciled = string_list(
        conn,
        "SELECT group_id FROM settlement_group_states
         WHERE commit_id = ?1 AND state = 'reconciled' ORDER BY group_id",
        commit_id,
    )?;
    for group_id in &reconciled {
        let postings = string_list(
            conn,
            "SELECT posting_id FROM settlement_postings WHERE group_id = ?1 ORDER BY posting_id",
            group_id,
        )?;
        if let Some(account) = clearing_imbalance(conn, &postings)? {
            return Err(Error::new(
                Code::NonzeroClearingResidual,
                &["INV-008", "INV-017", "AT-030"],
                vec![group_id.clone(), account],
            ));
        }
        if let Some(state_id) = one_string(
            conn,
            "SELECT prev.id FROM settlement_group_states cur
             JOIN settlement_group_states prev
               ON prev.group_id = cur.group_id AND prev.seq = cur.seq - 1 AND prev.state = 'draft'
             WHERE cur.group_id = ?1 AND cur.commit_id = ?2 AND cur.state = 'reconciled'",
            params![group_id, commit_id],
        )? {
            if let Some(missing) = gap_on_state(conn, &state_id, &postings)? {
                return Err(Error::new(
                    Code::RecipeIncomplete,
                    &["INV-008"],
                    vec![group_id.clone(), missing],
                ));
            }
        }
    }
    if let Some(group_id) = one_string(
        conn,
        "SELECT sp.group_id FROM accounting_events rev
         JOIN journal_postings p ON p.event_id = rev.reverses_id
         JOIN settlement_postings sp ON sp.posting_id = p.id
         JOIN settlement_group_current g ON g.group_id = sp.group_id AND g.state = 'reconciled'
         WHERE rev.commit_id = ?1 AND rev.reverses_id IS NOT NULL
           AND NOT EXISTS (
             SELECT 1 FROM settlement_group_states s
             WHERE s.group_id = sp.group_id AND s.commit_id = ?1 AND s.state = 'dissolved'
           )
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::TransitiveInvalid,
            &["INV-013"],
            vec![group_id],
        ));
    }
    if let Some(event_id) = one_string(
        conn,
        "SELECT e.id FROM settlement_group_states s
         JOIN settlement_group_states prev
           ON prev.group_id = s.group_id AND prev.seq = s.seq - 1 AND prev.state = 'reconciled'
         JOIN settlement_postings sp ON sp.group_id = s.group_id
         JOIN journal_postings p ON p.id = sp.posting_id
         JOIN accounting_events e ON e.id = p.event_id
         WHERE s.commit_id = ?1 AND s.state = 'dissolved' AND e.superseded_by IS NULL
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::DissolveWithoutReversal,
            &["ADR 0006"],
            vec![event_id],
        ));
    }
    enforce_regroup(conn, commit_id)?;
    enforce_claims(conn, commit_id)?;
    enforce_assertion_currency(conn, commit_id)
}

fn enforce_regroup(conn: &Connection, commit_id: &str) -> Result<(), Error> {
    let groups = string_list(
        conn,
        "SELECT s.group_id FROM settlement_group_states s
         JOIN settlement_group_states prev
           ON prev.group_id = s.group_id AND prev.seq = s.seq - 1 AND prev.state = 'reconciled'
         WHERE s.commit_id = ?1 AND s.state = 'dissolved'
         ORDER BY s.group_id",
        commit_id,
    )?;
    for group_id in groups {
        let postings = string_list(
            conn,
            "SELECT posting_id FROM settlement_postings WHERE group_id = ?1 ORDER BY posting_id",
            &group_id,
        )?;
        for posting_id in postings {
            let legs: Vec<ObservedLeg> = observed_legs(conn, &posting_id)?;
            for leg in legs {
                if leg.voided {
                    continue;
                }
                if leg.current_posting_ids.is_empty() {
                    return Err(Error::new(
                        Code::DissolveWithoutRepost,
                        &["ADR 0006"],
                        vec![leg.observation_id],
                    ));
                }
                let mut regrouped = false;
                for current in &leg.current_posting_ids {
                    if posting_in_new_group(conn, current, commit_id, &group_id)? {
                        regrouped = true;
                        break;
                    }
                }
                if !regrouped {
                    return Err(Error::new(
                        Code::LegsNotRegrouped,
                        &["ADR 0006"],
                        vec![leg.observation_id],
                    ));
                }
            }
        }
    }
    Ok(())
}

fn posting_in_new_group(
    conn: &Connection,
    posting_id: &str,
    commit_id: &str,
    dissolved_group: &str,
) -> Result<bool, Error> {
    let found = one_i64(
        conn,
        "SELECT count(*) FROM settlement_postings sp
         JOIN settlement_group_states s ON s.group_id = sp.group_id
         WHERE sp.posting_id = ?1 AND s.commit_id = ?2 AND s.state = 'reconciled'
           AND sp.group_id <> ?3",
        params![posting_id, commit_id, dissolved_group],
    )?;
    Ok(found > 0)
}

fn enforce_claims(conn: &Connection, commit_id: &str) -> Result<(), Error> {
    if let Some(obligation_id) = one_string(
        conn,
        "SELECT o.id FROM obligations o
         WHERE o.opened_event_id IN (
             SELECT r.reverses_id FROM accounting_events r
             WHERE r.commit_id = ?1 AND r.reverses_id IS NOT NULL
           )
           AND NOT EXISTS (
             SELECT 1 FROM obligations n
             WHERE n.commit_id = ?1
               AND n.opened_event_id IN (
                 SELECT e.id FROM accounting_events e
                 WHERE e.commit_id = ?1 AND e.reverses_id IS NULL
               )
           )
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::TransitiveInvalid,
            &["INV-013"],
            vec![obligation_id],
        ));
    }
    if let Some(obligation_id) = one_string(
        conn,
        "SELECT s.obligation_id FROM obligation_settlements s
         WHERE s.event_id IN (
             SELECT r.reverses_id FROM accounting_events r
             WHERE r.commit_id = ?1 AND r.reverses_id IS NOT NULL
           )
           AND NOT EXISTS (
             SELECT 1 FROM obligation_settlements n
             WHERE n.commit_id = ?1
               AND n.event_id IN (
                 SELECT e.id FROM accounting_events e
                 WHERE e.commit_id = ?1 AND e.reverses_id IS NULL
               )
           )
         LIMIT 1",
        [commit_id],
    )? {
        return Err(Error::new(
            Code::TransitiveInvalid,
            &["INV-013"],
            vec![obligation_id],
        ));
    }
    Ok(())
}

fn enforce_assertion_currency(conn: &Connection, commit_id: &str) -> Result<(), Error> {
    match conn.query_row(
        "SELECT b.id, b.financial_account_id
         FROM balance_assertions b
         JOIN financial_accounts f ON f.id = b.financial_account_id
         WHERE b.commit_id = ?1 AND b.currency <> f.currency
         LIMIT 1",
        [commit_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ) {
        Ok((assertion_id, account_id)) => Err(Error::new(
            Code::CurrencyMismatch,
            &["INV-005"],
            vec![assertion_id, account_id],
        )),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(()),
        Err(err) => Err(read_err(err)),
    }
}

fn clearing_imbalance(conn: &Connection, posting_ids: &[String]) -> Result<Option<String>, Error> {
    let mut nets: BTreeMap<(String, String), i64> = BTreeMap::new();
    for posting_id in posting_ids {
        let Some((account, kind, currency, side, amount)) = conn
            .query_row(
                "SELECT p.ledger_account_id, a.kind, p.currency, p.side, p.amount_minor
                 FROM journal_postings p
                 JOIN ledger_accounts a ON a.id = p.ledger_account_id
                 WHERE p.id = ?1",
                [posting_id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .map(Some)
            .or_else(|err| match err {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(read_err(other)),
            })?
        else {
            continue;
        };
        if kind != "clearing" {
            continue;
        }
        let signed = if side == "debit" { amount } else { -amount };
        let entry = nets.entry((account, currency)).or_insert(0);
        *entry = entry
            .checked_add(signed)
            .ok_or_else(|| Error::new(Code::InvalidMoney, &[], vec![posting_id.clone()]))?;
    }
    Ok(nets
        .into_iter()
        .find(|(_, net)| *net != 0)
        .map(|((account, _), _)| account))
}

fn read_err(err: rusqlite::Error) -> Error {
    map_sql(err, SqlSite::Read)
}

fn one_string(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Option<String>, Error> {
    match conn.query_row(sql, params, |row| row.get::<_, Option<String>>(0)) {
        Ok(value) => Ok(value),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(err) => Err(read_err(err)),
    }
}

fn one_i64(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<i64, Error> {
    conn.query_row(sql, params, |row| row.get(0))
        .map_err(read_err)
}

fn string_list(conn: &Connection, sql: &str, param: &str) -> Result<Vec<String>, Error> {
    let mut stmt = conn.prepare(sql).map_err(read_err)?;
    let rows = stmt
        .query_map([param], |row| row.get(0))
        .map_err(read_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(read_err)?);
    }
    Ok(out)
}
