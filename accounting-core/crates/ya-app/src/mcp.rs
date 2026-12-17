//! `ya mcp`: a Model Context Protocol server over stdio, so an agent harness
//! can work through a folder of statements with the owner.
//!
//! Transport: newline-delimited JSON-RPC 2.0 on stdin/stdout (MCP stdio).
//! Stdout carries protocol messages only. Nothing is logged per request; the
//! binary writes one startup line to stderr. Tool results go only to the
//! owner's own agent: they carry counts, dates, account names, kinds and
//! last 4, and the amounts a problem or a paystub needs, but never a
//! transaction description or more than the last 4 digits of a number.
//! Nothing with an amount goes to stderr or a log. Paths must be inside the
//! allowlisted import roots. No network.
//!
//! Paystub PDFs (earnings statements, detected from their text layer) are a
//! second document kind in the same scan and import: they need no account
//! mapping and are stored as evidence (see [`crate::paystubs`]).
//!
//! Hand-rolled on `serde_json` rather than the `rmcp` SDK: this binary is
//! synchronous and std-only, and the server needs `initialize`, `ping`,
//! `tools/*`, `prompts/*` and `resources/*` and nothing else, so an async
//! runtime and its dependency tree would be most of the build for little gain.

use std::io::{BufRead, Write};
use std::path::PathBuf;

use accounting_kernel::v2::Code;
use serde_json::{json, Map, Value};
use statement_adapter::{is_placeholder_key, UnmappedHeading, UnsupportedDetail};

use crate::accounts::{display_key, list_accounts, AccountForm, AccountListing, KINDS};
use crate::error::AppError;
use crate::extractor_map::{map_path, ExtractorMap};
use crate::institutions::institution_for;
use crate::intake::{
    bad_root_message, create_and_map, discover, import, map_existing, refuse_pass_through,
    resolve_section, scan, Candidate, Format, ImportState, Roots, ScannedFile, SectionTarget,
};
use crate::paystub_json::{add_paystubs, stored_json};
use crate::paystubs::{map_label, partition, process, stored};
use crate::registry::normalize_heading_ref;
use crate::registry::RegisteredEntity;
use crate::relocate::move_account;
use crate::routing::{RoutedFile, SectionStatus};
use crate::scan_detail::{
    account_owed, chain_json, coverage_gap_json, heading_json, issue_json, opening_json,
    statement_owed, sync_into, unsupported_format_json, unsupported_json,
};
use crate::service::Books;
use statement_adapter::ChainKind;

/// Newest first. A client asking for one of these gets it back; otherwise
/// the server answers with the newest.
pub const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub const WORKFLOW: &str = include_str!("mcp_workflow.md");

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

pub struct Server {
    pub books: Books,
    pub roots: Roots,
    /// Extractor override (tests use the synthetic stub).
    pub bankstmt_cmd: Option<String>,
    /// Text extractor for paystub detection. `None`: `YA_PDFTOTEXT`, then
    /// `pdftotext`.
    pub pdftotext_cmd: Option<String>,
}

impl Server {
    pub fn new(data_dir: impl Into<PathBuf>, roots: Roots) -> Self {
        Self {
            books: Books::new(data_dir),
            roots,
            bankstmt_cmd: None,
            pdftotext_cmd: None,
        }
    }

