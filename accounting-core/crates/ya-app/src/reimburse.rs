//! Cross-entity charges and reimbursements (ADR 0013): reads and writes over
//! two entities' books. The web UI, the CLI and MCP all call these.
//!
//! A pair of halves is written as two commits, one per entity database
//! (ADR 0004). The other entity's half is staged and rolled back first, so a
//! shape error writes nothing; then this entity's half commits with the other
//! half's spec as evidence, then the other half commits. If that last commit
//! fails, the spec rebuilds it later ([`write_missing_halves`]); the review
//! gate and the reimbursements page list the instance until then.

use std::collections::BTreeMap;

use accounting_kernel::v2::{
    claim_facts, evidence_bytes, evidence_documents, ClaimFacts, Code, Error, EvidenceTarget,
    Kernel, NewEvidence, NewParty, PartyLabel, Transaction,
};
use accounting_recipes::v2::{
    expand_counterpart_half, expand_cross_entity_settlement, stage_changeset, AmazonPart,
    ChangeSet, HalfClaims, Leg, PlannedClaimSettlement,
};

use crate::cross_entity::{
    allocate, as_half, half_findings, net_positions, parse_settlement_key, resolve_due,
    settlement_key, settlement_pairs, shared_claims, slot, summaries, CashLine, ChargePlan,
    ClaimView, Counterpart, CrossInputs, Due, DueAccount, HalfSpec, SharedClaim, SpecClaims,
    DEFAULTS_RECIPE, HALF_SPEC_MEDIA_TYPE,
};
use crate::error::AppError;
use crate::registry::{RegisteredEntity, Registry};
use crate::review::{categories, PreviewLine};
use crate::service::Books;

fn kerr(err: Error) -> AppError {
    let code = match (err.code, err.token) {
        (Code::StaleRevision | Code::RevisionMismatch | Code::MissingExpectedRevision, _) => {
            "stale_revision"
        }
        (_, Some(token)) => token,
        _ => "commit_refused",
    };
    AppError::new(code, format!("code={code}"))
}

fn hint_ids(books: &Books) -> Result<Vec<String>, AppError> {
    Ok(books
        .config()?
        .and_then(|config| config.hint_feed_id)
        .into_iter()
        .collect())
}

fn accounts_of(kernel: &Kernel, due: Due) -> Result<Vec<(String, String)>, AppError> {
    Ok(kernel
        .ledger_accounts_of_kind(due.kind())?
        .into_iter()
        .map(|row| (row.id, row.name))
        .collect())
}

/// One entity's side of a pair: its receivable and payable accounts and its
/// saved choices for the other entity.
struct Side {
    receivables: Vec<(String, String)>,
    payables: Vec<(String, String)>,
    saved: BTreeMap<String, String>,
}

impl Side {
    fn read(
        registry: &Registry,
        entity: &RegisteredEntity,
        kernel: &Kernel,
    ) -> Result<Self, AppError> {
        Ok(Self {
            receivables: accounts_of(kernel, Due::From)?,
            payables: accounts_of(kernel, Due::To)?,
            saved: registry.recipe_defaults(&entity.entity_id, DEFAULTS_RECIPE)?,
        })
    }

    fn resolve(&self, due: Due, other: &RegisteredEntity) -> DueAccount {
        let accounts = match due {
            Due::From => &self.receivables,
            Due::To => &self.payables,
        };
        resolve_due(
            self.saved
                .get(&slot(due, &other.entity_id))
                .map(String::as_str),
            accounts,
            due,
            &other.name,
        )
    }
}

/// The cross-entity inputs of one entity's review board.
pub fn cross_inputs(books: &Books, home: &RegisteredEntity) -> Result<CrossInputs, AppError> {
    let registry = books.registry()?;
    let (_, home_kernel) = registry.open_checked(&home.slug)?;
    let mine = Side::read(&registry, home, &home_kernel)?;
    let mut counterparts = Vec::new();
    for other in registry.list()? {
        if other.slug == home.slug {
            continue;
        }
        let (_, kernel) = registry.open_checked(&other.slug)?;
        let theirs = Side::read(&registry, &other, &kernel)?;
        counterparts.push(Counterpart {
            due_from: mine.resolve(Due::From, &other),
            due_to: mine.resolve(Due::To, &other),
            their_due_from: theirs.resolve(Due::From, home),
            their_due_to: theirs.resolve(Due::To, home),
            categories: categories(&kernel, "expense")?,
            slug: other.slug,
            name: other.name,
            entity_id: other.entity_id,
            party_id: other.party_id,
        });
    }
    Ok(CrossInputs {
        data_dir: Some(books.data_dir.clone()),
        home_slug: home.slug.clone(),
        home_name: home.name.clone(),
        home_entity_id: home.entity_id.clone(),
        home_party_id: home.party_id.clone(),
        counterparts,
    })
}

