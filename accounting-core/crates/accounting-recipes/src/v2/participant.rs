//! Recipes participant (KIS §3.14). It inserts `refund_links` and nothing else.
//! The kernel does not read the payload.

use accounting_kernel::v2::{
    Code, CommitStagedSet, ContextParticipant, ContextTx, DoctorCheck, Error, Finding, Kernel,
    KernelStaged, ParticipantPayload, Scope, Severity, StageOutcome,
};
use rusqlite::{params, Connection};

pub const PARTICIPANT_ID: &str = "recipes";
pub const CHECK_REFUND_CAP: &str = "recipes.refund_cap";
pub const CHECK_UNSEALED: &str = "recipes.unsealed_rows";

const TABLES: &[&str] = &["refund_links"];
const CODES: &[Code] = &[
    Code::RefundShapeInvalid,
    Code::RefundCapExceeded,
    Code::InvalidShape,
    Code::UnknownTarget,
];

/// One refund link, written with the refund posting in the same commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefundLink {
    pub id: String,
    pub line_index: usize,
    pub purchase_posting_id: String,
    pub amount_minor: i64,
}

struct RecipesParticipant;

pub fn recipes_participant() -> Box<dyn ContextParticipant> {
    Box::new(RecipesParticipant)
}

/// `recipes.refund_cap` (INV-015) and `recipes.unsealed_rows`.
/// A clean database returns no rows, so doctor stays quiet.
pub fn register_recipe_checks(kernel: &mut Kernel) {
    kernel.register_doctor_check(Box::new(RefundCapCheck));
    kernel.register_doctor_check(Box::new(UnsealedRowsCheck));
}

impl ContextParticipant for RecipesParticipant {
    fn id(&self) -> &str {
        PARTICIPANT_ID
    }

    fn owned_tables(&self) -> &'static [&'static str] {
        TABLES
    }

    fn declared_codes(&self) -> &'static [Code] {
        CODES
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn stage(
        &self,
        tx: &mut ContextTx<'_>,
        staged: &KernelStaged,
        payload: Option<&ParticipantPayload>,
    ) -> Result<StageOutcome, Error> {
        let Some(payload) = payload else {
            return Ok(StageOutcome::empty());
        };
        let Some(links) = payload.downcast_ref::<Vec<RefundLink>>() else {
            return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("refund_payload"));
        };
        if links.is_empty() {
            return Ok(StageOutcome::empty());
        }
        let mut rows = 0u32;
        for link in links {
            if !accounting_kernel::v2::is_ulid(&link.id)
                || !accounting_kernel::v2::is_ulid(&link.purchase_posting_id)
                || link.amount_minor <= 0
            {
                return Err(Error::new(Code::InvalidShape, &[], vec![]).with_token("refund_link"));
            }
            let posting_id = staged.line_ids.get(link.line_index).ok_or_else(|| {
                Error::new(Code::InvalidShape, &[], vec![]).with_token("refund_link")
            })?;
            tx.insert_row(
                "refund_links",
                &link.id,
                "INSERT INTO refund_links(id, refund_posting_id, purchase_posting_id, amount_minor)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    link.id,
                    posting_id,
                    link.purchase_posting_id,
                    link.amount_minor
                ],
            )?;
            rows += 1;
        }
        Ok(StageOutcome {
            rows_staged: rows,
            subjects: Vec::new(),
        })
    }

    fn validate(&self, _tx: &ContextTx<'_>, _set: &CommitStagedSet) -> Result<(), Error> {
        Ok(())
    }
}

struct RefundCapCheck;
struct UnsealedRowsCheck;

impl DoctorCheck for RefundCapCheck {
    fn id(&self) -> &'static str {
        CHECK_REFUND_CAP
    }
    fn context(&self) -> &'static str {
        PARTICIPANT_ID
    }
    fn severity(&self) -> Severity {
        Severity::Bugcheck
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, db: &Connection) -> Result<Vec<Finding>, Error> {
        let mut stmt = db
            .prepare(
                "SELECT l.purchase_posting_id
                 FROM refund_links l
                 JOIN journal_postings rp ON rp.id = l.refund_posting_id
                 JOIN accounting_events re ON re.id = rp.event_id
                 WHERE re.superseded_by IS NULL AND re.reverses_id IS NULL
                 GROUP BY l.purchase_posting_id
                 HAVING sum(l.amount_minor) > (
                     SELECT amount_minor FROM journal_postings WHERE id = l.purchase_posting_id
                 )
                 ORDER BY l.purchase_posting_id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(read_err)?;
        let mut ids = Vec::new();
        for row in rows {
            let id = row.map_err(read_err)?;
            if accounting_kernel::v2::is_ulid(&id) && !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![finding(
            CHECK_REFUND_CAP,
            Code::RefundCapExceeded,
            &["INV-015"],
            ids,
        )])
    }
}

impl DoctorCheck for UnsealedRowsCheck {
    fn id(&self) -> &'static str {
        CHECK_UNSEALED
    }
    fn context(&self) -> &'static str {
        PARTICIPANT_ID
    }
    fn severity(&self) -> Severity {
        Severity::Bugcheck
    }
    fn scope(&self) -> Scope {
        Scope::SingleDb
    }
    fn run(&self, db: &Connection) -> Result<Vec<Finding>, Error> {
        let mut stmt = db
            .prepare(
                "SELECT t.id
                 FROM doctor_unsealed_rows d
                 JOIN refund_links t ON t.rowid = d.row_id
                 WHERE d.table_name = 'refund_links'
                 ORDER BY t.id",
            )
            .map_err(read_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(read_err)?;
        let mut ids = Vec::new();
        for row in rows {
            let id = row.map_err(read_err)?;
            if accounting_kernel::v2::is_ulid(&id) && !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![finding(
            CHECK_UNSEALED,
            Code::UnsealedRows,
            &["PR-19"],
            ids,
        )])
    }
}

fn finding(check_id: &'static str, code: Code, refs: &[&str], ids: Vec<String>) -> Finding {
    Finding {
        check_id,
        severity: Severity::Bugcheck,
        code,
        class: code.class(),
        refs: refs.iter().map(|item| (*item).to_string()).collect(),
        ids,
    }
}

fn read_err(_err: rusqlite::Error) -> Error {
    Error::new(Code::StorageFault, &[], vec![])
}