    /// Serve until stdin closes. Each line is one message (or a batch).
    pub fn run(&self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.handle_line(&line) {
                let mut text = reply.to_string();
                text.push('\n');
                output.write_all(text.as_bytes())?;
                output.flush()?;
            }
        }
        Ok(())
    }

    pub fn handle_line(&self, line: &str) -> Option<Value> {
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Array(batch)) => {
                if batch.is_empty() {
                    return Some(error(Value::Null, INVALID_REQUEST, "empty batch"));
                }
                let replies: Vec<Value> = batch
                    .into_iter()
                    .filter_map(|message| self.handle(message))
                    .collect();
                (!replies.is_empty()).then_some(Value::Array(replies))
            }
            Ok(message) => self.handle(message),
            Err(_) => Some(error(Value::Null, PARSE_ERROR, "parse error")),
        }
    }

    /// One message. Notifications (no `id`) and responses get no reply.
    pub fn handle(&self, message: Value) -> Option<Value> {
        let Value::Object(message) = message else {
            return Some(error(Value::Null, INVALID_REQUEST, "invalid request"));
        };
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        let (Some(method), Some(id)) = (method, id) else {
            return match (method, message.get("id")) {
                (None, Some(id))
                    if !message.contains_key("result") && !message.contains_key("error") =>
                {
                    Some(error(id.clone(), INVALID_REQUEST, "invalid request"))
                }
                _ => None,
            };
        };
        let params = message.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools() })),
            "tools/call" => self.call_tool(&params),
            "prompts/list" => Ok(json!({ "prompts": prompts() })),
            "prompts/get" => get_prompt(&params),
            "resources/list" => Ok(json!({ "resources": [{
                "uri": "ya://docs/statement-workflow",
                "name": "statement-workflow",
                "title": "How to import statements with ya",
                "mimeType": "text/markdown",
            }]})),
            "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
            "resources/read" => read_resource(&params),
            _ => Err((METHOD_NOT_FOUND, format!("method not found: {method}"))),
        };
        Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, text)) => error(id, code, &text),
        })
    }

    fn initialize(&self, params: &Value) -> Value {
        let asked = params.get("protocolVersion").and_then(Value::as_str);
        let version = asked
            .filter(|asked| PROTOCOL_VERSIONS.contains(asked))
            .unwrap_or(PROTOCOL_VERSIONS[0]);
        json!({
            "protocolVersion": version,
            "capabilities": {
                "tools": { "listChanged": false },
                "prompts": { "listChanged": false },
                "resources": { "listChanged": false, "subscribe": false },
            },
            "serverInfo": {
                "name": "ya",
                "title": "your-accounting statements",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "instructions": WORKFLOW,
        })
    }

    fn call_tool(&self, params: &Value) -> Result<Value, (i64, String)> {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or((INVALID_PARAMS, "tools/call needs a tool name".to_string()))?;
        let empty = Map::new();
        let args = match params.get("arguments") {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(args)) => args,
            Some(_) => return Err((INVALID_PARAMS, "arguments must be an object".to_string())),
        };
        let outcome = match name {
            "list_entities" => self.list_entities(),
            "create_entity" => self.create_entity(args),
            "list_accounts" => self.list_accounts(args),
            "scan_statements" => self.scan_statements(args),
            "create_account" => self.create_account(args),
            "map_account" => self.map_account(args),
            "import_statements" => self.import_statements(args),
            "move_account" => self.move_account(args),
            "resolve_account_issue" => self.resolve_account_issue(args),
            "map_heading" => self.map_heading(args),
            "ignore_heading" => self.ignore_heading(args),
            "list_paystubs" => self.list_paystubs(args),
            "map_paystub_label" => self.map_paystub_label(args),
            "import_monarch_hints" => self.import_monarch_hints(args),
            "import_mortgage_statement" => self.import_mortgage_statement(args),
            "import_amazon_orders" => self.import_amazon_orders(args),
            "worklist_counts" => self.worklist_counts(args),
            "list_reimbursements" => self.list_reimbursements(args),
            "set_inter_entity_accounts" => self.set_inter_entity_accounts(args),
            _ => return Err((INVALID_PARAMS, format!("unknown tool: {name}"))),
        };
        Ok(match outcome {
            Ok(value) => tool_result(value, false),
            Err(err) => tool_result(
                json!({ "error": { "code": err.code, "message": err.message } }),
                true,
            ),
        })
    }

    // ----- tools --------------------------------------------------------

    fn list_entities(&self) -> Result<Value, AppError> {
        let registry = self.books.registry()?;
        let mut entities = Vec::new();
        for entity in registry.list()? {
            let accounts = registry
                .open_checked(&entity.slug)
                .ok()
                .and_then(|(_, kernel)| kernel.list_financial_accounts().ok())
                .map(|accounts| accounts.len());
            entities.push(json!({
                "slug": entity.slug,
                "name": entity.name,
                "accounts": accounts,
            }));
        }
        Ok(json!({
            "entities": entities,
            "data_dir_has_config": self.books.config_path().is_file(),
            "import_roots": self.roots.resolve().valid.len(),
            "missing_import_roots": self.root_warnings(),
        }))
    }

    fn create_entity(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let name = text(args, "name")?;
        let entity = self.books.registry()?.create_entity(name)?;
        Ok(json!({ "entity": entity_json(&entity) }))
    }

    fn list_accounts(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let wanted = optional_text(args, "entity")?;
        let registry = self.books.registry()?;
        let entities = match wanted {
            Some(slug) => vec![self.books.entity_kernel(slug)?.0],
            None => registry.list()?,
        };
        let config = self.books.config()?;
        let mut out = Vec::new();
        for entity in entities {
            let (entity, kernel) = self.books.entity_kernel(&entity.slug)?;
            for listing in list_accounts(&kernel)? {
                let mappings: Vec<Value> = config
                    .iter()
                    .flat_map(|config| config.account.iter())
                    .filter(|row| {
                        row.financial_account_id == listing.account.id
                            && row.entity.as_deref().is_none_or(|slug| slug == entity.slug)
                    })
                    .map(|row| {
                        json!({
                            "bank": row.bank,
                            "statement_kind": row.kind,
                            "key": display_key(&row.key),
                            "entity_named": row.entity.is_some(),
                        })
                    })
                    .collect();
                out.push(account_json(&entity, &listing, mappings));
            }
        }
        Ok(json!({ "accounts": out }))
    }

    fn candidates(&self, args: &Map<String, Value>) -> Result<(Vec<Candidate>, u32), AppError> {
        let mut paths = Vec::new();
        if let Some(path) = optional_text(args, "path")? {
            paths.push(PathBuf::from(path));
        }
        match args.get("paths") {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                for item in items {
                    let path = item
                        .as_str()
                        .ok_or_else(|| AppError::new("paths", "paths must be strings"))?;
                    paths.push(PathBuf::from(path));
                }
            }
            Some(_) => return Err(AppError::new("paths", "paths must be an array of strings")),
        }
        if paths.is_empty() {
            return Err(AppError::new("path", "give a file or folder path"));
        }
        let recursive = flag(args, "recursive")?;
        let found = discover(&self.roots, &paths, recursive)?;
        Ok((found.files, found.ignored))
    }

    /// One `bad_root` warning per configured root that does not exist now.
    fn root_warnings(&self) -> Vec<Value> {
        self.roots
            .resolve()
            .missing
            .iter()
            .map(|root| {
                json!({
                    "code": "bad_root",
                    "root": root.to_string_lossy(),
                    "message": bad_root_message(std::slice::from_ref(root)),
                })
            })
            .collect()
    }

    fn with_root_warnings(&self, mut value: Value) -> Value {
        let warnings = self.root_warnings();
        if !warnings.is_empty() {
            value["root_warnings"] = Value::Array(warnings);
        }
        value
    }

    fn scan_statements(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let (files, ignored) = self.candidates(args)?;
        let (paystubs, files) = partition(&files, self.pdftotext_cmd.as_deref());
        let scanned = scan(&self.books, &files, self.bankstmt_cmd.as_deref())?;
        let mut value = scan_json(&scanned, ignored);
        add_paystubs(&mut value, &process(&self.books, &paystubs, false)?);
        Ok(self.with_root_warnings(value))
    }

    fn section_arg(&self, args: &Map<String, Value>) -> Result<Option<SectionRef>, AppError> {
        let value = match args.get("section") {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::Object(value)) => value,
            Some(_) => {
                return Err(AppError::new(
                    "section",
                    "section must be {\"file\": \"...\", \"index\": n} from scan_statements",
                ))
            }
        };
        let file = text(value, "file")?;
        let index = value
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|index| usize::try_from(index).ok())
            .ok_or_else(|| AppError::new("section", "section.index must be a number"))?;
        Ok(Some(SectionRef {
            file: PathBuf::from(file),
            index,
        }))
    }

    fn create_account(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let entity = text(args, "entity")?;
        let reference = self.section_arg(args)?;
        let section = match &reference {
            Some(reference) => {
                let resolved = resolve_section(
                    &self.books,
                    &self.roots,
                    &reference.file,
                    reference.index,
                    self.bankstmt_cmd.as_deref(),
                )?;
                refuse_pass_through(&resolved)?;
                Some(resolved.section)
            }
            None => None,
        };
        let last4 = match optional_text(args, "last4")? {
            Some(last4) => last4.to_string(),
            None => section
                .as_ref()
                .and_then(|section| section.last4.clone())
                .unwrap_or_default(),
        };
        let form = AccountForm {
            name: text(args, "name")?.to_string(),
            kind: text(args, "kind")?.to_string(),
            tracking_mode: optional_text(args, "tracking_mode")?
                .unwrap_or("transparent")
                .to_string(),
            institution: optional_text(args, "institution")?
                .or_else(|| {
                    section
                        .as_ref()
                        .and_then(|section| institution_for(&section.bank))
                })
                .unwrap_or("")
                .to_string(),
            last4,
        };
        let (entity, created) = create_and_map(&self.books, entity, &form, section.as_ref())?;
        let (_, kernel) = self.books.entity_kernel(&entity.slug)?;
        let listing = list_accounts(&kernel)?
            .into_iter()
            .find(|listing| listing.account.id == created.financial_account_id)
            .ok_or_else(|| AppError::new("account", "the new account cannot be read back"))?;
        let mappings = section
            .iter()
            .map(|section| {
                json!({
                    "bank": section.bank,
                    "statement_kind": section.kind,
                    "key": display_key(&section.key),
                    "entity_named": true,
                })
            })
            .collect();
        Ok(json!({
            "account": account_json(&entity, &listing, mappings),
            "mapped": section.is_some(),
        }))
    }

    fn map_account(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let entity = text(args, "entity")?;
        let id = text(args, "financial_account_id")?;
        let reference = self
            .section_arg(args)?
            .ok_or_else(|| AppError::new("section", "give the section from scan_statements"))?;
        let resolved = resolve_section(
            &self.books,
            &self.roots,
            &reference.file,
            reference.index,
            self.bankstmt_cmd.as_deref(),
        )?;
        refuse_pass_through(&resolved)?;
        let section = resolved.section;
        let entity = map_existing(&self.books, entity, id, &section)?;
        Ok(json!({
            "mapped": {
                "entity": entity.slug,
                "financial_account_id": id,
                "bank": section.bank,
                "statement_kind": section.kind,
                "key": display_key(&section.key),
            }
        }))
    }

    fn import_statements(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let (files, ignored) = self.candidates(args)?;
        let (paystubs, files) = partition(&files, self.pdftotext_cmd.as_deref());
        if flag(args, "dry_run")? {
            let scanned = scan(&self.books, &files, self.bankstmt_cmd.as_deref())?;
            let mut value = scan_json(&scanned, ignored);
            add_paystubs(&mut value, &process(&self.books, &paystubs, false)?);
            value["dry_run"] = json!(true);
            return Ok(self.with_root_warnings(value));
        }
        let routed = import(&self.books, &files, self.bankstmt_cmd.as_deref())?;
        let mut value = import_json(&files, &routed, ignored);
        add_paystubs(&mut value, &process(&self.books, &paystubs, true)?);
        Ok(self.with_root_warnings(value))
    }

    /// Read-only worklist counts for one entity (slice 10). The same report
    /// as GET /e/{slug}/worklist.json, without its rows: counts only.
    fn worklist_counts(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let slug = text(args, "entity")?;
        let month = optional_text(args, "month")?;
        if month.is_some_and(|value| !crate::worklist::is_month(value.trim())) {
            return Err(AppError::new("month", "month must be YYYY-MM"));
        }
        let (entity, kernel) = self.books.entity_kernel(slug)?;
        let hints: Vec<String> = self
            .books
            .config()
            .ok()
            .flatten()
            .and_then(|config| config.hint_feed_id)
            .into_iter()
            .collect();
        let report = crate::worklist::load(&kernel, &hints, month.map(str::trim))?;
        let mut value = crate::worklist::to_json(&report);
        if let Some(object) = value.as_object_mut() {
            object.remove("rows");
            object.insert("entity".to_string(), entity_json(&entity));
        }
        Ok(value)
    }

    /// Stored paystubs, newest first, re-checked against the current label
    /// map.
    fn list_paystubs(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let limit = match args.get("limit") {
            None | Some(Value::Null) => 50,
            Some(value) => value
                .as_u64()
                .filter(|n| (1..=500).contains(n))
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| AppError::new("limit", "limit must be 1 to 500"))?,
        };
        Ok(stored_json(&stored(&self.books, limit)?))
    }

    /// Map a paystub line label to a recipe role in the owner's local map.
    fn map_paystub_label(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let section = text(args, "section")?;
        let label = text(args, "label")?;
        let role = text(args, "role")?;
        map_label(&self.books, section, label, role)?;
        Ok(json!({
            "mapped_label": { "section": section, "label": label, "role": role },
            "map_file": "local/paystub-labels.toml (in the data directory, never committed)",
            "next_step": "Stored stubs pick this up at once: list_paystubs (or scan the file again) shows them re-checked.",
        }))
    }

    /// Import a Monarch CSV as hint observations. Results are counts only.
    fn import_monarch_hints(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let path = text(args, "path")?;
        let checked = self.roots.check(std::path::Path::new(path))?;
        let csv = std::fs::read_to_string(&checked)
            .map_err(|_| AppError::new("file", "cannot read the file"))?;
        let complete_snapshot = flag(args, "complete_snapshot")?;
        if flag(args, "dry_run")? {
            let preview = crate::hints::preview_csv(&self.books, &csv, complete_snapshot)?;
            return Ok(json!({
                "dry_run": true,
                "complete_snapshot": complete_snapshot,
                "data_rows": preview.data_rows,
                "would_void": preview.would_void,
                "still_voided": preview.still_voided,
                "accounts": preview.accounts.iter().map(|account| json!({
                    "last4": account.last4,
                    "monarch_account": account.monarch_account,
                    "entity": account.entity,
                    "payroll": account.payroll,
                    "rows": account.rows,
                })).collect::<Vec<_>>(),
            }));
        }
        let report = crate::hints::import_csv(&self.books, &csv, complete_snapshot)?;
        Ok(json!({
            "data_rows": report.data_rows,
            "inserted": report.inserted,
            "revised": report.revised,
            "unchanged": report.unchanged,
            "voided": report.voided,
            "still_voided": report.still_voided,
            "worklist": {
                "unreviewed": report.worklist.unreviewed,
                "interpreted": report.worklist.interpreted,
                "reconciled": report.worklist.reconciled,
            },
        }))
    }

    /// Import one mortgage servicer statement (slice 11) into an entity: it
    /// is stored as evidence for the loan with its last 4 and linked to the
    /// one bank debit it explains. No amounts in the result.
    fn import_mortgage_statement(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let slug = text(args, "entity")?;
        let path = text(args, "path")?;
        let checked = self.roots.check(std::path::Path::new(path))?;
        let bytes =
            std::fs::read(&checked).map_err(|_| AppError::new("file", "cannot read the file"))?;
        let file = crate::mortgage::import_file_into(
            &self.books,
            slug,
            &bytes,
            self.pdftotext_cmd.as_deref(),
        )?;
        if file.statements.len() == 1 {
            let report = &file.statements[0];
            return Ok(json!({
                "document_id": report.document_id,
                "loan_account_id": report.loan_account_id,
                "loan_last4": report.loan_last4,
                "payment_date": report.payment_date,
                "outcome": report.outcome,
                "new_document": report.new_document,
                "payments": 1,
                "skipped_activity_rows": file.skipped_activity_rows,
                "next_step": match report.outcome {
                    "unmatched" => "No bank debit matches yet. Import the bank statement, then import this file again to link it.",
                    _ => "Open the review page in ya serve: the debit is a mortgage_payment group with legs from this statement.",
                },
            }));
        }
        let outcome = file.summary_outcome();
        let statements: Vec<Value> = file
            .statements
            .iter()
            .map(|r| {
                json!({
                    "document_id": r.document_id,
                    "loan_account_id": r.loan_account_id,
                    "loan_last4": r.loan_last4,
                    "payment_date": r.payment_date,
                    "outcome": r.outcome,
                    "new_document": r.new_document,
                })
            })
            .collect();
        Ok(json!({
            "loan_last4": file.loan_last4,
            "outcome": outcome,
            "payments": file.statements.len(),
            "statements": statements,
            "skipped_activity_rows": file.skipped_activity_rows,
            "next_step": match outcome {
                "no_payments" => "No payment rows were listed on this statement; nothing was stored.",
                "unmatched" => "No bank debit matches yet. Import the bank statement, then import this file again to link it.",
                _ => "Open the review page in ya serve: each linked debit is a mortgage_payment group with legs from this statement.",
            },
        }))
    }

    /// Import the Amazon order export (slice 12) into an entity: a file, or
    /// the unzipped Your Orders folder. Files are stored as evidence; the
    /// result is counts only, never products, order ids or amounts.
    fn import_amazon_orders(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let slug = text(args, "entity")?;
        let path = text(args, "path")?;
        let checked = self.roots.check(std::path::Path::new(path))?;
        let paths = crate::amazon::export_paths(&checked);
        let mut files = Vec::new();
        for file in &paths {
            let file = self.roots.check(file)?;
            files.push(
                std::fs::read(&file).map_err(|_| AppError::new("file", "cannot read the file"))?,
            );
        }
        if files.is_empty() {
            return Err(AppError::new(
                "amazon_file",
                "no Amazon export files at that path",
            ));
        }
        let (reports, summary) = crate::amazon::import_into(&self.books, slug, &files)?;
        Ok(json!({
            "files": reports.iter().map(|r| json!({
                "kind": r.kind.code(),
                "rows": r.rows,
                "new_document": r.new_document,
            })).collect::<Vec<_>>(),
            "items": summary.items,
            "charges": summary.charges,
            "matched_charges": summary.matched_charges,
            "tied_charges": summary.tied_charges,
            "refunds": summary.refunds,
            "matched_refunds": summary.matched_refunds,
            "bounded": summary.bounded,
            "next_step": "Open the review page in ya serve: matched card lines are amazon_order or amazon_refund groups with a leg per category and entity.",
        }))
    }

    /// Counts of one entity's cross-entity claims (ADR 0013): open and
    /// completed claims, settlement candidates, half findings and how each
    /// pair's inter-entity accounts resolve. No amounts or dates. Settling
    /// stays on the review page, where both legs are shown first.
    fn list_reimbursements(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let slug = text(args, "entity")?;
        let counts = crate::reimburse::reimbursement_counts(&self.books, slug)?;
        Ok(json!({
            "open_receivable": counts.open_receivable,
            "open_payable": counts.open_payable,
            "completed": counts.completed,
            "settlement_candidates": counts.candidates,
            "findings": counts.findings.iter().map(|f| json!({
                "instance": f.instance,
                "code": f.code,
                "counterpart": f.counterpart,
                "writable": f.writable,
            })).collect::<Vec<_>>(),
            "pairs": counts.pairs.iter().map(|(slug, from, to)| json!({
                "counterpart": slug,
                "due_from": from,
                "due_to": to,
            })).collect::<Vec<_>>(),
            "next_step": "Open the Reimbursements tab in ya serve to see both entities' legs and settle.",
        }))
    }

    /// Choose or create the due-from and due-to accounts this entity uses
    /// with one other entity (saved in recipe_defaults).
    fn set_inter_entity_accounts(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        use crate::reimburse::PairChoice;
        let slug = text(args, "entity")?;
        let counterpart = text(args, "counterpart")?;
        let create = args.get("create").and_then(Value::as_bool).unwrap_or(false);
        let due_from = optional_text(args, "due_from")?;
        let due_to = optional_text(args, "due_to")?;
        let choice = match (create, due_from, due_to) {
            (true, None, None) => PairChoice::Create,
            (false, Some(due_from), Some(due_to)) => PairChoice::Accounts { due_from, due_to },
            _ => {
                return Err(AppError::new(
                    "arguments",
                    "pass create: true, or both due_from and due_to",
                ))
            }
        };
        let created =
            crate::reimburse::set_inter_entity_accounts(&self.books, slug, counterpart, choice)?;
        Ok(json!({ "created_accounts": created, "saved": true }))
    }

    /// The owner accepts an open statement chain issue, with a note
    /// (ADR 0014). It stays in the account's history as resolved.
    fn resolve_account_issue(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let entity = text(args, "entity")?;
        let issue_id = text(args, "issue_id")?;
        // A blank note reaches the kernel, which refuses it as `note`.
        let note = args.get("note").and_then(Value::as_str).unwrap_or("");
        let (entity, mut kernel) = self.books.entity_kernel(entity)?;
        let issue = match kernel.resolve_account_issue(issue_id, note) {
            Ok(issue) => issue,
            Err(err) => {
                return Err(match (err.code, err.token) {
                    (Code::UnknownTarget, _) => {
                        AppError::new("issue", "no issue with that id in this entity")
                    }
                    (_, Some("note")) => {
                        AppError::new("note", "give the owner's note (1 to 500 characters)")
                    }
                    (_, Some("not_open")) => {
                        AppError::new("issue", "that issue is already cleared or resolved")
                    }
                    _ => AppError::from(err),
                })
            }
        };
        let owed = kernel
            .financial_account(&issue.financial_account_id)
            .ok()
            .flatten()
            .is_some_and(|account| account_owed(&account.kind));
        Ok(json!({ "entity": entity.slug, "issue": issue_json(&issue, owed) }))
    }

    /// Add an unmapped heading to the extractor's map (the same edit as
    /// `ya serve`'s Extractor map page), so the next scan reads that section.
    fn map_heading(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let reference = text(args, "heading_ref")?;
        let key = text(args, "key")?;
        let last4 = optional_text(args, "last4")?;
        let normalized = normalize_heading_ref(reference).ok_or_else(|| {
            AppError::new(
                "heading",
                "heading_ref must be <bank>:<heading>, as the scan reported it",
            )
        })?;
        if is_placeholder_key(key.trim()) {
            return Err(AppError::new("key", "choose a key of your own"));
        }
        let (bank, heading) = normalized
            .split_once(':')
            .ok_or_else(|| AppError::new("heading", "heading_ref must be <bank>:<heading>"))?;
        let path = map_path(self.books.data_dir());
        let mut map = ExtractorMap::load(&path)?;
        map.upsert_heading(bank, heading, key, last4)?;
        map.save(&path)?;
        let unignored = self
            .books
            .registry()?
            .set_heading_ignored(&normalized, false)?;
        Ok(json!({
            "mapped_heading": {
                "heading_ref": normalized,
                "key": display_key(key.trim()),
                "last4": last4,
                "was_ignored": unignored,
            },
            "next_step": "scan_statements again: the section now appears with this key, ready to create or map its account.",
        }))
    }

    /// Ignore (or stop ignoring) a heading for this data directory.
    fn ignore_heading(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let reference = text(args, "heading_ref")?;
        let ignore = match args.get("ignore") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err(AppError::new("arguments", "ignore must be true or false")),
        };
        let registry = self.books.registry()?;
        let changed = registry.set_heading_ignored(reference, ignore)?;
        let normalized = normalize_heading_ref(reference).unwrap_or_default();
        Ok(json!({
            "heading_ref": normalized,
            "ignored": ignore,
            "changed": changed,
            "ignored_headings": registry.ignored_headings()?.into_iter().collect::<Vec<_>>(),
        }))
    }

    /// Reuses `ya serve`'s move (`relocate::move_account`): the account, its
    /// imported data and its mapping rows go to the target entity, or the
    /// move is refused with every reason and nothing is written.
    fn move_account(&self, args: &Map<String, Value>) -> Result<Value, AppError> {
        let source = text(args, "entity")?;
        let target = text(args, "target_entity")?;
        let id = text(args, "financial_account_id")?;
        let outcome = move_account(self.books.data_dir(), source, target, id)?;
        Ok(json!({
            "moved": {
                "account_name": outcome.account_name,
                "financial_account_id": id,
                "from": source,
                "to": target,
                "rows": outcome.moved,
                "commits_resealed": outcome.commits,
                "mappings_repointed": outcome.mappings,
                "summary": outcome.summary(),
            }
        }))
    }
}