// ---------------------------------------------------------------- pair accounts

/// One entity's pair accounts toward another, for the setup page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairAccounts {
    pub counterpart: Counterpart,
    /// This entity's receivable and payable accounts: (id, name).
    pub receivables: Vec<(String, String)>,
    pub payables: Vec<(String, String)>,
}

/// Every other entity and how this entity's pair accounts resolve.
pub fn pair_accounts(
    books: &Books,
    slug: &str,
) -> Result<(RegisteredEntity, Vec<PairAccounts>), AppError> {
    let (entity, kernel) = books.entity_kernel(slug)?;
    let receivables = accounts_of(&kernel, Due::From)?;
    let payables = accounts_of(&kernel, Due::To)?;
    drop(kernel);
    let inputs = cross_inputs(books, &entity)?;
    let rows = inputs
        .counterparts
        .into_iter()
        .map(|counterpart| PairAccounts {
            counterpart,
            receivables: receivables.clone(),
            payables: payables.clone(),
        })
        .collect();
    Ok((entity, rows))
}

fn other_entity(
    registry: &Registry,
    slug: &str,
    counterpart: &str,
) -> Result<RegisteredEntity, AppError> {
    if counterpart == slug {
        return Err(AppError::new("cross_entity_self", "pick another entity"));
    }
    registry
        .get(counterpart)?
        .ok_or_else(|| AppError::new("bad_entity", "no registered entity has that short name"))
}

/// Save this entity's due-from and due-to accounts toward another entity.
/// Each must be an account of the right kind in this entity's books.
pub fn save_pair_accounts(
    books: &Books,
    slug: &str,
    counterpart: &str,
    due_from: &str,
    due_to: &str,
) -> Result<(), AppError> {
    let (entity, kernel) = books.entity_kernel(slug)?;
    let registry = books.registry()?;
    let other = other_entity(&registry, slug, counterpart)?;
    let mut choices = BTreeMap::new();
    for (due, id) in [(Due::From, due_from), (Due::To, due_to)] {
        if !accounts_of(&kernel, due)?
            .iter()
            .any(|(candidate, _)| candidate == id)
        {
            return Err(AppError::new(
                "inter_entity_account",
                format!("pick a {} account", due.kind()),
            ));
        }
        choices.insert(slot(due, &other.entity_id), id.to_string());
    }
    registry.save_recipe_defaults(&entity.entity_id, DEFAULTS_RECIPE, &choices)?;
    Ok(())
}

/// Create "Due from <name>" (a receivable) and "Due to <name>" (a payable)
/// in this entity's books where no account of that kind has the name yet,
/// and save both as this entity's pair accounts. Returns how many it made.
pub fn create_pair_accounts(
    books: &Books,
    slug: &str,
    counterpart: &str,
) -> Result<usize, AppError> {
    use accounting_kernel::v2::{AccountType, LedgerKind, NewLedgerAccount};
    let (entity, mut kernel) = books.entity_kernel(slug)?;
    let registry = books.registry()?;
    let other = other_entity(&registry, slug, counterpart)?;
    let mut ids = BTreeMap::new();
    let mut wanted = Vec::new();
    for due in Due::BOTH {
        let name = crate::cross_entity::default_name(due, &other.name);
        let found = accounts_of(&kernel, due)?
            .into_iter()
            .find(|(_, existing)| existing.to_lowercase() == name.to_lowercase());
        match found {
            Some((id, _)) => {
                ids.insert(slot(due, &other.entity_id), id);
            }
            None => wanted.push((due, name)),
        }
    }
    let made = wanted.len();
    if made > 0 {
        let revision = kernel.revision()?;
        let mut tx = kernel.begin_transaction(Some(revision)).map_err(kerr)?;
        for (due, name) in wanted {
            let (account_type, kind) = match due {
                Due::From => (AccountType::Asset, LedgerKind::Receivable),
                Due::To => (AccountType::Liability, LedgerKind::Payable),
            };
            let id = tx
                .create_ledger_account(NewLedgerAccount {
                    id: None,
                    financial_account_id: None,
                    account_type,
                    kind,
                    parent_id: None,
                    name,
                })
                .map_err(kerr)?;
            ids.insert(slot(due, &other.entity_id), id);
        }
        tx.commit().map_err(kerr)?;
    }
    registry.save_recipe_defaults(&entity.entity_id, DEFAULTS_RECIPE, &ids)?;
    Ok(made)
}

// ---------------------------------------------------------------- writing halves

/// Add the party row if this entity's books do not have it yet (parties are
/// per database; the id is the other entity's registry party id).
fn stage_party(
    tx: &mut Transaction<'_>,
    missing: bool,
    id: &str,
    name: &str,
) -> Result<(), AppError> {
    if missing {
        tx.create_party(NewParty {
            id: Some(id.to_string()),
            name: name.to_string(),
            label: PartyLabel::Organization,
            parent_id: None,
        })
        .map_err(kerr)?;
    }
    Ok(())
}

/// Open claims in one entity's books, by claim instance.
fn claim_ids(facts: &ClaimFacts) -> BTreeMap<String, String> {
    facts
        .claims
        .iter()
        .filter_map(|c| {
            c.recipe_instance_id
                .clone()
                .map(|instance| (instance, c.obligation_id.clone()))
        })
        .collect()
}

/// Extra evidence the first half carries: (bytes, media type, filename, targets).
pub type Evidence = (Vec<u8>, &'static str, &'static str, Vec<EvidenceTarget>);

/// What a pair write needs once the instance id is known: this entity's set
/// and the other entity's half.
pub type BuildPair<'a> = dyn FnOnce(&str) -> Result<(ChangeSet, HalfSpec), AppError> + 'a;

/// One end of a pair write: the entity, and the party the other end needs.
pub struct End<'a> {
    pub slug: &'a str,
    pub party_id: &'a str,
    pub name: &'a str,
}