struct SectionRef {
    file: PathBuf,
    index: usize,
}

// ----- JSON shapes ------------------------------------------------------

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_result(value: Value, is_error: bool) -> Value {
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": value,
        "isError": is_error,
    })
}

fn text<'a>(args: &'a Map<String, Value>, name: &str) -> Result<&'a str, AppError> {
    optional_text(args, name)?
        .ok_or_else(|| AppError::new("arguments", format!("{name} is required")))
}

fn optional_text<'a>(
    args: &'a Map<String, Value>,
    name: &str,
) -> Result<Option<&'a str>, AppError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if value.trim().is_empty() => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(_) => Err(AppError::new(
            "arguments",
            format!("{name} must be a string"),
        )),
    }
}

fn flag(args: &Map<String, Value>, name: &str) -> Result<bool, AppError> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(AppError::new(
            "arguments",
            format!("{name} must be true or false"),
        )),
    }
}

fn entity_json(entity: &RegisteredEntity) -> Value {
    json!({ "slug": entity.slug, "name": entity.name })
}

fn account_json(
    entity: &RegisteredEntity,
    listing: &AccountListing,
    mappings: Vec<Value>,
) -> Value {
    let account = &listing.account;
    json!({
        "entity": entity.slug,
        "financial_account_id": account.id,
        "name": account.name,
        "kind": account.kind,
        "currency": account.currency,
        "tracking_mode": account.tracking_mode,
        "institution": account.institution,
        "last4": account.last4,
        "ledger_accounts": listing.ledger.iter().map(|ledger| json!({
            "id": ledger.id,
            "name": ledger.name,
            "account_type": ledger.account_type,
            "kind": ledger.kind,
        })).collect::<Vec<_>>(),
        "mappings": mappings,
        "open_issues": listing
            .open_issues
            .iter()
            .map(|issue| issue_json(issue, account_owed(&account.kind)))
            .collect::<Vec<_>>(),
        "coverage_gaps": listing
            .coverage_gaps
            .iter()
            .map(|gap| coverage_gap_json(gap, account_owed(&account.kind)))
            .collect::<Vec<_>>(),
        "opening_balance": listing
            .opening
            .as_ref()
            .map(opening_json),
    })
}