/// Write both halves of one recipe instance. `first`'s kernel is open at
/// `revision`; the other entity's books are opened here.
fn write_pair(
    books: &Books,
    first: (&mut Kernel, i64, End<'_>),
    second: End<'_>,
    evidence: Vec<Evidence>,
    build: Box<BuildPair<'_>>,
) -> Result<(), AppError> {
    let (kernel, revision, first_end) = first;
    let (_, mut other) = books.entity_kernel(second.slug)?;
    let other_revision = other.revision()?;
    let other_claims = claim_ids(&claim_facts(&other)?);
    // Each database holds the other entity's party.
    let party_here = kernel.party(second.party_id)?.is_none();
    let party_there = other.party(first_end.party_id)?.is_none();

    let mut tx = kernel.begin_transaction(Some(revision)).map_err(kerr)?;
    let instance = tx.allocate_id().map_err(kerr)?;
    let (set, spec) = build(&instance)?;
    let due_here: i64 = set
        .groups
        .iter()
        .flat_map(|g| g.postings.iter())
        .filter(|p| p.party_id.is_some())
        .map(|p| p.amount_minor)
        .sum();
    let other_set = spec
        .change_set(&other_claims, due_here)
        .map_err(|code| AppError::new(code, format!("code={code}")))?;
    // Dry run: stage the other half and roll it back.
    {
        let mut dry = other
            .begin_transaction(Some(other_revision))
            .map_err(kerr)?;
        stage_party(&mut dry, party_there, first_end.party_id, first_end.name)?;
        stage_changeset(&mut dry, &other_set).map_err(kerr)?;
    }
    stage_party(&mut tx, party_here, second.party_id, second.name)?;
    let applied = stage_changeset(&mut tx, &set).map_err(kerr)?;
    let event_id = applied
        .groups
        .first()
        .and_then(|g| g.event_id.clone())
        .ok_or_else(|| AppError::new("commit_refused", "no event"))?;
    let mut all = evidence;
    all.push((
        spec.to_json(),
        HALF_SPEC_MEDIA_TYPE,
        "cross-entity-half",
        vec![EvidenceTarget::Event(event_id)],
    ));
    for (bytes, media_type, filename, targets) in all {
        let record = tx
            .put_evidence(NewEvidence {
                bytes,
                filename: Some(filename.to_string()),
                media_type: Some(media_type.to_string()),
            })
            .map_err(kerr)?;
        for target in targets {
            tx.link_evidence(&record.document_id, target)
                .map_err(kerr)?;
        }
    }
    tx.commit().map_err(kerr)?;
    let mut tx = other
        .begin_transaction(Some(other_revision))
        .map_err(|_| pending())?;
    stage_party(&mut tx, party_there, first_end.party_id, first_end.name).map_err(|_| pending())?;
    stage_changeset(&mut tx, &other_set).map_err(|_| pending())?;
    tx.commit().map_err(|_| pending())?;
    Ok(())
}

fn pending() -> AppError {
    AppError::new(
        "counterpart_half_pending",
        "this entity's half committed; the other entity's half is listed on Reimbursements to write",
    )
}

/// Commit a charge whose legs belong partly or wholly to another entity:
/// this entity's set (built by a recipe expander with the due part) and the
/// other entity's half from the plan.
pub fn commit_charge(
    kernel: &mut Kernel,
    revision: i64,
    inputs: &CrossInputs,
    set: ChangeSet,
    plan: &ChargePlan,
    evidence: Vec<Evidence>,
) -> Result<(), AppError> {
    let data_dir = inputs
        .data_dir
        .clone()
        .ok_or_else(|| AppError::new("inter_entity_unresolved", "no data directory"))?;
    let books = Books::new(data_dir);
    let counterpart = inputs
        .counterpart(&plan.counterpart)
        .ok_or_else(|| AppError::new("bad_entity", "code=bad_entity"))?;
    let group = set
        .groups
        .first()
        .ok_or_else(|| AppError::new("commit_refused", "empty"))?;
    let currency = group
        .postings
        .first()
        .map(|p| p.currency.clone())
        .unwrap_or_default();
    let date = group.effective_date.clone();
    let recipe = set.recipe_id;
    let amount = plan.amount_minor;
    let home_entity = inputs.home_entity_id.clone();
    let their_entity = counterpart.entity_id.clone();
    let their_set = expand_counterpart_half(
        recipe,
        &date,
        &currency,
        plan.outflow,
        &plan.their_parts,
        &plan.their_due,
    )
    .map_err(|f| AppError::new(f.code, format!("code={}", f.code)))?;
    write_pair(
        &books,
        (
            kernel,
            revision,
            End {
                slug: &inputs.home_slug,
                party_id: &inputs.home_party_id,
                name: &inputs.home_name,
            },
        ),
        End {
            slug: &counterpart.slug,
            party_id: &counterpart.party_id,
            name: &counterpart.name,
        },
        evidence,
        Box::new(move |instance: &str| {
            let home = as_half(
                set,
                instance,
                &their_entity,
                &currency,
                amount,
                HalfClaims::Open,
            );
            let spec = HalfSpec::from_set(
                &their_set,
                &their_entity,
                &home_entity,
                instance,
                SpecClaims::Open,
            )
            .ok_or_else(|| AppError::new("commit_refused", "half shape"))?;
            Ok((home, spec))
        }),
    )
}

/// Preview lines for both halves of a charge: this entity's lines (already
/// named) and the other entity's, each labelled with its entity.
pub fn charge_preview(
    inputs: &CrossInputs,
    home_lines: Vec<PreviewLine>,
    recipe: &'static str,
    date: &str,
    currency: &str,
    plan: &ChargePlan,
) -> Result<Vec<PreviewLine>, AppError> {
    let counterpart = inputs
        .counterpart(&plan.counterpart)
        .ok_or_else(|| AppError::new("bad_entity", "code=bad_entity"))?;
    let set = expand_counterpart_half(
        recipe,
        date,
        currency,
        plan.outflow,
        &plan.their_parts,
        &plan.their_due,
    )
    .map_err(|f| AppError::new(f.code, format!("code={}", f.code)))?;
    let home_label = format!("{} (this entity)", inputs.home_name);
    let mut lines: Vec<PreviewLine> = home_lines
        .into_iter()
        .map(|mut line| {
            line.group = home_label.clone();
            line
        })
        .collect();
    let due_name = [
        counterpart.their_due_from.clone(),
        counterpart.their_due_to.clone(),
    ]
    .into_iter()
    .find(|d| d.id() == Some(plan.their_due.ledger_account_id.as_str()))
    .and_then(|d| d.name().map(str::to_string));
    for posting in set.groups.iter().flat_map(|g| g.postings.iter()) {
        let name = if posting.party_id.is_some() {
            due_name.clone()
        } else {
            counterpart
                .categories
                .iter()
                .find(|(id, _)| *id == posting.ledger_account_id)
                .map(|(_, name)| name.clone())
        };
        lines.push(PreviewLine {
            group: counterpart.name.clone(),
            account_name: name.unwrap_or_else(|| posting.ledger_account_id.clone()),
            side: if posting.side == accounting_kernel::v2::Side::Debit {
                "debit"
            } else {
                "credit"
            },
            amount_minor: posting.amount_minor,
            currency: posting.currency.clone(),
        });
    }
    Ok(lines)
}

// ---------------------------------------------------------------- reimbursements

/// A pair of bank lines that may settle claims between two entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub key: String,
    pub debtor: String,
    pub creditor: String,
    pub debtor_date: String,
    pub creditor_date: String,
    pub amount_minor: i64,
    pub currency: String,
}

/// A half problem: (claim instance, code, other entity slug, can write).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfFinding {
    pub instance: String,
    pub code: &'static str,
    pub counterpart: String,
    /// A stored spec can write the missing half now.
    pub writable: bool,
}

/// The reimbursements page of one entity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reimbursements {
    pub entity: RegisteredEntity,
    pub claims: Vec<ClaimView>,
    /// (counterpart slug, currency, receivable minus payable). Display only.
    pub net: Vec<(String, String, i64)>,
    pub findings: Vec<HalfFinding>,
    pub candidates: Vec<Candidate>,
    /// (slug, name) of every other entity, and whether its pair resolves.
    pub pairs: Vec<(String, String, bool)>,
}