fn path_text(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

fn scan_json(files: &[ScannedFile], ignored: u32) -> Value {
    let mut totals = Map::new();
    let mut bump = |status: &str| {
        let count = totals.get(status).and_then(Value::as_u64).unwrap_or(0) + 1;
        totals.insert(status.to_string(), json!(count));
    };
    let mut out = Vec::new();
    for file in files {
        let mut sections = Vec::new();
        for scanned in &file.sections {
            let section = &scanned.section;
            let mut value = json!({
                "section": { "file": path_text(&file.path), "index": scanned.index },
                "bank": section.bank,
                "layout": section.layout,
                "statement_kind": section.kind,
                "product": section.product,
                "key": display_key(&section.key),
                "last4": section.last4,
                "period": { "start": section.period_start, "end": section.period_end },
                "transactions": section.transactions,
                "suggested_kind": scanned.suggested_kind,
                "suggested_institution": scanned.institution,
                "pass_through": scanned.pass_through,
            });
            let status = match &scanned.target {
                SectionTarget::Unmapped if scanned.pass_through => "pass_through",
                SectionTarget::Unmapped => "unmapped",
                SectionTarget::Ambiguous => "ambiguous_mapping",
                SectionTarget::Broken { column, message } => {
                    value["problem"] = json!({ "column": column, "message": message });
                    "mapping_broken"
                }
                SectionTarget::Mapped {
                    entity,
                    financial_account_id,
                    account_name,
                    account_kind,
                    tracking_mode,
                } => {
                    value["mapped_to"] = json!({
                        "entity": entity.slug,
                        "financial_account_id": financial_account_id,
                        "name": account_name,
                        "kind": account_kind,
                        "tracking_mode": tracking_mode,
                    });
                    match &scanned.state {
                        ImportState::NotChecked => "mapped",
                        ImportState::Ready(preview) | ImportState::AlreadyImported(preview) => {
                            value["would_import"] = json!({
                                "new": preview.new,
                                "revised": preview.revised,
                                "unchanged": preview.unchanged,
                                "closing_already_recorded": preview.closings_recorded == preview.sections,
                            });
                            if !preview.chain.is_empty() {
                                value["chain"] = json!(preview
                                    .chain
                                    .iter()
                                    .map(|detail| chain_json(detail, statement_owed(&section.kind)))
                                    .collect::<Vec<_>>());
                            }
                            if preview
                                .chain
                                .iter()
                                .any(|detail| detail.kind == ChainKind::BalanceMismatch)
                            {
                                bump("balance_mismatches");
                            }
                            if preview
                                .chain
                                .iter()
                                .any(|detail| detail.kind == ChainKind::CoverageGap)
                            {
                                bump("coverage_gaps");
                            }
                            if matches!(scanned.state, ImportState::AlreadyImported(_)) {
                                "already_imported"
                            } else {
                                "ready"
                            }
                        }
                        ImportState::WouldFail { column, message } => {
                            value["problem"] = json!({ "column": column, "message": message });
                            "would_fail"
                        }
                    }
                }
            };
            if !scanned.open_issues.is_empty() {
                value["open_issues"] = json!(scanned
                    .open_issues
                    .iter()
                    .map(|issue| issue_json(issue, statement_owed(&section.kind)))
                    .collect::<Vec<_>>());
            }
            if !scanned.fills_gaps.is_empty() {
                value["fills_coverage_gaps"] = json!(scanned
                    .fills_gaps
                    .iter()
                    .map(|gap| coverage_gap_json(gap, statement_owed(&section.kind)))
                    .collect::<Vec<_>>());
            }
            if let Some(note) = &scanned.mapping_note {
                value["mapping_note"] = json!(note);
            }
            value["status"] = json!(status);
            bump(status);
            sections.push(value);
        }
        let mut entry = json!({
            "file": path_text(&file.path),
            "format": file.format.as_str(),
            "sections": sections,
        });
        headings_into(
            &mut entry,
            &file.unmapped_headings,
            file.ignored_headings,
            &mut bump,
        );
        if let Some((column, message)) = &file.error {
            entry["error"] = file_error_json(column, message, file.unsupported.as_ref());
            bump("file_error");
        }
        out.push(entry);
    }
    json!({
        "files": out,
        "summary": Value::Object(totals),
        "ignored_files": ignored,
    })
}

/// Unmapped-heading warnings and the ignored count on a file entry.
fn headings_into(
    entry: &mut Value,
    headings: &[UnmappedHeading],
    ignored: u32,
    bump: &mut impl FnMut(&str),
) {
    if !headings.is_empty() {
        entry["warnings"] = json!(headings
            .iter()
            .map(|heading| {
                let mut value = heading_json(heading);
                value["code"] = json!("unmapped_heading");
                value
            })
            .collect::<Vec<_>>());
        for _ in headings {
            bump("unmapped_headings");
        }
    }
    if ignored > 0 {
        entry["ignored_headings"] = json!(ignored);
    }
}

/// A file-level error, with the reason and next step for refused files.
fn file_error_json(column: &str, message: &str, unsupported: Option<&UnsupportedDetail>) -> Value {
    let mut value = json!({ "column": column, "message": message });
    let detail = match column {
        "unsupported" => unsupported_json(unsupported),
        "unsupported_format" => unsupported_format_json(),
        _ => return value,
    };
    if let (Value::Object(target), Value::Object(extra)) = (&mut value, detail) {
        target.extend(extra);
    }
    value
}

fn import_json(files: &[Candidate], routed: &[RoutedFile], ignored: u32) -> Value {
    let mut totals = Map::new();
    let mut bump = |status: &str| {
        let count = totals.get(status).and_then(Value::as_u64).unwrap_or(0) + 1;
        totals.insert(status.to_string(), json!(count));
    };
    let mut out = Vec::new();
    let mut routed = routed.iter();
    for file in files {
        if file.format == Format::Unsupported {
            bump("file_error");
            out.push(json!({
                "file": path_text(&file.path),
                "format": file.format.as_str(),
                "error": file_error_json("unsupported_format", "QFX, OFX, QBO and CSV are not imported yet", None),
                "sections": [],
            }));
            continue;
        }
        let Some(result) = routed.next() else {
            continue;
        };
        let sections: Vec<Value> = result
            .sections
            .iter()
            .map(|section| {
                let mut value = json!({
                    "section": { "file": path_text(&result.path), "index": section.section },
                    "bank": section.bank,
                    "statement_kind": section.kind,
                    "product": section.product,
                    "key": display_key(&section.key),
                    "last4": section.last4,
                    "entity": section.entity.as_ref().map(|entity| entity.slug.clone()),
                    "pass_through": section.pass_through,
                });
                let status = match &section.status {
                    SectionStatus::Imported {
                        inserted,
                        revised,
                        unchanged,
                    } => {
                        value["counts"] = json!({
                            "inserted": inserted, "revised": revised, "unchanged": unchanged,
                        });
                        "imported"
                    }
                    SectionStatus::Skipped => "skipped_already_imported",
                    SectionStatus::Unmapped if section.pass_through => "pass_through",
                    SectionStatus::Unmapped => "unmapped",
                    SectionStatus::Failed { column, message } => {
                        value["problem"] = json!({ "column": column, "message": message });
                        "failed"
                    }
                };
                if let Some(sync) = &section.issues {
                    sync_into(&mut value, sync, statement_owed(&section.kind));
                    if !sync.opened.is_empty() {
                        bump("issues_opened");
                    }
                    if !sync.cleared.is_empty() {
                        bump("issues_cleared");
                    }
                    if !sync.gaps_filled.is_empty() {
                        bump("gaps_filled");
                    }
                    if !sync.gaps.is_empty() {
                        bump("coverage_gaps");
                    }
                }
                if let Some(note) = &section.mapping_note {
                    value["mapping_note"] = json!(note);
                }
                value["status"] = json!(status);
                bump(status);
                value
            })
            .collect();
        let mut entry = json!({
            "file": path_text(&result.path),
            "format": file.format.as_str(),
            "sections": sections,
        });
        headings_into(
            &mut entry,
            &result.unmapped_headings,
            result.ignored_headings,
            &mut bump,
        );
        if let Some((column, message)) = &result.error {
            entry["error"] = file_error_json(column, message, result.unsupported.as_ref());
            bump("file_error");
        }
        out.push(entry);
    }
    json!({
        "files": out,
        "summary": Value::Object(totals),
        "ignored_files": ignored,
        "dry_run": false,
    })
}

// ----- catalog ----------------------------------------------------------

fn section_schema() -> Value {
    json!({
        "type": "object",
        "description": "A statement account section, exactly as scan_statements returned it in `section`.",
        "properties": {
            "file": { "type": "string" },
            "index": { "type": "integer", "minimum": 0 },
        },
        "required": ["file", "index"],
        "additionalProperties": false,
    })
}

fn paths_properties() -> Value {
    json!({
        "path": { "type": "string", "description": "A statement file or a folder, inside an import root." },
        "paths": { "type": "array", "items": { "type": "string" }, "description": "Several files or folders." },
        "recursive": { "type": "boolean", "description": "Walk sub-folders too. Default false." },
    })
}

pub fn tools() -> Value {
    let kinds: Vec<&str> = KINDS.iter().map(|(kind, _)| *kind).collect();
    let read_only = json!({ "readOnlyHint": true, "openWorldHint": false });
    let write = json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": false });
    let scan_props = paths_properties();
    let mut import_props = paths_properties();
    import_props["dry_run"] = json!({ "type": "boolean", "description": "Report what would happen, write nothing. Default false." });
    json!([
        {
            "name": "list_entities",
            "title": "List entities",
            "description": "List the entities (separate sets of books) in this data directory. There may be none yet.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": read_only,
        },
        {
            "name": "create_entity",
            "title": "Create entity",
            "description": "Create an entity (its own database). Only with a name the owner gave you; never invent one.",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string", "minLength": 1, "maxLength": 120 } },
                "required": ["name"],
                "additionalProperties": false,
            },
            "annotations": write,
        },
        {
            "name": "list_accounts",
            "title": "List accounts",
            "description": "List financial accounts with kind, tracking mode, institution, last 4, ledger accounts, statement mappings, open account issues (balance mismatches between adjacent statements, with issue_id), coverage_gaps (information: uncovered dates more than 7 days long and the net movement there; never resolved) and opening_balance (as_of and opening_source of the opening derived from the earliest imported statement; it moves back when an older one is imported; no amount). Optionally one entity.",
            "inputSchema": {
                "type": "object",
                "properties": { "entity": { "type": "string", "description": "Entity slug." } },
                "additionalProperties": false,
            },
            "annotations": read_only,
        },
        {
            "name": "scan_statements",
            "title": "Scan statements",
            "description": "Doesn't change your books. Paystub PDFs (payroll earnings statements, detected from the text layer) come back as files with document_kind paystub: no account mapping, each stub with pay date, period, gross, net, deposit legs (linked by last 4 to a deposit account when exactly one matches), recipe_ready, issues (gross - taxes - deductions != net, deposit legs != net) and warnings (unmapped_label: offer map_paystub_label), and status ready, already_imported or would_revise. Find PDF and bank-statement JSON files (QFX/OFX/QBO/CSV are listed as unsupported) and report each account section: bank, suggested institution, product, statement kind, last 4, period, transaction count, mapping (entity and account) and status (unmapped, pass_through, ready, already_imported, would_fail, ambiguous_mapping, mapping_broken). PDFs are copied into the data directory's inbox and extracted cache; no entity database or accounts.toml is written. pass_through sections (payment couriers such as PayPal) are not accounts: never offer to create one. The statement chain never blocks: a ready section may carry `chain`, what importing would leave on side before/after: reason balance_mismatch (adjacent statements, at most 7 days apart, whose balances differ; recorded as an account issue, needs_resolve true, with both balances and the difference) or coverage_gap (more than 7 days apart; information only, needs_resolve false, with the gap dates and net movement). Each has explanation and next_step. A mapped section lists the account's `open_issues` and the `fills_coverage_gaps` importing it would fill. A file's `warnings` list unmapped extractor headings (heading_ref, transactions, zero_activity) that are not imported while the file's other sections are; offer map_heading or ignore_heading. An unsupported file error carries reason, explanation and next_step.",
            "inputSchema": { "type": "object", "properties": scan_props, "additionalProperties": false },
            "annotations": read_only,
        },
        {
            "name": "create_account",
            "title": "Create account",
            "description": "Create a financial account in an entity (a transparent one also gets its backing ledger account) and, with `section`, map that statement section to it. Confirm the entity, name, kind and institution with the owner first, in one question. Institution and last 4 default from the section. Refused for pass_through sections.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string", "description": "Owning entity slug, confirmed by the owner." },
                    "name": { "type": "string", "minLength": 1, "maxLength": 120 },
                    "kind": { "type": "string", "enum": kinds, "description": "gift_card and other_asset get an other_asset ledger account; real_estate and vehicle (real property and vehicles only) get fixed_asset." },
                    "tracking_mode": { "type": "string", "enum": ["transparent", "black_box"], "description": "black_box is for cash only; brokerage, HSA and every other kind are transparent. Default transparent." },
                    "institution": { "type": "string", "maxLength": 120, "description": "Defaults to the public name for the section's bank (suggested_institution)." },
                    "last4": { "type": "string", "pattern": "^[0-9]{4}$", "description": "Defaults to the section's last 4." },
                    "section": section_schema(),
                },
                "required": ["entity", "name", "kind"],
                "additionalProperties": false,
            },
            "annotations": write,
        },
        {
            "name": "map_account",
            "title": "Map statement section",
            "description": "Map a statement section to an existing financial account (for example the same account in a new statement layout). Refused if the section is already mapped.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string" },
                    "financial_account_id": { "type": "string" },
                    "section": section_schema(),
                },
                "required": ["entity", "financial_account_id", "section"],
                "additionalProperties": false,
            },
            "annotations": write,
        },
        {
            "name": "import_statements",
            "title": "Import statements",
            "description": "Import files; each account section goes to the entity that owns its mapped account and commits on its own. Paystub stubs are stored as evidence (not posted: the paycheck recipe is not built yet), deduplicated: imported, already_imported, or revised when the same paycheck was reprinted differently. Re-importing is a no-op (skipped_already_imported). dry_run reports the scan instead. Statements may be imported in any order; the chain never blocks. Adjacent statements (the later starts within 7 days of the earlier end) whose balances differ are a balance_mismatch account issue that stays open until resolve_account_issue; statements further apart leave a coverage_gap, which is information only and disappears when statements fill it. Each imported section reports `issues` (opened, cleared, open), `coverage_gaps`, `gaps_filled` and `account_opening` (as_of, opening_source). Unmapped headings come back as file `warnings`.",
            "inputSchema": { "type": "object", "properties": import_props, "additionalProperties": false },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": "move_account",
            "title": "Move account to another entity",
            "description": "Move a financial account created under the wrong entity, with its imported statements and transactions and its statement mappings, to another entity. Refused with every reason (and nothing written) when the account's data is tied to anything else. Only on the owner's explicit request.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string", "description": "Entity slug the account is in now." },
                    "financial_account_id": { "type": "string" },
                    "target_entity": { "type": "string", "description": "Entity slug to move it to." },
                },
                "required": ["entity", "financial_account_id", "target_entity"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": false },
        },
        {
            "name": "resolve_account_issue",
            "title": "Resolve account issue",
            "description": "Mark an open account issue (a balance mismatch between adjacent statements, from list_accounts, scan or import) resolved with the owner's note, for example \"corrected statement, difference explained\". Only with the owner's words; never on your own. It stays in the history; the same mismatch with the same balances is not reopened. Coverage gaps are not issues and are never resolved.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string", "description": "Entity slug that owns the account." },
                    "issue_id": { "type": "string" },
                    "note": { "type": "string", "minLength": 1, "maxLength": 500, "description": "The owner's explanation." },
                },
                "required": ["entity", "issue_id", "note"],
                "additionalProperties": false,
            },
            "annotations": write,
        },
        {
            "name": "map_heading",
            "title": "Map extractor heading",
            "description": "Add an unmapped statement heading (a file warning's heading_ref) to the extractor's own map with a stable key the owner agrees to and optionally its last 4, as ya serve's Extractor map page does. Un-ignores it. Then scan again and create or map its account.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "heading_ref": { "type": "string", "description": "<bank>:<heading>, exactly as the warning gave it." },
                    "key": { "type": "string", "minLength": 1, "maxLength": 120, "description": "A stable key for this account, for example its last 4 or a short name." },
                    "last4": { "type": "string", "pattern": "^[0-9]{4}$" },
                },
                "required": ["heading_ref", "key"],
                "additionalProperties": false,
            },
            "annotations": write,
        },
        {
            "name": "ignore_heading",
            "title": "Ignore extractor heading",
            "description": "Stop flagging an unmapped heading the owner does not use (for example a savings share they never touch), for every statement in this data directory; its sections are never imported. ignore: false un-ignores it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "heading_ref": { "type": "string", "description": "<bank>:<heading>, exactly as the warning gave it." },
                    "ignore": { "type": "boolean", "description": "Default true; false stops ignoring it." },
                },
                "required": ["heading_ref"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": "list_paystubs",
            "title": "List stored paystubs",
            "description": "Stored paystub evidence, newest pay date first, each re-checked against the current label map: pay date, period, gross, net, recipe_ready, issues, warnings, deposit legs and the paycheck_gross_to_net input when ready. Nothing is posted to any entity's books.",
            "inputSchema": {
                "type": "object",
                "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Default 50." } },
                "additionalProperties": false,
            },
            "annotations": read_only,
        },
        {
            "name": "map_paystub_label",
            "title": "Map paystub label",
            "description": "Give a paystub line label (from an unmapped_label warning, or to correct a guess such as the Roth 401k or employee HSA label) its paycheck_gross_to_net role, in the owner's local label map. Only with the owner's answer. Roles by section: earnings: earnings_regular, earnings_bonus, earnings_overtime, earnings_other; taxes: tax_federal, tax_medicare, tax_social_security, tax_state, tax_local, tax_other; deductions: pre_tax_401k, roth_401k, hsa_employee, benefit_expense, other_deduction; employer_paid (memo lines): hsa_employer, employer_401k, employer_paid. The owner's HSA treatment preference does not change parsing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "section": { "type": "string", "enum": ["earnings", "taxes", "deductions", "employer_paid"] },
                    "label": { "type": "string", "minLength": 1, "maxLength": 120, "description": "The label as the warning shows it (without the trailing * or filing-status suffix). A * matches any text." },
                    "role": { "type": "string" },
                },
                "required": ["section", "label", "role"],
                "additionalProperties": false,
            },
            "annotations": write,
        },
        {
            "name": "import_monarch_hints",
            "title": "Import Monarch hints",
            "description": "Import a Monarch CSV as a hint feed. Rows are stored and are not posted, and they are not worklist rows. Map each account on the Accounts page first (a last 4, or a payroll name). Re-importing the same file adds 0. An ordinary import only adds and updates: rows missing from the file are kept, so a filtered or partial export is safe. Set complete_snapshot only when the file is the full export for its accounts and date range; it voids stored rows the file leaves out, and a voided row stays voided if it is uploaded again (still_voided counts those). Run dry_run with complete_snapshot first: it reports would_void and writes nothing. Results are counts only.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "CSV file inside an import root." },
                    "dry_run": { "type": "boolean", "description": "Report the mapping and would_void, and write nothing." },
                    "complete_snapshot": { "type": "boolean", "description": "The file is a complete export: void stored rows of the same accounts that it leaves out (only where it covers 7 days either side). Default false." },
                },
                "required": ["path"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": "import_mortgage_statement",
            "title": "Import a mortgage statement",
            "description": "Import one mortgage servicer statement — a PHH or Mr. Cooper PDF (parsed via pdftotext -layout) or a ya-mortgage-statement/1 file (JSON, or one of the two text layouts) — into an entity. It is stored as evidence for the loan account with the statement's last 4 (create the loan account first) and linked to the one bank debit with the same amount within 5 days. Two equally good debits refuse the import (debit_tie) and nothing is written. outcome is linked, unmatched (stored; import the same file again after the bank statement to link it) or already_linked. Review then proposes principal, interest, escrow and any late fee as legs. Results carry the last 4 and the payment date, never amounts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string", "description": "Entity short name." },
                    "path": { "type": "string", "description": "Statement file inside an import root." },
                },
                "required": ["entity", "path"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": "import_amazon_orders",
            "title": "Import Amazon order history",
            "description": "Import the Amazon Request Your Data export into an entity: path is the unzipped Your Orders folder, or one of its files (Your Amazon Orders/Order History.csv, Digital Content Orders.csv, Your Returns & Refunds/Refund Details.csv). Every file is parsed before any is stored; files are stored as evidence and the same file again is not stored twice. Charges are inferred per shipment (Order ID and Ship Date: subtotal + tax + shipping - discounts) and matched to Amazon card lines to the cent within 7 days; ties are never guessed. Results are counts only, never products, order ids or amounts.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string", "description": "Entity short name." },
                    "path": { "type": "string", "description": "Export folder or CSV file inside an import root." },
                },
                "required": ["entity", "path"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
        },
        {
            "name": "worklist_counts",
            "title": "Worklist counts",
            "description": "Read-only counts of one entity's worklist, optionally for one month (YYYY-MM): observations by review state (unassigned, suggested, interpreted with its draft, needs_answer, blocked and ready sub-states, reconciled, voided) and settlement groups, with the as-of stamp. Counts only: no rows, descriptions, amounts or account numbers. It changes nothing.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string", "description": "The entity's short name, as list_entities shows it." },
                    "month": { "type": "string", "pattern": "^[0-9]{4}-(0[1-9]|1[0-2])$", "description": "YYYY-MM. Omit for every month." },
                },
                "required": ["entity"],
                "additionalProperties": false,
            },
            "annotations": read_only,
        },
        {
            "name": "list_reimbursements",
            "title": "Reimbursement counts",
            "description": "Read-only counts of one entity's cross-entity claims (ADR 0013): open receivables (another entity owes this one) and payables, completed claims, settlement candidates, half findings (missing_half, expectation_mismatch, unknown_counterpart, claims_unattributed) with their claim instance ids, and whether each entity pair's due-from and due-to accounts are saved, named, invalid or missing. No amounts, dates or descriptions. Settlements are reviewed on the Reimbursements page of ya serve.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string", "description": "Entity short name." },
                },
                "required": ["entity"],
                "additionalProperties": false,
            },
            "annotations": read_only,
        },
        {
            "name": "set_inter_entity_accounts",
            "title": "Set inter-entity accounts",
            "description": "Choose the due-from (receivable) and due-to (payable) ledger accounts one entity uses with another entity, or create them as \"Due from <Name>\" and \"Due to <Name>\" with create: true. The choice is saved per entity pair. Cross-entity charges and reimbursements refuse with inter_entity_unresolved until both entities' accounts resolve. Run it for each entity of the pair.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "entity": { "type": "string", "description": "Entity short name whose accounts are set." },
                    "counterpart": { "type": "string", "description": "The other entity's short name." },
                    "create": { "type": "boolean", "description": "Create the default-named accounts where missing." },
                    "due_from": { "type": "string", "description": "Existing receivable ledger account id." },
                    "due_to": { "type": "string", "description": "Existing payable ledger account id." },
                },
                "required": ["entity", "counterpart"],
                "additionalProperties": false,
            },
            "annotations": { "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
        },
    ])
}

fn prompts() -> Value {
    json!([{
        "name": "import_statements_workflow",
        "title": "Import a folder of statements",
        "description": "Walk a folder of statements and paystubs with the owner: scan, ask only what cannot be inferred, map, import.",
        "arguments": [{ "name": "folder", "description": "Folder to import, inside an import root.", "required": false }],
    }])
}

fn get_prompt(params: &Value) -> Result<Value, (i64, String)> {
    if params.get("name").and_then(Value::as_str) != Some("import_statements_workflow") {
        return Err((INVALID_PARAMS, "unknown prompt".to_string()));
    }
    let folder = params
        .pointer("/arguments/folder")
        .and_then(Value::as_str)
        .unwrap_or("the folder the owner names");
    Ok(json!({
        "description": "Import a folder of statements with ya",
        "messages": [{
            "role": "user",
            "content": {
                "type": "text",
                "text": format!("Import the statements in {folder} with the ya tools, following this workflow.\n\n{WORKFLOW}"),
            },
        }],
    }))
}

fn read_resource(params: &Value) -> Result<Value, (i64, String)> {
    match params.get("uri").and_then(Value::as_str) {
        Some(uri @ "ya://docs/statement-workflow") => Ok(json!({
            "contents": [{ "uri": uri, "mimeType": "text/markdown", "text": WORKFLOW }],
        })),
        _ => Err((INVALID_PARAMS, "unknown resource".to_string())),
    }
}