fn views(facts: &ClaimFacts, counterpart: &Counterpart) -> Vec<ClaimView> {
    facts
        .claims
        .iter()
        .filter(|c| c.party_id == counterpart.party_id)
        .filter_map(|c| {
            Some(ClaimView {
                instance: c.recipe_instance_id.clone()?,
                obligation_id: c.obligation_id.clone(),
                ledger_account_id: c.ledger_account_id.clone(),
                counterpart: counterpart.slug.clone(),
                direction: c.direction.clone(),
                opened_date: c.opened_date.clone(),
                currency: c.currency.clone(),
                original_minor: c.original_minor,
                remaining_minor: c.remaining_minor,
            })
        })
        .collect()
}

fn free_cash(kernel: &Kernel, hint_ids: &[String]) -> Result<Vec<(CashLine, Leg)>, AppError> {
    let parts = crate::worklist::load_parts(kernel, hint_ids, None)?;
    let mut out = Vec::new();
    for row in crate::review::free_observations(&parts) {
        let Some(ledger) = row.ledger_account_id.clone() else {
            continue;
        };
        out.push((
            CashLine {
                observation_id: row.id.clone(),
                occurred_date: row.occurred_date.clone(),
                direction: row.direction.clone(),
                account_kind: row.account_kind.clone(),
                amount_minor: row.amount_minor,
                currency: row.currency.clone(),
            },
            Leg {
                observation_id: row.id,
                financial_account_id: row.financial_account_id,
                ledger_account_id: ledger,
                account_kind: row.account_kind,
                tracking_mode: row.tracking_mode,
                direction: row.direction,
                amount_minor: row.amount_minor,
                currency: row.currency,
                occurred_date: row.occurred_date,
            },
        ));
    }
    Ok(out)
}

/// Party id per registered entity id.
fn parties(registry: &Registry) -> Result<BTreeMap<String, String>, AppError> {
    Ok(registry
        .list()?
        .into_iter()
        .map(|e| (e.entity_id, e.party_id))
        .collect())
}

/// Instances whose stored spec names a half missing from its target books.
fn writable_specs(
    kernel: &Kernel,
    books: &Books,
    registry: &Registry,
) -> Result<Vec<(HalfSpec, String)>, AppError> {
    let mut out = Vec::new();
    let current: std::collections::BTreeSet<String> = claim_facts(kernel)?
        .halves
        .into_iter()
        .map(|h| h.recipe_instance_id)
        .collect();
    for doc in evidence_documents(kernel, HALF_SPEC_MEDIA_TYPE)? {
        let Some(spec) = evidence_bytes(kernel, &doc.id)?
            .as_deref()
            .and_then(HalfSpec::from_json)
        else {
            continue;
        };
        if !current.contains(&spec.recipe_instance_id) {
            continue;
        }
        let Some(target) = registry
            .list()?
            .into_iter()
            .find(|e| e.entity_id == spec.target_entity_id)
        else {
            continue;
        };
        let (_, theirs) = books.entity_kernel(&target.slug)?;
        let landed = claim_facts(&theirs)?
            .halves
            .iter()
            .any(|h| h.recipe_instance_id == spec.recipe_instance_id);
        if !landed {
            out.push((spec, target.slug));
        }
    }
    Ok(out)
}

/// Claims, net positions, half problems and settlement candidates for one
/// entity against every other entity.
pub fn reimbursements(books: &Books, slug: &str) -> Result<Reimbursements, AppError> {
    let (entity, kernel) = books.entity_kernel(slug)?;
    let registry = books.registry()?;
    let hint_ids = hint_ids(books)?;
    let inputs = cross_inputs(books, &entity)?;
    let party_of = parties(&registry)?;
    let facts = claim_facts(&kernel)?;
    let home_cash = free_cash(&kernel, &hint_ids)?;
    let writable = writable_specs(&kernel, books, &registry)?;
    let mut claims = Vec::new();
    let mut others = BTreeMap::new();
    let mut candidates = Vec::new();
    let mut pairs = Vec::new();
    for counterpart in &inputs.counterparts {
        pairs.push((
            counterpart.slug.clone(),
            counterpart.name.clone(),
            counterpart.resolved(),
        ));
        let (_, their_kernel) = books.entity_kernel(&counterpart.slug)?;
        let their_facts = claim_facts(&their_kernel)?;
        let mine = views(&facts, counterpart);
        let home_view = Counterpart {
            slug: entity.slug.clone(),
            party_id: entity.party_id.clone(),
            ..Counterpart::default()
        };
        let theirs = views(&their_facts, &home_view);
        let their_cash = free_cash(&their_kernel, &hint_ids)?;
        // Both directions: this entity pays the other back, or is paid back.
        for (debtor, debtor_claims, debtor_cash, creditor, creditor_claims, creditor_cash) in [
            (
                &entity.slug,
                &mine,
                &home_cash,
                &counterpart.slug,
                &theirs,
                &their_cash,
            ),
            (
                &counterpart.slug,
                &theirs,
                &their_cash,
                &entity.slug,
                &mine,
                &home_cash,
            ),
        ] {
            let shared = shared_claims(debtor_claims, creditor_claims);
            let mut open: BTreeMap<String, i64> = BTreeMap::new();
            for claim in &shared {
                *open.entry(claim.currency.clone()).or_default() += claim.remaining_minor;
            }
            let d: Vec<CashLine> = debtor_cash.iter().map(|(c, _)| c.clone()).collect();
            let c: Vec<CashLine> = creditor_cash.iter().map(|(c, _)| c.clone()).collect();
            for (di, ci) in settlement_pairs(&d, &c, &open) {
                candidates.push(Candidate {
                    key: settlement_key(
                        debtor,
                        &d[di].observation_id,
                        creditor,
                        &c[ci].observation_id,
                    ),
                    debtor: debtor.clone(),
                    creditor: creditor.clone(),
                    debtor_date: d[di].occurred_date.clone(),
                    creditor_date: c[ci].occurred_date.clone(),
                    amount_minor: d[di].amount_minor,
                    currency: d[di].currency.clone(),
                });
            }
        }
        others.insert(
            counterpart.entity_id.clone(),
            summaries(&their_facts, &party_of),
        );
        claims.extend(mine);
    }
    let by_entity: BTreeMap<&str, &str> = inputs
        .counterparts
        .iter()
        .map(|c| (c.entity_id.as_str(), c.slug.as_str()))
        .collect();
    let home_halves = summaries(&facts, &party_of);
    let findings = half_findings(&entity.entity_id, &home_halves, &others)
        .into_iter()
        .map(|(instance, code)| {
            let half = home_halves.iter().find(|h| h.instance == instance);
            let counterpart = half
                .and_then(|h| by_entity.get(h.counterpart_entity_id.as_str()))
                .map(|s| s.to_string())
                .unwrap_or_default();
            HalfFinding {
                writable: code == "missing_half"
                    && writable
                        .iter()
                        .any(|(spec, _)| spec.recipe_instance_id == instance),
                instance,
                code,
                counterpart,
            }
        })
        .collect();
    claims.sort_by(|a, b| {
        (a.opened_date.as_str(), a.instance.as_str())
            .cmp(&(b.opened_date.as_str(), b.instance.as_str()))
    });
    Ok(Reimbursements {
        net: net_positions(&claims),
        entity,
        claims,
        findings,
        candidates,
        pairs,
    })
}

/// Write the other entity's half of every instance whose half did not land,
/// from the spec stored with this entity's half. Returns how many.
pub fn write_missing_halves(books: &Books, slug: &str) -> Result<usize, AppError> {
    let (entity, kernel) = books.entity_kernel(slug)?;
    let registry = books.registry()?;
    let writable = writable_specs(&kernel, books, &registry)?;
    drop(kernel);
    let mut written = 0;
    for (spec, target) in writable {
        let (_, mut theirs) = books.entity_kernel(&target)?;
        let revision = theirs.revision()?;
        let missing_party = theirs.party(&entity.party_id)?.is_none();
        let set = spec
            .change_set(&claim_ids(&claim_facts(&theirs)?), spec.due_minor())
            .map_err(|code| AppError::new(code, format!("code={code}")))?;
        let mut tx = theirs.begin_transaction(Some(revision)).map_err(kerr)?;
        stage_party(&mut tx, missing_party, &entity.party_id, &entity.name)?;
        stage_changeset(&mut tx, &set).map_err(kerr)?;
        tx.commit().map_err(kerr)?;
        written += 1;
    }
    Ok(written)
}

/// One reimbursement, ready to commit or show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settlement {
    pub key: String,
    pub debtor: RegisteredEntity,
    pub creditor: RegisteredEntity,
    pub amount_minor: i64,
    pub currency: String,
    /// (claim instance, amount paid), oldest first.
    pub allocations: Vec<(String, i64)>,
    /// Both halves, each line labelled with its entity.
    pub lines: Vec<PreviewLine>,
    pub debtor_revision: i64,
    pub creditor_revision: i64,
}

struct SettlementPlan {
    view: Settlement,
    debtor_set: ChangeSet,
    creditor_set: ChangeSet,
}

fn settlement_plan(books: &Books, key: &str) -> Result<SettlementPlan, AppError> {
    let (debtor_slug, debtor_line, creditor_slug, creditor_line) =
        parse_settlement_key(key).ok_or_else(|| AppError::new("gone", "no such reimbursement"))?;
    let hint_ids = hint_ids(books)?;
    let (debtor, debtor_kernel) = books.entity_kernel(&debtor_slug)?;
    let (creditor, creditor_kernel) = books.entity_kernel(&creditor_slug)?;
    let gone = || AppError::new("gone", "that bank line is no longer free");
    let debtor_leg = free_cash(&debtor_kernel, &hint_ids)?
        .into_iter()
        .find(|(c, _)| c.observation_id == debtor_line)
        .ok_or_else(gone)?;
    let creditor_leg = free_cash(&creditor_kernel, &hint_ids)?
        .into_iter()
        .find(|(c, _)| c.observation_id == creditor_line)
        .ok_or_else(gone)?;
    let debtor_facts = claim_facts(&debtor_kernel)?;
    let creditor_facts = claim_facts(&creditor_kernel)?;
    let as_seen = |e: &RegisteredEntity| Counterpart {
        slug: e.slug.clone(),
        party_id: e.party_id.clone(),
        ..Counterpart::default()
    };
    let shared = shared_claims(
        &views(&debtor_facts, &as_seen(&creditor)),
        &views(&creditor_facts, &as_seen(&debtor)),
    );
    let (d, c) = (&debtor_leg.0, &creditor_leg.0);
    let mut open = BTreeMap::new();
    for claim in &shared {
        *open.entry(claim.currency.clone()).or_default() += claim.remaining_minor;
    }
    if settlement_pairs(std::slice::from_ref(d), std::slice::from_ref(c), &open).is_empty() {
        if d.amount_minor > open.get(&d.currency).copied().unwrap_or(0) {
            return Err(AppError::new(
                "settlement_exceeds_claims",
                "code=settlement_exceeds_claims",
            ));
        }
        return Err(AppError::new("settlement_lines", "code=settlement_lines"));
    }
    let allocations = allocate(&shared, &d.currency, d.amount_minor)
        .map_err(|code| AppError::new(code, format!("code={code}")))?;
    let paid: Vec<&SharedClaim> = allocations
        .iter()
        .filter_map(|(instance, _)| shared.iter().find(|s| &s.instance == instance))
        .collect();
    let (Some(first), true) = (
        paid.first(),
        paid.windows(2).all(|w| {
            w[0].debtor_ledger == w[1].debtor_ledger && w[0].creditor_ledger == w[1].creditor_ledger
        }),
    ) else {
        return Err(AppError::new(
            "claims_accounts_differ",
            "code=claims_accounts_differ",
        ));
    };
    let fault =
        |f: accounting_recipes::v2::RecipeFault| AppError::new(f.code, format!("code={}", f.code));
    let debtor_set = expand_cross_entity_settlement(
        &debtor_leg.1,
        &AmazonPart {
            ledger_account_id: first.debtor_ledger.clone(),
            amount_minor: d.amount_minor,
            party_id: Some(creditor.party_id.clone()),
        },
    )
    .map_err(fault)?;
    let creditor_set = expand_cross_entity_settlement(
        &creditor_leg.1,
        &AmazonPart {
            ledger_account_id: first.creditor_ledger.clone(),
            amount_minor: c.amount_minor,
            party_id: Some(debtor.party_id.clone()),
        },
    )
    .map_err(fault)?;
    let mut lines = Vec::new();
    for (entity, kernel, set) in [
        (&debtor, &debtor_kernel, &debtor_set),
        (&creditor, &creditor_kernel, &creditor_set),
    ] {
        for posting in set.groups.iter().flat_map(|g| g.postings.iter()) {
            lines.push(PreviewLine {
                group: entity.name.clone(),
                account_name: kernel
                    .ledger_account(&posting.ledger_account_id)?
                    .map(|row| row.name)
                    .unwrap_or_else(|| posting.ledger_account_id.clone()),
                side: if posting.side == accounting_kernel::v2::Side::Debit {
                    "debit"
                } else {
                    "credit"
                },
                amount_minor: posting.amount_minor,
                currency: posting.currency.clone(),
            });
        }
    }
    Ok(SettlementPlan {
        view: Settlement {
            key: key.to_string(),
            amount_minor: d.amount_minor,
            currency: d.currency.clone(),
            allocations,
            lines,
            debtor_revision: debtor_kernel.revision()?,
            creditor_revision: creditor_kernel.revision()?,
            debtor,
            creditor,
        },
        debtor_set,
        creditor_set,
    })
}

/// The reimbursement a key names, with both halves' lines. No write.
pub fn settlement(books: &Books, key: &str) -> Result<Settlement, AppError> {
    Ok(settlement_plan(books, key)?.view)
}

/// Commit a reimbursement: the debtor's half pays its payable claims, the
/// creditor's half its receivable claims, oldest first. The revisions are
/// the ones the reviewer saw.
pub fn commit_settlement(
    books: &Books,
    key: &str,
    debtor_revision: i64,
    creditor_revision: i64,
) -> Result<(), AppError> {
    let plan = settlement_plan(books, key)?;
    let view = &plan.view;
    if view.debtor_revision != debtor_revision || view.creditor_revision != creditor_revision {
        return Err(AppError::new(
            "stale_revision",
            "the books changed; review again",
        ));
    }
    let (_, mut debtor_kernel) = books.entity_kernel(&view.debtor.slug)?;
    let debtor_claims = claim_ids(&claim_facts(&debtor_kernel)?);
    let settle_rows =
        |claims: &BTreeMap<String, String>| -> Result<Vec<PlannedClaimSettlement>, AppError> {
            view.allocations
                .iter()
                .map(|(instance, amount)| {
                    Ok(PlannedClaimSettlement {
                        line_index: 0,
                        obligation_id: claims
                            .get(instance)
                            .cloned()
                            .ok_or_else(|| AppError::new("claim_gone", "code=claim_gone"))?,
                        amount_minor: *amount,
                    })
                })
                .collect()
        };
    let debtor_rows = settle_rows(&debtor_claims)?;
    let currency = view.currency.clone();
    let amount = view.amount_minor;
    let allocations = view.allocations.clone();
    let creditor_entity = view.creditor.entity_id.clone();
    let debtor_entity = view.debtor.entity_id.clone();
    let debtor_set = plan.debtor_set;
    let creditor_set = plan.creditor_set;
    write_pair(
        books,
        (
            &mut debtor_kernel,
            debtor_revision,
            End {
                slug: &view.debtor.slug,
                party_id: &view.debtor.party_id,
                name: &view.debtor.name,
            },
        ),
        End {
            slug: &view.creditor.slug,
            party_id: &view.creditor.party_id,
            name: &view.creditor.name,
        },
        Vec::new(),
        Box::new(move |instance: &str| {
            let home = as_half(
                debtor_set,
                instance,
                &creditor_entity,
                &currency,
                amount,
                HalfClaims::Settle(debtor_rows),
            );
            let spec = HalfSpec::from_set(
                &creditor_set,
                &creditor_entity,
                &debtor_entity,
                instance,
                SpecClaims::Settle(
                    allocations
                        .iter()
                        .map(|(claim, paid)| (0, claim.clone(), *paid))
                        .collect(),
                ),
            )
            .ok_or_else(|| AppError::new("commit_refused", "half shape"))?;
            Ok((home, spec))
        }),
    )
}

/// Counts-only summary of one entity's reimbursements for the CLI and MCP:
/// no amounts, descriptions or dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReimbursementCounts {
    pub open_receivable: usize,
    pub open_payable: usize,
    pub completed: usize,
    pub candidates: usize,
    pub findings: Vec<HalfFinding>,
    /// (counterpart slug, due-from state, due-to state): saved, named,
    /// invalid or missing.
    pub pairs: Vec<(String, &'static str, &'static str)>,
}

pub fn reimbursement_counts(books: &Books, slug: &str) -> Result<ReimbursementCounts, AppError> {
    let page = reimbursements(books, slug)?;
    let (_, pairs) = pair_accounts(books, slug)?;
    let open = |direction: &str| {
        page.claims
            .iter()
            .filter(|c| c.direction == direction && c.remaining_minor > 0)
            .count()
    };
    Ok(ReimbursementCounts {
        open_receivable: open("receivable"),
        open_payable: open("payable"),
        completed: page
            .claims
            .iter()
            .filter(|c| c.remaining_minor == 0)
            .count(),
        candidates: page.candidates.len(),
        findings: page.findings,
        pairs: pairs
            .into_iter()
            .map(|p| {
                (
                    p.counterpart.slug.clone(),
                    p.counterpart.due_from.code(),
                    p.counterpart.due_to.code(),
                )
            })
            .collect(),
    })
}

/// How to set one entity pair's inter-entity accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairChoice<'a> {
    /// Create "Due from <Name>" and "Due to <Name>" where missing, and save them.
    Create,
    /// Save these existing receivable and payable ledger account ids.
    Accounts { due_from: &'a str, due_to: &'a str },
}

/// Set this entity's inter-entity accounts for one counterpart (web, CLI
/// and MCP). Returns how many accounts were created.
pub fn set_inter_entity_accounts(
    books: &Books,
    slug: &str,
    counterpart: &str,
    choice: PairChoice,
) -> Result<usize, AppError> {
    match choice {
        PairChoice::Create => create_pair_accounts(books, slug, counterpart),
        PairChoice::Accounts { due_from, due_to } => {
            save_pair_accounts(books, slug, counterpart, due_from, due_to).map(|()| 0)
        }
    }
}
