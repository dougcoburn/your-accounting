//! `ya serve` pages and handlers. Server-rendered HTML forms, no JavaScript.
//!
//! Every handler is a plain function of [`Request`] so tests drive it
//! without a socket. Requests must name this server in `Host` (DNS
//! rebinding) and a POST must not look cross-site by `Origin` or
//! `Sec-Fetch-Site` (see `App::origin_ok`).

use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::Kernel;
use statement_adapter::{statement_accounts, ConfigAccount, HintAccount, ImportConfig};

use crate::accounts::{
    create_account, display_key, legacy_note, list_accounts, suggested_kind, AccountForm,
    AccountListing, KINDS,
};
use crate::error::AppError;
use crate::extractor_map::{map_path, ExtractorMap};
use crate::hints::{self, HintImport, HintPreview};
use crate::html::{esc, hidden, option, page, STYLE};
use crate::http::{Request, Response};
use crate::intake::{Candidate, Format};
use crate::multipart::{boundary, parse_multipart, parse_urlencoded};
use crate::paystubs::{partition, process, PaystubFile, StubStatus};
use crate::registry::{legacy_db_present, valid_slug, RegisteredEntity, Registry, LEGACY_DB_FILE};
use crate::relocate::move_account;
use crate::routing::{import_routed, RoutedFile, SectionResult, SectionStatus};
use crate::scan_detail::{account_owed, coverage_gap_json, issue_json, money};
use crate::service::{Books, STATEMENT_KINDS};
use crate::transactions::{self, TransactionFilter};
use crate::worklist;
use crate::{correct, review, review_page};

pub struct App {
    pub data_dir: PathBuf,
    pub port: u16,
    /// Extractor override (tests use the synthetic stub). `None` follows the
    /// usual order: `BANKSTMT_CMD`, `bankstmt_cmd`, `bankstmt`, `uv run`.
    pub bankstmt_cmd: Option<String>,
    /// Text extractor for paystub detection. `None`: `YA_PDFTOTEXT`, then
    /// `pdftotext`.
    pub pdftotext_cmd: Option<String>,
}

type Form = Vec<(String, String)>;

fn field<'a>(form: &'a Form, name: &str) -> &'a str {
    form.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .unwrap_or("")
}

fn fields<'a>(form: &'a Form, name: &str) -> Vec<&'a str> {
    form.iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect()
}

fn notice(text: &str, error: bool) -> String {
    format!(
        "<div class=\"notice{}\">{}</div>",
        if error { " err" } else { "" },
        esc(text)
    )
}

impl App {
    pub fn new(data_dir: impl Into<PathBuf>, port: u16) -> Self {
        Self {
            data_dir: data_dir.into(),
            port,
            bankstmt_cmd: None,
            pdftotext_cmd: None,
        }
    }

    fn host_ok(&self, request: &Request) -> bool {
        let Some(host) = request.header("host") else {
            return false;
        };
        let host = host.to_ascii_lowercase();
        let port = self.port;
        host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
    }

    /// Cross-site guard for POSTs, from `Origin` and `Sec-Fetch-Site`.
    ///
    /// - `Sec-Fetch-Site: cross-site` or `same-site` is refused. A page on
    ///   another port of 127.0.0.1 counts as same-site, so same-site is not
    ///   ours.
    /// - `Origin` naming this server (127.0.0.1 or localhost on the bound
    ///   port) is allowed; any other explicit origin is refused.
    /// - `Origin: null` is allowed only with `Sec-Fetch-Site: same-origin`.
    ///   Browsers send `null` from opaque contexts (sandboxed frames,
    ///   `file:` pages, `data:` URLs), and those never say same-origin.
    /// - A missing `Origin` is allowed (non-browser clients and older
    ///   browsers); `Sec-Fetch-Site` has already been checked.
    fn origin_ok(&self, request: &Request) -> bool {
        let site = request
            .header("sec-fetch-site")
            .map(|value| value.trim().to_ascii_lowercase());
        match site.as_deref() {
            None | Some("same-origin") | Some("none") => {}
            Some(_) => return false,
        }
        match request.header("origin") {
            None => true,
            Some(origin) => {
                let origin = origin.trim().to_ascii_lowercase();
                let origin = origin.strip_suffix('/').unwrap_or(&origin);
                if origin == "null" {
                    return site.as_deref() == Some("same-origin");
                }
                let port = self.port;
                origin == format!("http://127.0.0.1:{port}")
                    || origin == format!("http://localhost:{port}")
            }
        }
    }

    pub fn handle(&self, request: &Request) -> Response {
        if !self.host_ok(request) {
            return Response::text(
                403,
                "ya serve answers only http://127.0.0.1 on its own port",
            );
        }
        let post = request.method == "POST";
        if post && !self.origin_ok(request) {
            return Response::text(403, "cross-site request refused");
        }
        if request.method != "GET" && !post {
            return Response::text(405, "method not allowed");
        }
        let segments: Vec<&str> = request.path.split('/').filter(|s| !s.is_empty()).collect();
        let result = match (post, segments.as_slice()) {
            (false, ["style.css"]) => Ok(Response {
                status: 200,
                headers: vec![("Content-Type".into(), "text/css; charset=utf-8".into())],
                body: STYLE.as_bytes().to_vec(),
            }),
            (false, []) => self.home(),
            (false, ["entities", "new"]) => self.new_entity_page(None, ""),
            (true, ["entities"]) => self.create_entity(request),
            (false, ["extractor-map"]) => self.extractor_map_page(None),
            (true, ["extractor-map"]) => self.save_extractor_map(request),
            (false, ["e", slug]) => Ok(Response::redirect(&format!("/e/{}/accounts", esc(slug)))),
            (false, ["e", slug, "accounts"]) => self.accounts_page(slug, None, &request.query),
            (false, ["e", slug, "transactions"]) => self.transactions_page(slug, &request.query),
            (false, ["e", slug, "worklist"]) => self.worklist_page(slug, &request.query),
            (false, ["e", slug, "worklist.json"]) => self.worklist_json(slug, &request.query),
            (false, ["review"]) => self.review_redirect(&request.query),
            (false, ["e", slug, "review"]) => self.review_page(slug, &request.query),
            (false, ["e", slug, "review", "group"]) => self.review_group(slug, &request.query),
            (false, ["e", slug, "review", "run"]) => self.review_run(slug, &request.query, None),
            (true, ["e", slug, "review", "commit"]) => self.review_commit(slug, request),
            (true, ["e", slug, "review", "clear"]) => self.review_clear(slug, request),
            (true, ["e", slug, "review", "defaults"]) => self.review_defaults(slug, request),
            (true, ["e", slug, "review", "rules"]) => self.review_make_rule(slug, request),
            (false, ["e", slug, "rules"]) => self.rules_page(slug, &request.query),
            (false, ["e", slug, "mortgage"]) => self.mortgage_page(slug, &request.query),
            (true, ["e", slug, "mortgage"]) => self.mortgage_upload(slug, request),
            (false, ["e", slug, "amazon"]) => self.amazon_page(slug, &request.query),
            (true, ["e", slug, "amazon"]) => self.amazon_upload(slug, request),
            (true, ["e", slug, "amazon", "rules"]) => self.amazon_rule(slug, request),
            (false, ["e", slug, "reimbursements"]) => {
                self.reimbursements_page(slug, &request.query)
            }
            (true, ["e", slug, "reimbursements", "halves"]) => self.reimbursements_halves(slug),
            (false, ["e", slug, "reimbursements", "settle"]) => {
                self.settlement_page(slug, &request.query)
            }
            (true, ["e", slug, "reimbursements", "settle"]) => {
                self.settlement_commit(slug, request)
            }
            (false, ["e", slug, "inter-entity"]) => self.pairs_page(slug, &request.query),
            (true, ["e", slug, "inter-entity"]) => self.pairs_save(slug, request),
            (true, ["e", slug, "inter-entity", "create"]) => self.pairs_create(slug, request),
            (true, ["e", slug, "review", "paycheck-setup"]) => {
                self.review_paycheck_setup(slug, request)
            }
            (true, ["e", slug, "review", "void"]) => self.review_void(slug, request),
            (true, ["e", slug, "review", "categories"]) => self.review_add_category(slug, request),
            (true, ["e", slug, "review", "run"]) => self.review_run_summary(slug, request),
            (true, ["e", slug, "review", "run", "commit"]) => self.review_run_commit(slug, request),
            (true, ["e", slug, "accounts"]) => self.create_account(slug, request),
            (true, ["e", slug, "mappings"]) => self.map_existing(slug, request),
            (true, ["e", slug, "hint-mappings"]) => self.map_hint(slug, request),
            (true, ["e", slug, "accounts", id, "move"]) => self.move_account(slug, id, request),
            (true, ["e", slug, "issues", id, "resolve"]) => self.resolve_issue(slug, id, request),
            (false, ["e", slug, "upload"]) => {
                Ok(Response::redirect(&format!("/upload?entity={}", esc(slug))))
            }
            (false, ["upload"]) => self.upload_page(&request.query),
            (true, ["upload"]) => self.upload(request),
            (false, ["hints"]) => self.hints_page(None),
            (true, ["hints"]) => self.import_hints(request),
            (true, ["fix"]) => self.fix(request),
            (true, ["retry"]) => self.retry(request),
            _ => Ok(Response::html(
                404,
                page("Not found", &self.nav(None, ""), "<h1>Not found</h1>"),
            )),
        };
        result.unwrap_or_else(|err| {
            Response::html(
                if err.code == "entity" { 404 } else { 400 },
                page(
                    "Error",
                    &self.nav(None, ""),
                    &format!(
                        "<h1>Something went wrong</h1>{}",
                        notice(&err.to_string(), true)
                    ),
                ),
            )
        })
    }

    fn books(&self) -> Books {
        Books::new(self.data_dir.clone())
    }

    fn registry(&self) -> Result<Registry, AppError> {
        self.books().registry()
    }

    fn nav(&self, current: Option<&str>, tab: &str) -> String {
        let entities = self
            .registry()
            .and_then(|registry| registry.list())
            .unwrap_or_default();
        let mut out = String::from("<nav class=\"ent\"><span>Entity:</span>");
        for entity in &entities {
            let on = current == Some(entity.slug.as_str());
            out.push_str(&format!(
                "<a href=\"/e/{}/{}\"{}>{}</a>",
                esc(&entity.slug),
                if tab.is_empty() { "accounts" } else { tab },
                if on { " class=\"on\"" } else { "" },
                esc(&entity.name)
            ));
        }
        out.push_str("<a href=\"/entities/new\">+ Add entity</a></nav>");
        if let Some(slug) = current {
            out.push_str(&format!(
                "<a href=\"/e/{}/accounts\"{}>Accounts</a><a href=\"/e/{}/transactions\"{}>Transactions</a>",
                esc(slug),
                if tab == "accounts" {
                    " class=\"on\""
                } else {
                    ""
                },
                esc(slug),
                if tab == "transactions" {
                    " class=\"on\""
                } else {
                    ""
                }
            ));
            out.push_str(&format!(
                "<a href=\"/e/{}/worklist\"{}>Worklist</a>",
                esc(slug),
                if tab == "worklist" {
                    " class=\"on\""
                } else {
                    ""
                }
            ));
            out.push_str(&format!(
                "<a href=\"/e/{}/review\"{}>Review</a>",
                esc(slug),
                if tab == "review" { " class=\"on\"" } else { "" }
            ));
            out.push_str(&format!(
                "<a href=\"/e/{}/reimbursements\"{}>Reimbursements</a>",
                esc(slug),
                if tab == "reimbursements" {
                    " class=\"on\""
                } else {
                    ""
                }
            ));
        }
        if !entities.is_empty() {
            out.push_str(&format!(
                "<a href=\"/upload{}\"{}>Upload statements</a>",
                current
                    .map(|slug| format!("?entity={}", esc(slug)))
                    .unwrap_or_default(),
                if tab == "upload" { " class=\"on\"" } else { "" }
            ));
            out.push_str(&format!(
                "<a href=\"/hints\"{}>Monarch hints</a>",
                if tab == "hints" { " class=\"on\"" } else { "" }
            ));
        }
        out.push_str(&format!(
            "<a href=\"/extractor-map\"{}>Extractor map</a>",
            if tab == "extractor-map" {
                " class=\"on\""
            } else {
                ""
            }
        ));
        out
    }

    fn entity_kernel(&self, slug: &str) -> Result<(RegisteredEntity, Kernel), AppError> {
        self.books().entity_kernel(slug)
    }

    // ----- entities -----------------------------------------------------

    /// One line about the older version's `db/ledger.sqlite`, when it is
    /// present and no registered entity uses that file. A stat only: the file
    /// is never opened, migrated or deleted.
    fn legacy_db_notice(&self, entities: &[RegisteredEntity]) -> String {
        if !legacy_db_present(&self.data_dir)
            || entities
                .iter()
                .any(|entity| entity.db_file == LEGACY_DB_FILE)
        {
            return String::new();
        }
        let path = self.data_dir.join("db").join(LEGACY_DB_FILE);
        notice(
            &format!(
                "{} is from an older version, is unused, and is safe to delete.",
                path.display()
            ),
            false,
        )
    }

    fn home(&self) -> Result<Response, AppError> {
        let entities = self.registry()?.list()?;
        if entities.is_empty() {
            return Ok(Response::redirect("/entities/new"));
        }
        let mut rows = String::new();
        for entity in &entities {
            rows.push_str(&format!(
                "<tr><td><a href=\"/e/{0}/accounts\">{1}</a></td><td><code>db/{2}</code></td>\
<td><a href=\"/e/{0}/upload\">Upload statements</a></td></tr>",
                esc(&entity.slug),
                esc(&entity.name),
                esc(&entity.db_file)
            ));
        }
        let body = format!(
            "<h1>Entities</h1>{}<section><table><tr><th>Entity</th><th>Database</th><th></th></tr>{rows}</table>\
<p><a href=\"/entities/new\">+ Add another entity</a></p></section>",
            self.legacy_db_notice(&entities)
        );
        Ok(Response::html(
            200,
            page("Entities", &self.nav(None, ""), &body),
        ))
    }

    fn new_entity_page(&self, error: Option<&AppError>, name: &str) -> Result<Response, AppError> {
        let entities = self.registry()?.list()?;
        let first = entities.is_empty();
        let intro = if first {
            "<h1>Create your first entity</h1><p>An entity is one set of books, such as a household or a \
business. Each entity gets its own database. You can add more entities later.</p>"
        } else {
            "<h1>Add an entity</h1><p>Each entity gets its own database.</p>"
        };
        let body = format!(
            "{intro}{}{}<section><form method=\"post\" action=\"/entities\">\
<label><span>Name</span><input name=\"name\" required maxlength=\"120\" value=\"{}\" placeholder=\"Example Household\"></label>\
<p class=\"muted\">The database file name comes from the name, for example \
<code>Acme LLC</code> becomes <code>db/acme-llc.sqlite</code>.</p>\
<button>Create entity</button></form></section>",
            self.legacy_db_notice(&entities),
            error.map(|err| notice(&err.message, true)).unwrap_or_default(),
            esc(name)
        );
        Ok(Response::html(
            if error.is_some() { 400 } else { 200 },
            page("New entity", &self.nav(None, ""), &body),
        ))
    }

    fn create_entity(&self, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let name = field(&form, "name");
        match self.registry()?.create_entity(name) {
            Ok(entity) => Ok(Response::redirect(&format!(
                "/e/{}/accounts?created=entity",
                entity.slug
            ))),
            Err(err) => self.new_entity_page(Some(&err), name),
        }
    }

    // ----- accounts -----------------------------------------------------

    fn ensure_config(&self) -> Result<ImportConfig, AppError> {
        self.books().ensure_config()
    }

    fn add_mapping(
        &self,
        slug: &str,
        bank: &str,
        kind: &str,
        key: &str,
        financial_account_id: &str,
    ) -> Result<(), AppError> {
        self.books()
            .add_mapping(slug, bank, kind, key, financial_account_id)
    }

    fn mappings_for(&self, slug: &str) -> Vec<ConfigAccount> {
        self.books().mappings_for(slug)
    }

    fn accounts_page(
        &self,
        slug: &str,
        message: Option<(&str, bool)>,
        query: &str,
    ) -> Result<Response, AppError> {
        let (entity, kernel) = self.entity_kernel(slug)?;
        let accounts = list_accounts(&kernel)?;
        let mappings = self.mappings_for(slug);
        let query = parse_urlencoded(query);
        let mut body = format!("<h1>{} · Accounts</h1>", esc(&entity.name));
        match (message, field(&query, "created")) {
            (Some((text, error)), _) => body.push_str(&notice(text, error)),
            (None, "entity") => body.push_str(&notice(
                "Entity created. Add its financial accounts, or upload a statement and create accounts from it.",
                false,
            )),
            (None, "account") => body.push_str(&notice("Account created.", false)),
            (None, "mapping") => body.push_str(&notice("Mapping saved.", false)),
            (None, "hint") => body.push_str(&notice("Monarch hint mapping saved.", false)),
            _ => {}
        }
        let targets: Vec<RegisteredEntity> = self
            .registry()?
            .list()?
            .into_iter()
            .filter(|other| other.slug != slug)
            .collect();
        body.push_str(&accounts_table(slug, &accounts, &mappings, &targets));
        body.push_str(&issues_section(slug, &accounts));
        body.push_str(&coverage_gaps_section(&accounts));
        body.push_str("<div class=\"row\">");
        body.push_str(&create_account_form(slug, &AccountDefaults::default()));
        body.push_str(&map_existing_form(slug, &accounts));
        body.push_str(&hint_mapping_form(
            slug,
            &accounts,
            &hints::mappings_for(self.books().config()?.as_ref(), slug),
        ));
        body.push_str("</div>");
        let status = if message.is_some_and(|(_, error)| error) {
            400
        } else {
            200
        };
        Ok(Response::html(
            status,
            page("Accounts", &self.nav(Some(slug), "accounts"), &body),
        ))
    }

    fn transactions_page(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let (entity, kernel) = self.entity_kernel(slug)?;
        let filter = TransactionFilter::from_query(&parse_urlencoded(query));
        let (listed, accounts) = transactions::load(&kernel, &filter)?;
        let counts = accounting_kernel::v2::worklist_counts(&kernel, &self.hint_feed_ids())?;
        drop(kernel);
        Ok(Response::html(
            200,
            page(
                "Transactions",
                &self.nav(Some(slug), "transactions"),
                &transactions::render(
                    &entity.slug,
                    &entity.name,
                    &filter,
                    &listed,
                    &accounts,
                    counts,
                ),
            ),
        ))
    }

    fn worklist_page(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let (entity, report) = self.worklist_report(slug, query)?;
        Ok(Response::html(
            200,
            page(
                "Worklist",
                &self.nav(Some(slug), "worklist"),
                &worklist::render(&entity.slug, &entity.name, &report),
            ),
        ))
    }

    fn worklist_json(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let (_, report) = self.worklist_report(slug, query)?;
        let body = serde_json::to_string(&worklist::to_json(&report))
            .unwrap_or_else(|_| "{\"code\":\"worklist\"}".to_string());
        Ok(Response::json(200, body))
    }

    fn worklist_report(
        &self,
        slug: &str,
        query: &str,
    ) -> Result<(RegisteredEntity, worklist::WorklistReport), AppError> {
        let (entity, kernel) = self.entity_kernel(slug)?;
        let month = parse_urlencoded(query)
            .into_iter()
            .find(|(key, _)| key == "month")
            .map(|(_, value)| value);
        let report = worklist::load(&kernel, &self.hint_feed_ids(), month.as_deref())?;
        Ok((entity, report))
    }

    // ----- mortgage statements (slice 11) --------------------------------
    // mortgage:: parses, stores and links; review_page:: renders.

    fn mortgage_page(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let (entity, kernel) = self.entity_kernel(slug)?;
        let (stored, unreadable) = crate::mortgage::stored(&kernel)?;
        drop(kernel);
        let done = review_page::clean_token(field(&q, "done"));
        Ok(Response::html(
            200,
            page(
                "Mortgage statements",
                &self.nav(Some(&entity.slug), "review"),
                &review_page::render_mortgage_statements(
                    &entity.slug,
                    &entity.name,
                    &stored,
                    unreadable,
                    done.as_deref(),
                ),
            ),
        ))
    }

    /// Upload one mortgage statement (multipart field "file"), then PRG.
    fn mortgage_upload(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let (entity, kernel) = self.entity_kernel(slug)?;
        drop(kernel);
        let back = |done: &str| {
            Response::redirect(&format!(
                "/e/{}/mortgage{}",
                entity.slug,
                review_page::back_query(None, &[("done", done)])
            ))
        };
        let Some(part) = request
            .header("content-type")
            .and_then(boundary)
            .and_then(|boundary| parse_multipart(&request.body, &boundary))
            .and_then(|parts| parts.into_iter().find(|part| part.name == "file"))
            .filter(|part| !part.data.is_empty())
        else {
            return Ok(back("mortgage_file"));
        };
        Ok(
            match crate::mortgage::import_file_into(
                &self.books(),
                &entity.slug,
                &part.data,
                self.pdftotext_cmd.as_deref(),
            ) {
                Ok(report) => back(match report.summary_outcome() {
                    "no_payments" => "mortgage_no_payments",
                    "linked" => "mortgage_linked",
                    "already_linked" => "mortgage_already_linked",
                    _ => "mortgage_unmatched",
                }),
                Err(err) => back(err.code),
            },
        )
    }

    // ----- Amazon order evidence (slice 12) -------------------------------

    fn amazon_page(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let (entity, kernel) = self.entity_kernel(slug)?;
        let read = crate::amazon::books(&kernel, &self.hint_feed_ids())?;
        let summary = crate::amazon::summary(&read);
        let categories = review::categories(&kernel, "expense")?;
        drop(kernel);
        let inputs = crate::amazon::inputs(&self.registry()?, &entity)?;
        let done = review_page::clean_token(field(&q, "done"));
        Ok(Response::html(
            200,
            page(
                "Amazon orders",
                &self.nav(Some(&entity.slug), "review"),
                &review_page::render_amazon_page(
                    &entity.slug,
                    &entity.name,
                    &summary,
                    read.files.len(),
                    &inputs,
                    &categories,
                    done.as_deref(),
                ),
            ),
        ))
    }

    /// Upload Amazon export CSV files (multipart fields "file"), then PRG.
    fn amazon_upload(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let (entity, kernel) = self.entity_kernel(slug)?;
        drop(kernel);
        let back = |done: &str| {
            Response::redirect(&format!(
                "/e/{}/amazon{}",
                entity.slug,
                review_page::back_query(None, &[("done", done)])
            ))
        };
        let files: Vec<Vec<u8>> = request
            .header("content-type")
            .and_then(boundary)
            .and_then(|boundary| parse_multipart(&request.body, &boundary))
            .unwrap_or_default()
            .into_iter()
            .filter(|part| part.name == "file" && !part.data.is_empty())
            .map(|part| part.data)
            .collect();
        if files.is_empty() {
            return Ok(back("amazon_choose"));
        }
        Ok(
            match crate::amazon::import_into(&self.books(), &entity.slug, &files) {
                Ok(_) => back("amazon_imported"),
                Err(err) => back(err.code),
            },
        )
    }

    /// Save an Amazon item rule, then PRG.
    fn amazon_rule(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, kernel) = self.entity_kernel(slug)?;
        drop(kernel);
        let result = crate::amazon::save_rule(
            &self.books(),
            &entity.slug,
            field(&form, "kind"),
            field(&form, "pattern"),
            field(&form, "entity"),
            Some(field(&form, "category")),
        );
        let done = match result {
            Ok(_) => "amazon_rule_saved",
            Err(err) => err.code,
        };
        Ok(Response::redirect(&format!(
            "/e/{}/amazon{}",
            entity.slug,
            review_page::back_query(None, &[("done", done)])
        )))
    }

    // ----- review page (slice 7) ----------------------------------------
    // Thin handlers: review:: does the work, review_page:: renders. Every
    // write is a POST that answers 303 (Post/Redirect/Get).

    fn review_redirect(&self, query: &str) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let slug = field(&q, "entity");
        if !valid_slug(slug) {
            return Err(AppError::new(
                "entity",
                "no registered entity has that short name",
            ));
        }
        Ok(Response::redirect(&format!(
            "/e/{slug}/review{}",
            review_page::back_query(Some(field(&q, "month")), &[])
        )))
    }

    fn review_board(
        &self,
        slug: &str,
        month: &str,
    ) -> Result<(RegisteredEntity, Kernel, review::ReviewBoard), AppError> {
        let (entity, kernel) = self.entity_kernel(slug)?;
        let board = review::load(
            &kernel,
            &self.hint_feed_ids(),
            &self.paychecks(&entity)?,
            Some(month),
        )?;
        Ok((entity, kernel, board))
    }

    fn review_page(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let (entity, kernel, board) = self.review_board(slug, field(&q, "month"))?;
        drop(kernel);
        let done = review_page::clean_token(field(&q, "done"));
        Ok(Response::html(
            200,
            page(
                "Review",
                &self.nav(Some(&entity.slug), "review"),
                &review_page::render_board(&entity.slug, &entity.name, &board, done.as_deref()),
            ),
        ))
    }

    fn review_group(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let (entity, kernel, board) = self.review_board(slug, field(&q, "month"))?;
        let Some(group) = review::find(&board, field(&q, "key")) else {
            return Ok(Response::html(
                404,
                page(
                    "Not found",
                    &self.nav(Some(&entity.slug), "review"),
                    "<h1>Not found</h1><p>That group is no longer on the board.</p>",
                ),
            ));
        };
        let category = review_page::clean_token(field(&q, "category"));
        let overrides = review_page::parse_overrides(&q).unwrap_or_default();
        let (edits, edit_error) = match review_page::parse_leg_edits(&q) {
            Ok(edits) => (edits, None),
            Err(code) => (None, Some(code)),
        };
        let paychecks = self.paychecks(&entity)?;
        let detail = review::paycheck_detail(
            &kernel,
            &self.hint_feed_ids(),
            &paychecks,
            group,
            &overrides,
        )?;
        let mortgage = review::mortgage_view(
            &kernel,
            &self.hint_feed_ids(),
            &paychecks,
            group,
            &overrides,
            edits.as_deref(),
        )?;
        let item_picks = review_page::parse_amazon_picks(&q).unwrap_or_default();
        let amazon = review::amazon_view(
            &kernel,
            &self.hint_feed_ids(),
            &paychecks,
            group,
            &item_picks,
        )?;
        let amazon_categories = match &amazon {
            Some(_) => review::categories(&kernel, "expense")?,
            None => Vec::new(),
        };
        let belongs = review_page::parse_belongs(&q).ok().flatten();
        let belongs_ref = belongs.as_ref().map(|(e, c)| (e.as_str(), c.as_str()));
        let cross_preview = match belongs_ref {
            Some(pick) if review::cross_eligible(group) => Some(review::cross_view(
                &kernel,
                &self.hint_feed_ids(),
                &paychecks,
                group,
                pick,
            )?),
            _ => None,
        };
        let (group, slots) = match (&detail, &mortgage) {
            (Some((group, slots)), _) => (group, slots.as_slice()),
            (None, Some((view, _))) => (group, view.slots.as_slice()),
            (None, None) => (group, &[][..]),
        };
        let category = category.or_else(|| group.category_id.clone());
        let split_picks = review_page::parse_split_picks(&q);
        let preview = match (&mortgage, &amazon) {
            (Some((_, preview)), _) | (None, Some((_, preview))) => preview.clone(),
            (None, None) if cross_preview.is_some() => cross_preview.clone().expect("some"),
            (None, None) => review::preview(
                &kernel,
                &self.hint_feed_ids(),
                &paychecks,
                group,
                category.as_deref(),
                &split_picks,
                &overrides,
            )?,
        };
        let categories = match review::category_type(&group.recipe_id) {
            Some(wanted) => review::categories(&kernel, wanted)?,
            None => Vec::new(),
        };
        let rule_scopes = review::rule_scope_options(group);
        drop(kernel);
        let done = review_page::clean_token(field(&q, "done"));
        Ok(Response::html(
            200,
            page(
                "Review group",
                &self.nav(Some(&entity.slug), "review"),
                &review_page::render_group(
                    &entity.slug,
                    &entity.name,
                    &board,
                    group,
                    &preview,
                    &categories,
                    category.as_deref(),
                    slots,
                    &rule_scopes,
                    &split_picks,
                    mortgage.as_ref().map(|(view, _)| view),
                    amazon
                        .as_ref()
                        .map(|(view, _)| review_page::AmazonSection {
                            detail: view,
                            categories: &amazon_categories,
                            entities: &paychecks.amazon.entities,
                            picks: &item_picks,
                            others: &paychecks.cross.counterparts,
                        })
                        .as_ref(),
                    review::cross_eligible(group)
                        .then_some(review_page::CrossSection {
                            counterparts: &paychecks.cross.counterparts,
                            belongs: belongs_ref,
                        })
                        .as_ref(),
                    edit_error.or(done.as_deref()),
                ),
            ),
        ))
    }

    fn review_back(slug: &str, month: Option<&str>, pairs: &[(&str, &str)]) -> Response {
        Response::redirect(&format!(
            "/e/{slug}/review{}",
            review_page::back_query(month, pairs)
        ))
    }

    fn review_back_group(slug: &str, month: Option<&str>, pairs: &[(&str, &str)]) -> Response {
        Response::redirect(&format!(
            "/e/{slug}/review/group{}",
            review_page::back_query(month, pairs)
        ))
    }

    fn review_commit(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, mut kernel) = self.entity_kernel(slug)?;
        let parsed = match review_page::parse_group_form(&form) {
            Ok(parsed) => parsed,
            Err(code) => return Ok(Self::review_back(&entity.slug, None, &[("done", code)])),
        };
        let month = parsed.month.as_deref();
        let category = parsed.category.clone().unwrap_or_default();
        let Ok(overrides) = review_page::parse_overrides(&form) else {
            return Ok(Self::review_back_group(
                &entity.slug,
                month,
                &[("key", &parsed.key), ("done", "bad_override")],
            ));
        };
        let edits = match review_page::parse_leg_edits(&form) {
            Ok(edits) => edits,
            Err(code) => {
                return Ok(Self::review_back_group(
                    &entity.slug,
                    month,
                    &[("key", &parsed.key), ("done", code)],
                ))
            }
        };
        let Ok(item_picks) = review_page::parse_amazon_picks(&form) else {
            return Ok(Self::review_back_group(
                &entity.slug,
                month,
                &[("key", &parsed.key), ("done", "bad_pick")],
            ));
        };
        let Ok(belongs) = review_page::parse_belongs(&form) else {
            return Ok(Self::review_back_group(
                &entity.slug,
                month,
                &[("key", &parsed.key), ("done", "bad_pick")],
            ));
        };
        let registry = self.registry()?;
        let remember = review_page::wants_save_default(&form)
            .then_some((&registry, entity.entity_id.as_str()));
        match review::commit_group(
            &mut kernel,
            &self.hint_feed_ids(),
            &self.paychecks(&entity)?,
            &parsed.key,
            &review::CommitPicks {
                category_id: parsed.category.as_deref(),
                overrides: Some(&overrides),
                remember,
                rules: Some((&registry, entity.entity_id.as_str())),
                split_categories: Some(&parsed.split),
                legs: edits.as_deref(),
                amazon: Some(&item_picks),
                belongs: belongs.as_ref().map(|(e, c)| (e.as_str(), c.as_str())),
            },
            parsed.rev,
        ) {
            Ok(()) => Ok(Self::review_back(
                &entity.slug,
                month,
                &[("done", "committed")],
            )),
            Err(err) if err.code == "gone" => {
                Ok(Self::review_back(&entity.slug, month, &[("done", "gone")]))
            }
            Err(err) => {
                let split = review_page::split_pairs(&parsed.split);
                let legs = review_page::leg_pairs(edits.as_deref().unwrap_or_default());
                let picks: Vec<(String, String)> = overrides
                    .iter()
                    .map(|(slot, id)| (format!("o.{slot}"), id.clone()))
                    .collect();
                let mut pairs = vec![
                    ("key", parsed.key.as_str()),
                    ("category", category.as_str()),
                ];
                pairs.extend(split.iter().map(|(n, v)| (n.as_str(), v.as_str())));
                pairs.extend(legs.iter().map(|(n, v)| (n.as_str(), v.as_str())));
                pairs.extend(picks.iter().map(|(n, v)| (n.as_str(), v.as_str())));
                let item_pairs = review_page::amazon_pairs(&item_picks);
                pairs.extend(item_pairs.iter().map(|(n, v)| (n.as_str(), v.as_str())));
                if let Some((e, c)) = &belongs {
                    pairs.push(("xe", e.as_str()));
                    pairs.push(("xc", c.as_str()));
                }
                pairs.push(("done", err.code));
                Ok(Self::review_back_group(&entity.slug, month, &pairs))
            }
        }
    }

    // ----- reimbursements (ADR 0013) ------------------------------------
    // Thin handlers: crate::reimburse does the work, reimburse_page renders.

    fn reimbursements_page(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let view = crate::reimburse::reimbursements(&self.books(), slug)?;
        let done = review_page::clean_token(field(&q, "done"));
        Ok(Response::html(
            200,
            page(
                "Reimbursements",
                &self.nav(Some(&view.entity.slug), "reimbursements"),
                &crate::reimburse_page::render_reimbursements(&view, done.as_deref()),
            ),
        ))
    }

    fn reimbursements_back(slug: &str, done: &str) -> Response {
        Response::redirect(&format!(
            "/e/{}/reimbursements{}",
            esc(slug),
            review_page::back_query(None, &[("done", done)])
        ))
    }

    fn reimbursements_halves(&self, slug: &str) -> Result<Response, AppError> {
        let (entity, kernel) = self.entity_kernel(slug)?;
        drop(kernel);
        let done = match crate::reimburse::write_missing_halves(&self.books(), &entity.slug) {
            Ok(_) => "halves_written",
            Err(err) => err.code,
        };
        Ok(Self::reimbursements_back(&entity.slug, done))
    }

    /// The settlement key must name this entity as one of its two ends.
    fn settlement_key_for(slug: &str, key: &str) -> Option<String> {
        let (debtor, _, creditor, _) = crate::cross_entity::parse_settlement_key(key)?;
        (debtor == slug || creditor == slug).then(|| key.to_string())
    }

    fn settlement_page(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let (entity, kernel) = self.entity_kernel(slug)?;
        drop(kernel);
        let Some(key) = Self::settlement_key_for(&entity.slug, field(&q, "key")) else {
            return Ok(Self::reimbursements_back(&entity.slug, "gone"));
        };
        let view = match crate::reimburse::settlement(&self.books(), &key) {
            Ok(view) => view,
            Err(err) => return Ok(Self::reimbursements_back(&entity.slug, err.code)),
        };
        let done = review_page::clean_token(field(&q, "done"));
        Ok(Response::html(
            200,
            page(
                "Reimbursement",
                &self.nav(Some(&entity.slug), "reimbursements"),
                &crate::reimburse_page::render_settlement(&entity.slug, &view, done.as_deref()),
            ),
        ))
    }

    fn settlement_commit(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, kernel) = self.entity_kernel(slug)?;
        drop(kernel);
        let Some(key) = Self::settlement_key_for(&entity.slug, field(&form, "key")) else {
            return Ok(Self::reimbursements_back(&entity.slug, "gone"));
        };
        let revision = |name: &str| field(&form, name).parse::<i64>().ok();
        let (Some(drev), Some(crev)) = (revision("drev"), revision("crev")) else {
            return Ok(Self::reimbursements_back(&entity.slug, "stale_revision"));
        };
        let done = match crate::reimburse::commit_settlement(&self.books(), &key, drev, crev) {
            Ok(()) => "settled",
            Err(err) => err.code,
        };
        Ok(Self::reimbursements_back(&entity.slug, done))
    }

    fn pairs_page(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let (entity, rows) = crate::reimburse::pair_accounts(&self.books(), slug)?;
        let done = review_page::clean_token(field(&q, "done"));
        Ok(Response::html(
            200,
            page(
                "Inter-entity accounts",
                &self.nav(Some(&entity.slug), "reimbursements"),
                &crate::reimburse_page::render_pairs(&entity, &rows, done.as_deref()),
            ),
        ))
    }

    fn pairs_back(slug: &str, done: &str) -> Response {
        Response::redirect(&format!(
            "/e/{}/inter-entity{}",
            esc(slug),
            review_page::back_query(None, &[("done", done)])
        ))
    }

    fn pairs_save(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, kernel) = self.entity_kernel(slug)?;
        drop(kernel);
        let done = match crate::reimburse::save_pair_accounts(
            &self.books(),
            &entity.slug,
            field(&form, "counterpart"),
            field(&form, "due_from"),
            field(&form, "due_to"),
        ) {
            Ok(()) => "pair_saved",
            Err(err) => err.code,
        };
        Ok(Self::pairs_back(&entity.slug, done))
    }

    fn pairs_create(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, kernel) = self.entity_kernel(slug)?;
        drop(kernel);
        let done = match crate::reimburse::create_pair_accounts(
            &self.books(),
            &entity.slug,
            field(&form, "counterpart"),
        ) {
            Ok(_) => "pair_created",
            Err(err) => err.code,
        };
        Ok(Self::pairs_back(&entity.slug, done))
    }

    /// Stored paystubs plus this entity's saved paycheck recipe defaults.
    fn paychecks(
        &self,
        entity: &RegisteredEntity,
    ) -> Result<crate::paycheck::ReviewInputs, AppError> {
        Ok(crate::paycheck::ReviewInputs {
            stubs: crate::paycheck::load_stubs(&self.books())?,
            defaults: self
                .registry()?
                .recipe_defaults(&entity.entity_id, accounting_recipes::v2::PAYCHECK)?,
            rules: self.registry()?.saved_rules(&entity.entity_id)?,
            mortgage_defaults: self
                .registry()?
                .recipe_defaults(&entity.entity_id, accounting_recipes::v2::MORTGAGE_PAYMENT)?,
            amazon: crate::amazon::inputs(&self.registry()?, entity)?,
            cross: crate::reimburse::cross_inputs(&self.books(), entity)?,
        })
    }

    /// Make a rule from a committed group, then show the Rules list (PRG).
    fn review_make_rule(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, kernel) = self.entity_kernel(slug)?;
        let parsed = match review_page::parse_rule_form(&form) {
            Ok(parsed) => parsed,
            Err(code) => return Ok(Self::review_back(&entity.slug, None, &[("done", code)])),
        };
        match review::make_rule(
            &kernel,
            &self.registry()?,
            &entity.entity_id,
            &self.hint_feed_ids(),
            &self.paychecks(&entity)?,
            &parsed.key,
            review::RuleChoice {
                scope_code: parsed.scope.as_deref(),
                pattern: parsed.pattern.as_deref(),
            },
        ) {
            Ok(_) => Ok(Response::redirect(&format!(
                "/e/{}/rules{}",
                entity.slug,
                review_page::back_query(parsed.month.as_deref(), &[("done", "rule_saved")])
            ))),
            Err(err) => Ok(Self::review_back_group(
                &entity.slug,
                parsed.month.as_deref(),
                &[("key", &parsed.key), ("done", err.code)],
            )),
        }
    }

    /// The saved rules of one entity: scope, condition, effect, hit counts.
    fn rules_page(&self, slug: &str, query: &str) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let (entity, kernel) = self.entity_kernel(slug)?;
        let inputs = self.paychecks(&entity)?;
        let board = review::load(&kernel, &self.hint_feed_ids(), &inputs, None)?;
        let rows = review::rule_rows(&kernel, &board, &inputs.rules)?;
        drop(kernel);
        let done = review_page::clean_token(field(&q, "done"));
        let month = review_page::clean_month(field(&q, "month"));
        Ok(Response::html(
            200,
            page(
                "Saved rules",
                &self.nav(Some(&entity.slug), "review"),
                &review_page::render_rules(
                    &entity.slug,
                    &entity.name,
                    &rows,
                    month.as_deref(),
                    done.as_deref(),
                ),
            ),
        ))
    }

    fn review_defaults(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, kernel) = self.entity_kernel(slug)?;
        let parsed = match review_page::parse_defaults_form(&form) {
            Ok(parsed) => parsed,
            Err(code) => return Ok(Self::review_back(&entity.slug, None, &[("done", code)])),
        };
        let done = match review::save_paycheck_defaults(
            &kernel,
            &self.registry()?,
            &entity.entity_id,
            &self.hint_feed_ids(),
            &self.paychecks(&entity)?,
            &parsed.key,
            &parsed.overrides,
        ) {
            Ok(_) => "defaults_saved",
            Err(err) => err.code,
        };
        Ok(Self::review_back_group(
            &entity.slug,
            parsed.month.as_deref(),
            &[("key", &parsed.key), ("done", done)],
        ))
    }

    fn review_paycheck_setup(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, mut kernel) = self.entity_kernel(slug)?;
        let parsed = match review_page::parse_group_form(&form) {
            Ok(parsed) => parsed,
            Err(code) => return Ok(Self::review_back(&entity.slug, None, &[("done", code)])),
        };
        let done = match review::setup_paycheck(&mut kernel, parsed.rev) {
            Ok(_) => "paycheck_ready",
            Err(err) => err.code,
        };
        Ok(Self::review_back_group(
            &entity.slug,
            parsed.month.as_deref(),
            &[("key", &parsed.key), ("done", done)],
        ))
    }

    fn review_clear(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, mut kernel) = self.entity_kernel(slug)?;
        let parsed = match review_page::parse_group_form(&form) {
            Ok(parsed) => parsed,
            Err(code) => return Ok(Self::review_back(&entity.slug, None, &[("done", code)])),
        };
        let month = parsed.month.as_deref();
        match review::clear_recipe(
            &mut kernel,
            &self.hint_feed_ids(),
            &self.paychecks(&entity)?,
            &parsed.key,
            parsed.rev,
        ) {
            Ok(()) => Ok(Self::review_back(
                &entity.slug,
                month,
                &[("done", "cleared")],
            )),
            Err(err) => Ok(Self::review_back_group(
                &entity.slug,
                month,
                &[("key", &parsed.key), ("done", err.code)],
            )),
        }
    }

    fn review_void(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, mut kernel) = self.entity_kernel(slug)?;
        let parsed = match review_page::parse_void_form(&form) {
            Ok(parsed) => parsed,
            Err(code) => return Ok(Self::review_back(&entity.slug, None, &[("done", code)])),
        };
        let month = parsed.month.as_deref();
        let done = match correct::void(
            &mut kernel,
            parsed.rev,
            &parsed.observation_id,
            &parsed.reason,
        ) {
            Ok(_) => "voided",
            Err(err) => err.code,
        };
        Ok(Self::review_back(&entity.slug, month, &[("done", done)]))
    }

    fn review_add_category(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, mut kernel) = self.entity_kernel(slug)?;
        let parsed = match review_page::parse_category_form(&form) {
            Ok(parsed) => parsed,
            Err(code) => return Ok(Self::review_back(&entity.slug, None, &[("done", code)])),
        };
        let month = parsed.month.as_deref();
        match review::add_category(&mut kernel, parsed.rev, &parsed.name, &parsed.account_type) {
            Ok(id) => Ok(Self::review_back_group(
                &entity.slug,
                month,
                &[
                    ("key", &parsed.key),
                    ("category", &id),
                    ("done", "category_added"),
                ],
            )),
            Err(err) => Ok(Self::review_back_group(
                &entity.slug,
                month,
                &[("key", &parsed.key), ("done", err.code)],
            )),
        }
    }

    fn review_run(
        &self,
        slug: &str,
        query: &str,
        notice: Option<&str>,
    ) -> Result<Response, AppError> {
        let q = parse_urlencoded(query);
        let (entity, kernel, board) = self.review_board(slug, field(&q, "month"))?;
        drop(kernel);
        Ok(Response::html(
            200,
            page(
                "Commit run",
                &self.nav(Some(&entity.slug), "review"),
                &review_page::render_run(&entity.slug, &entity.name, &board, notice),
            ),
        ))
    }

    /// Step 2 of the Commit run. A POST that writes nothing: it renders the summary.
    fn review_run_summary(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let month = field(&form, "month").to_string();
        let parsed = match review_page::parse_run_form(&form) {
            Ok(parsed) if !parsed.keys.is_empty() => parsed,
            Ok(_) => {
                return self.review_run(slug, &format!("month={month}"), Some("nothing_selected"))
            }
            Err(code) => return self.review_run(slug, &format!("month={month}"), Some(code)),
        };
        let (entity, kernel, board) = self.review_board(slug, &month)?;
        drop(kernel);
        if board.revision != parsed.rev {
            return self.review_run(slug, &format!("month={month}"), Some("stale_revision"));
        }
        let (eligible, excluded) = review::run_plan(&board);
        let selected: Vec<&review::ReviewGroup> = eligible
            .iter()
            .copied()
            .filter(|group| parsed.keys.contains(&group.key))
            .collect();
        Ok(Response::html(
            200,
            page(
                "Commit run summary",
                &self.nav(Some(&entity.slug), "review"),
                &review_page::render_summary(
                    &entity.slug,
                    &entity.name,
                    &board,
                    &selected,
                    &excluded,
                    board.revision,
                ),
            ),
        ))
    }

    fn review_run_commit(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let (entity, mut kernel) = self.entity_kernel(slug)?;
        let parsed = match review_page::parse_run_form(&form) {
            Ok(parsed) if !parsed.keys.is_empty() => parsed,
            Ok(_) => {
                return Ok(Self::review_back(
                    &entity.slug,
                    None,
                    &[("done", "nothing_selected")],
                ))
            }
            Err(code) => return Ok(Self::review_back(&entity.slug, None, &[("done", code)])),
        };
        let registry = self.registry()?;
        let outcome = review::commit_run(
            &mut kernel,
            &self.hint_feed_ids(),
            &self.paychecks(&entity)?,
            &parsed.keys,
            Some((&registry, entity.entity_id.as_str())),
            parsed.rev,
        )?;
        let count = outcome.committed.to_string();
        Ok(Self::review_back(
            &entity.slug,
            parsed.month.as_deref(),
            &[
                ("done", outcome.refused.unwrap_or("run_done")),
                ("n", &count),
            ],
        ))
    }

    fn hint_feed_ids(&self) -> Vec<String> {
        self.books()
            .config()
            .ok()
            .flatten()
            .and_then(|config| config.hint_feed_id)
            .into_iter()
            .collect()
    }

    fn create_account(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let (_, mut kernel) = self.entity_kernel(slug)?;
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let bank = field(&form, "bank").trim();
        let statement_kind = field(&form, "statement_kind").trim();
        let key = field(&form, "key").trim();
        let wants_mapping = !(bank.is_empty() && key.is_empty());
        if wants_mapping
            && (bank.is_empty() || key.is_empty() || !STATEMENT_KINDS.contains(&statement_kind))
        {
            drop(kernel);
            return self.accounts_page(
                slug,
                Some((
                    "To map a statement account, fill in bank, statement kind and key.",
                    true,
                )),
                "",
            );
        }
        let created = match create_account(&mut kernel, &account_form(&form)) {
            Ok(created) => created,
            Err(err) => {
                drop(kernel);
                return self.accounts_page(slug, Some((&err.message, true)), "");
            }
        };
        drop(kernel);
        if wants_mapping {
            if let Err(err) = self.add_mapping(
                slug,
                bank,
                statement_kind,
                key,
                &created.financial_account_id,
            ) {
                return self.accounts_page(
                    slug,
                    Some((
                        &format!("Account created, but not mapped: {}", err.message),
                        true,
                    )),
                    "",
                );
            }
        }
        Ok(Response::redirect(&format!(
            "/e/{slug}/accounts?created=account"
        )))
    }

    /// "Move to entity…": the account, its imported data and its mapping
    /// rows go to another entity (see `relocate`).
    fn move_account(&self, slug: &str, id: &str, request: &Request) -> Result<Response, AppError> {
        // Same 404 as the other entity routes for an unknown source.
        drop(self.entity_kernel(slug)?);
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let target = field(&form, "target");
        match move_account(&self.data_dir, slug, target, id) {
            Ok(outcome) => self.accounts_page(
                target,
                Some((
                    &format!(
                        "Moved “{}” here with {}.",
                        outcome.account_name,
                        outcome.summary()
                    ),
                    false,
                )),
                "",
            ),
            Err(err) => self.accounts_page(slug, Some((&err.message, true)), ""),
        }
    }

    /// Accept an open statement chain issue with the owner's note (ADR 0014).
    fn resolve_issue(&self, slug: &str, id: &str, request: &Request) -> Result<Response, AppError> {
        let (_, mut kernel) = self.entity_kernel(slug)?;
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let result = kernel.resolve_account_issue(id, field(&form, "note"));
        drop(kernel);
        match result {
            Ok(_) => self.accounts_page(slug, Some(("Issue resolved.", false)), ""),
            Err(err) => {
                let text = match err.token {
                    Some("note") => "Write a note (1 to 500 characters) saying why this is fine.",
                    Some("not_open") => "That issue is already cleared or resolved.",
                    _ => "That issue cannot be resolved.",
                };
                self.accounts_page(slug, Some((text, true)), "")
            }
        }
    }

    fn map_existing(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let (_, kernel) = self.entity_kernel(slug)?;
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let id = field(&form, "financial_account_id");
        let exists = kernel.financial_account(id)?.is_some();
        drop(kernel);
        let kind = field(&form, "statement_kind");
        let bank = field(&form, "bank").trim();
        let key = field(&form, "key").trim();
        if !exists || bank.is_empty() || key.is_empty() || !STATEMENT_KINDS.contains(&kind) {
            return self.accounts_page(
                slug,
                Some((
                    "Pick an account and fill in bank, statement kind and key.",
                    true,
                )),
                "",
            );
        }
        match self.add_mapping(slug, bank, kind, key, id) {
            Ok(()) => Ok(Response::redirect(&format!(
                "/e/{slug}/accounts?created=mapping"
            ))),
            Err(err) => self.accounts_page(slug, Some((&err.message, true)), ""),
        }
    }

    fn map_hint(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        drop(self.entity_kernel(slug)?);
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        match hints::save_mapping(
            &self.books(),
            slug,
            field(&form, "role"),
            field(&form, "financial_account_id"),
            field(&form, "name"),
        ) {
            Ok(()) => Ok(Response::redirect(&format!(
                "/e/{slug}/accounts?created=hint"
            ))),
            Err(err) => self.accounts_page(slug, Some((&err.message, true)), ""),
        }
    }

    // ----- monarch hints ------------------------------------------------

    fn hints_page(&self, message: Option<(&str, bool)>) -> Result<Response, AppError> {
        if self.registry()?.list()?.is_empty() {
            return Ok(Response::redirect("/entities/new"));
        }
        let mut body = String::from(
            "<h1>Monarch hints</h1>\
<p class=\"muted\">A Monarch CSV is a hint feed. Its rows are stored and can be imported again, \
and they are not posted. They are not worklist rows. Map each Monarch account on the Accounts page first: \
a last 4, or a payroll name with no last 4.</p>",
        );
        if let Some((text, error)) = message {
            body.push_str(&notice(text, error));
        }
        if let Some(config) = self.books().config()? {
            body.push_str(&hint_mapping_list(&config.hint_account));
        }
        body.push_str(
            "<section><form method=\"post\" action=\"/hints\" enctype=\"multipart/form-data\">\
<label><span>Monarch CSV</span><input type=\"file\" name=\"file\" accept=\".csv,text/csv\" required></label>\
<label class=\"check\"><input type=\"checkbox\" name=\"complete_snapshot\" value=\"1\"> \
<span>Complete snapshot: void stored rows for these accounts that this file leaves out. \
Leave this off for a filtered or partial export. A voided row stays voided if it is uploaded again.</span></label>\
<button name=\"action\" value=\"import\">Import hints</button> \
<button name=\"action\" value=\"preview\">Preview (writes nothing)</button></form></section>",
        );
        let status = if message.is_some_and(|(_, error)| error) {
            400
        } else {
            200
        };
        Ok(Response::html(
            status,
            page("Monarch hints", &self.nav(None, "hints"), &body),
        ))
    }

    fn import_hints(&self, request: &Request) -> Result<Response, AppError> {
        let parts = request
            .header("content-type")
            .and_then(boundary)
            .and_then(|boundary| parse_multipart(&request.body, &boundary))
            .ok_or_else(|| AppError::new("upload", "send the file as multipart/form-data"))?;
        let file = parts
            .iter()
            .find(|part| part.name == "file" && part.filename.is_some())
            .ok_or_else(|| AppError::new("upload", "choose a .csv file"))?;
        let name = file.filename.as_deref().unwrap_or("");
        if !name.to_ascii_lowercase().ends_with(".csv") || name.contains(['/', '\\']) {
            return self.hints_page(Some(("choose a .csv file", true)));
        }
        let csv = String::from_utf8(file.data.clone())
            .map_err(|_| AppError::new("file", "the file is not text"))?;
        let text_field = |name: &str| {
            parts
                .iter()
                .find(|part| part.name == name && part.filename.is_none())
                .map(|part| String::from_utf8_lossy(&part.data).into_owned())
        };
        let complete_snapshot = text_field("complete_snapshot").is_some_and(|value| value == "1");
        if text_field("action").is_some_and(|value| value == "preview") {
            return match hints::preview_csv(&self.books(), &csv, complete_snapshot) {
                Ok(preview) => {
                    self.hints_page(Some((&hint_preview(&preview, complete_snapshot), false)))
                }
                Err(err) => self.hints_page(Some((&err.message, true))),
            };
        }
        match hints::import_csv(&self.books(), &csv, complete_snapshot) {
            Ok(report) => self.hints_page(Some((&hint_result(&report), false))),
            Err(err) => self.hints_page(Some((&err.message, true))),
        }
    }

    // ----- upload -------------------------------------------------------

    /// A default entity from a form or query: empty means none.
    fn default_entity(&self, value: &str) -> Result<Option<RegisteredEntity>, AppError> {
        if value.is_empty() {
            return Ok(None);
        }
        if !valid_slug(value) {
            return Err(AppError::new(
                "entity",
                "no registered entity has that short name",
            ));
        }
        self.registry()?
            .get(value)?
            .map(Some)
            .ok_or_else(|| AppError::new("entity", "no registered entity has that short name"))
    }

    fn entity_options(
        &self,
        selected: Option<&str>,
        blank: Option<&str>,
    ) -> Result<String, AppError> {
        let mut out = blank
            .map(|label| option("", label, selected.is_none()))
            .unwrap_or_default();
        for entity in self.registry()?.list()? {
            out.push_str(&option(
                &entity.slug,
                &entity.name,
                selected == Some(entity.slug.as_str()),
            ));
        }
        Ok(out)
    }

    fn upload_page(&self, query: &str) -> Result<Response, AppError> {
        if self.registry()?.list()?.is_empty() {
            return Ok(Response::redirect("/entities/new"));
        }
        let query = parse_urlencoded(query);
        let default = self.default_entity(field(&query, "entity"))?;
        let slug = default.as_ref().map(|entity| entity.slug.as_str());
        let body = format!(
            "<h1>Upload statements</h1><section>\
<form method=\"post\" action=\"/upload\" enctype=\"multipart/form-data\">\
<label><span>Statement files</span><input type=\"file\" name=\"files\" accept=\".pdf,.json,application/pdf,application/json\" multiple required></label>\
<label><span>Default entity for new accounts</span><select name=\"entity\">{}</select></label>\
<p class=\"muted\">Each account section of a statement is imported into the entity that owns its mapped account, \
so one statement can feed several entities. The default entity is only preselected when you create an account \
for an unmapped section. PDF statements are copied into <code>local-data/inbox/</code> and extracted with bankstmt; \
already-extracted <code>bank-statement</code> JSON is imported directly. Files stay on this computer.</p>\
<button>Upload and import</button></form></section>",
            self.entity_options(slug, Some("(none)"))?
        );
        Ok(Response::html(
            200,
            page("Upload", &self.nav(slug, "upload"), &body),
        ))
    }

    fn upload(&self, request: &Request) -> Result<Response, AppError> {
        let parts = request
            .header("content-type")
            .and_then(boundary)
            .and_then(|boundary| parse_multipart(&request.body, &boundary))
            .ok_or_else(|| AppError::new("upload", "send the files as multipart/form-data"))?;
        let default = parts
            .iter()
            .find(|part| part.name == "entity" && part.filename.is_none())
            .map(|part| String::from_utf8_lossy(&part.data).trim().to_string())
            .unwrap_or_default();
        let default = self.default_entity(&default)?;
        let inbox = self.data_dir.join("inbox");
        fs::create_dir_all(&inbox).map_err(|_| AppError::new("inbox", "cannot create inbox"))?;
        let mut stored = Vec::new();
        let mut rejected = 0;
        for part in parts.iter().filter(|part| part.name == "files") {
            let Some(original) = part.filename.as_deref().filter(|name| !name.is_empty()) else {
                continue;
            };
            match safe_upload_name(original) {
                Some(name) => stored.push(store_upload(&inbox, &name, &part.data)?),
                None => rejected += 1,
            }
        }
        if stored.is_empty() && rejected == 0 {
            return Err(AppError::new(
                "upload",
                "choose at least one PDF or JSON file",
            ));
        }
        let message = (rejected > 0).then(|| {
            (
                format!(
                    "{rejected} file(s) skipped: only .pdf and .json statements are accepted (column=unsupported)."
                ),
                true,
            )
        });
        self.import_and_render(&stored, default.as_ref(), message)
    }

    fn retry(&self, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let files = self.stored_files(&form)?;
        let default = self.default_entity(field(&form, "default_entity"))?;
        self.import_and_render(&files, default.as_ref(), None)
    }

    /// Create-and-map (or map-to-existing) one unmapped account section, then
    /// retry the batch. The section is re-read from the stored file, so keys
    /// never travel in the page.
    fn fix(&self, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let files = self.stored_files(&form)?;
        let default = self.default_entity(field(&form, "default_entity"))?;
        let source = field(&form, "file");
        if !files.iter().any(|name| name == source) {
            return Err(AppError::new(
                "file",
                "that file is not part of this upload",
            ));
        }
        let json = fs::read_to_string(self.json_for(source)).map_err(|_| {
            AppError::new(
                "file",
                "the extracted statement is missing; upload it again",
            )
        })?;
        let accounts = statement_accounts(&json)?;
        let account = field(&form, "account")
            .parse::<usize>()
            .ok()
            .and_then(|index| accounts.get(index))
            .ok_or_else(|| AppError::new("account", "that statement account is not in the file"))?;
        let outcome = match field(&form, "action") {
            "create" => {
                let slug = field(&form, "entity");
                self.entity_kernel(slug).and_then(|(entity, mut kernel)| {
                    create_account(&mut kernel, &account_form(&form))
                        .map(|created| (entity.slug, created.financial_account_id))
                })
            }
            "existing" => {
                let (slug, id) = field(&form, "target").split_once('|').unwrap_or(("", ""));
                self.entity_kernel(slug).and_then(|(entity, kernel)| {
                    match kernel.financial_account(id)? {
                        Some(row) => Ok((entity.slug, row.id)),
                        None => Err(AppError::new("account", "pick an existing account")),
                    }
                })
            }
            _ => Err(AppError::new("action", "unknown action")),
        };
        let message = match outcome.and_then(|(slug, id)| {
            self.add_mapping(&slug, &account.bank, &account.kind, &account.key, &id)
                .map(|()| slug)
        }) {
            Ok(slug) => (
                format!(
                    "Mapped {} {} {} to {}. Retried the upload.",
                    account.bank,
                    account.kind,
                    display_key(&account.key),
                    slug
                ),
                false,
            ),
            Err(err) => (err.message, true),
        };
        self.import_and_render(&files, default.as_ref(), Some(message))
    }

    /// Stored names from a retry form. Each must be a plain name in the inbox.
    fn stored_files(&self, form: &Form) -> Result<Vec<String>, AppError> {
        let mut files = Vec::new();
        for name in fields(form, "files") {
            if safe_upload_name(name).as_deref() != Some(name)
                || !self.data_dir.join("inbox").join(name).is_file()
            {
                return Err(AppError::new(
                    "file",
                    "a file in this upload is missing from the inbox",
                ));
            }
            files.push(name.to_string());
        }
        if files.is_empty() {
            return Err(AppError::new("file", "no files to retry"));
        }
        Ok(files)
    }

    fn json_for(&self, stored: &str) -> PathBuf {
        if stored.ends_with(".json") {
            self.data_dir.join("inbox").join(stored)
        } else {
            let stem = stored.strip_suffix(".pdf").unwrap_or(stored);
            self.data_dir.join("extracted").join(format!("{stem}.json"))
        }
    }

    /// Every entity's accounts, for "map to existing": `(entity, listing)`.
    fn all_accounts(&self) -> Result<Vec<(RegisteredEntity, AccountListing)>, AppError> {
        self.books().all_accounts()
    }

    fn import_and_render(
        &self,
        files: &[String],
        default: Option<&RegisteredEntity>,
        message: Option<(String, bool)>,
    ) -> Result<Response, AppError> {
        let config = self.ensure_config()?;
        let candidates: Vec<Candidate> = files
            .iter()
            .map(|name| {
                let path = self.data_dir.join("inbox").join(name);
                let format = Format::of(&path).unwrap_or(Format::Unsupported);
                Candidate { path, format }
            })
            .collect();
        // Paystub PDFs need no account mapping: stored as evidence.
        let (paystubs, statements) = partition(&candidates, self.pdftotext_cmd.as_deref());
        let paths: Vec<PathBuf> = statements.into_iter().map(|c| c.path).collect();
        let default_slug = default.map(|entity| entity.slug.as_str());
        let results = if paths.is_empty() {
            Vec::new()
        } else {
            import_routed(
                &self.data_dir,
                &config,
                default_slug,
                &paths,
                self.bankstmt_cmd.as_deref(),
            )?
        };
        let stubs = process(&self.books(), &paystubs, true)?;
        let mut body = String::from("<h1>Import results</h1>");
        if let Some((text, error)) = &message {
            body.push_str(&notice(text, *error));
        }
        if !results.is_empty() {
            body.push_str(&results_table(&results));
        }
        if !stubs.is_empty() {
            body.push_str(&paystubs_table(&stubs));
        }
        if results.iter().any(RoutedFile::has_unmapped) {
            let entities = self.entity_options(default_slug, None)?;
            let accounts = self.all_accounts()?;
            body.push_str(&unmapped_section(
                &results,
                files,
                default_slug,
                &entities,
                &accounts,
            ));
        }
        let mut retry = String::from("<form method=\"post\" action=\"/retry\">");
        for name in files {
            retry.push_str(&hidden("files", name));
        }
        retry.push_str(&hidden("default_entity", default_slug.unwrap_or("")));
        retry.push_str("<button class=\"alt\">Retry these files</button></form>");
        body.push_str(&format!(
            "<section>{retry}<p><a href=\"/upload{}\">Upload more</a></p></section>",
            default_slug
                .map(|slug| format!("?entity={}", esc(slug)))
                .unwrap_or_default()
        ));
        Ok(Response::html(
            200,
            page("Import results", &self.nav(default_slug, "upload"), &body),
        ))
    }

    // ----- extractor map ------------------------------------------------

    fn extractor_map_page(&self, message: Option<(&str, bool)>) -> Result<Response, AppError> {
        let path = map_path(&self.data_dir);
        let mut body = String::from(
            "<h1>Extractor map</h1><p>AFCU statements print account headings without numbers. \
The extractor looks each heading up in <code>local-data/local/accounts.toml</code> \
and needs a stable <code>key</code> for it (and optionally the last 4). \
Other entries in that file, such as OFX bank ids, are kept as they are and are not shown.</p>",
        );
        if let Some((text, error)) = message {
            body.push_str(&notice(text, error));
        }
        match ExtractorMap::load(&path) {
            Ok(map) => {
                let mut rows = String::new();
                for entry in map.heading_entries() {
                    rows.push_str(&format!(
                        "<tr><td>{}</td><td>{}</td><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
                        esc(&entry.bank),
                        esc(&entry.heading),
                        esc(&display_key(&entry.key)),
                        entry
                            .last4
                            .as_deref()
                            .map(|last4| format!("…{}", esc(last4)))
                            .unwrap_or_else(|| "—".to_string()),
                        if entry.has_bank_id { "set" } else { "—" }
                    ));
                }
                if rows.is_empty() {
                    rows =
                        "<tr><td colspan=\"5\" class=\"muted\">No heading entries yet.</td></tr>"
                            .into();
                }
                body.push_str(&format!(
                    "<section><h2>Heading entries</h2><table><tr><th>Bank</th><th>Heading</th><th>Key</th>\
<th>Last 4</th><th>OFX bank id</th></tr>{rows}</table></section>\
<section><h2>Add or update a heading</h2><form method=\"post\" action=\"/extractor-map\">\
<label><span>Bank</span><select name=\"bank\">{}</select></label>\
<label><span>Heading as printed</span><input name=\"heading\" required maxlength=\"120\" placeholder=\"Example Share Savings\"></label>\
<label><span>Key</span><input name=\"key\" required maxlength=\"120\" placeholder=\"afcu-savings-01\"></label>\
<label><span>Last 4 (optional)</span><input name=\"last4\" maxlength=\"4\" inputmode=\"numeric\" pattern=\"[0-9]{{4}}\"></label>\
<p class=\"muted\">If the bank renames an account, add the new heading with the same key so transaction ids stay stable.</p>\
<button>Save heading</button></form></section>",
                    option("afcu", "AFCU", true)
                ));
            }
            Err(err) => body.push_str(&notice(&err.message, true)),
        }
        let status = if message.is_some_and(|(_, error)| error) {
            400
        } else {
            200
        };
        Ok(Response::html(
            status,
            page("Extractor map", &self.nav(None, "extractor-map"), &body),
        ))
    }

    fn save_extractor_map(&self, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let path = map_path(&self.data_dir);
        let last4 = field(&form, "last4").trim();
        let result = ExtractorMap::load(&path).and_then(|mut map| {
            map.upsert_heading(
                field(&form, "bank"),
                field(&form, "heading"),
                field(&form, "key"),
                (!last4.is_empty()).then_some(last4),
            )?;
            map.save(&path)
        });
        match result {
            Ok(()) => self.extractor_map_page(Some(("Heading saved.", false))),
            Err(err) => self.extractor_map_page(Some((&err.message, true))),
        }
    }
}

// ----- rendering helpers --------------------------------------------------

fn account_form(form: &Form) -> AccountForm {
    AccountForm {
        name: field(form, "name").to_string(),
        kind: field(form, "kind").to_string(),
        tracking_mode: field(form, "tracking_mode").to_string(),
        institution: field(form, "institution").to_string(),
        last4: field(form, "last4").to_string(),
    }
}

#[derive(Default)]
struct AccountDefaults {
    name: String,
    kind: String,
    institution: String,
    last4: String,
}

fn kind_options(selected: &str) -> String {
    KINDS
        .iter()
        .map(|(value, label)| option(value, label, *value == selected))
        .collect()
}

fn account_fields(defaults: &AccountDefaults) -> String {
    let kind = if defaults.kind.is_empty() {
        "checking"
    } else {
        defaults.kind.as_str()
    };
    format!(
        "<label><span>Name</span><input name=\"name\" required maxlength=\"120\" value=\"{}\" placeholder=\"Example Checking\"></label>\
<label><span>Kind</span><select name=\"kind\">{}</select></label>\
<label><span>Currency</span><input value=\"USD\" disabled size=\"4\"></label>\
<label><span>Tracking mode</span><select name=\"tracking_mode\">{}{}</select></label>\
<p class=\"muted\">Black box is for cash only; every other kind, brokerage included, is transparent. \
A transparent account also gets its ledger account. Real estate and vehicles are fixed assets, \
whose value is tracked over time from estimates. Gift cards and other assets \
(anything else you own that holds a balance) are other assets.</p>\
<label><span>Institution</span><input name=\"institution\" maxlength=\"120\" value=\"{}\"></label>\
<label><span>Last 4</span><input name=\"last4\" maxlength=\"4\" inputmode=\"numeric\" pattern=\"[0-9]{{4}}\" value=\"{}\"></label>",
        esc(&defaults.name),
        kind_options(kind),
        option("transparent", "Transparent", true),
        option("black_box", "Black box", false),
        esc(&defaults.institution),
        esc(&defaults.last4)
    )
}

fn create_account_form(slug: &str, defaults: &AccountDefaults) -> String {
    let statement_kinds: String = STATEMENT_KINDS
        .iter()
        .map(|kind| option(kind, kind, *kind == "deposit"))
        .collect();
    format!(
        "<form method=\"post\" action=\"/e/{}/accounts\"><section><h2>New financial account</h2>{}\
<h2>Statement mapping (optional)</h2>\
<p class=\"muted\">Fill these in to route a statement account here. Key is the printed last 4, \
or the extractor's account key when no last 4 is printed.</p>\
<label><span>Bank</span><input name=\"bank\" placeholder=\"example\"></label>\
<label><span>Statement kind</span><select name=\"statement_kind\">{statement_kinds}</select></label>\
<label><span>Key</span><input name=\"key\" placeholder=\"1234\"></label>\
<button>Create account</button></section></form>",
        esc(slug),
        account_fields(defaults)
    )
}

fn account_select(accounts: &[AccountListing]) -> String {
    accounts
        .iter()
        .map(|listing| {
            let label = match &listing.account.last4 {
                Some(last4) => format!("{} (…{last4})", listing.account.name),
                None => listing.account.name.clone(),
            };
            option(&listing.account.id, &label, false)
        })
        .collect()
}

fn hint_mapping_form(slug: &str, accounts: &[AccountListing], mapped: &[HintAccount]) -> String {
    let options = account_select(accounts);
    if options.is_empty() && mapped.is_empty() {
        return String::new();
    }
    let mut listed = String::new();
    if !mapped.is_empty() {
        listed.push_str("<ul>");
        for row in mapped {
            if row.payroll {
                listed.push_str(&format!(
                    "<li>Payroll name {}</li>",
                    esc(row.name.as_deref().unwrap_or(""))
                ));
            } else {
                listed.push_str(&format!("<li>{}</li>", esc(&hints::mapping_label(row))));
            }
        }
        listed.push_str("</ul>");
    }
    format!(
        "<form method=\"post\" action=\"/e/{}/hint-mappings\"><section><h2>Map a Monarch hint account</h2>\
<p class=\"muted\">A last 4 matches a Monarch account such as Name (...2210). A payroll name has no last 4 \
and is stored as a cross-check, not posted.</p>{listed}\
<label><span>Role</span><select name=\"role\">\
<option value=\"last4\">Last 4 of an account</option>\
<option value=\"payroll\">Payroll name</option></select></label>\
<label><span>Account</span><select name=\"financial_account_id\">{options}</select></label>\
<label><span>Payroll account name</span><input name=\"name\" placeholder=\"Payroll Tracking\"></label>\
<button>Save hint mapping</button></section></form>",
        esc(slug)
    )
}

fn hint_mapping_list(rows: &[HintAccount]) -> String {
    if rows.is_empty() {
        return "<p class=\"muted\">No Monarch accounts are mapped yet.</p>".to_string();
    }
    let mut out = String::from("<ul>");
    for row in rows {
        let entity = esc(row.entity.as_deref().unwrap_or(""));
        if row.payroll {
            out.push_str(&format!("<li>Payroll name → {entity}</li>"));
        } else {
            out.push_str(&format!(
                "<li>{} → {entity}</li>",
                esc(&hints::mapping_label(row))
            ));
        }
    }
    out.push_str("</ul>");
    out
}

fn hint_result(report: &HintImport) -> String {
    let mut text = format!(
        "Imported {} new, {} revised, {} unchanged, {} voided.",
        report.inserted, report.revised, report.unchanged, report.voided
    );
    if report.still_voided > 0 {
        text.push_str(&format!(
            " {} already voided and left voided.",
            report.still_voided
        ));
    }
    text.push_str(&format!(
        " Worklist: {} unreviewed, {} interpreted, {} reconciled.",
        report.worklist.unreviewed, report.worklist.interpreted, report.worklist.reconciled
    ));
    text
}

fn hint_preview(preview: &HintPreview, complete_snapshot: bool) -> String {
    let mut text = format!(
        "Preview, nothing written: {} rows across {} mapped accounts.",
        preview.data_rows,
        preview.accounts.len()
    );
    if complete_snapshot {
        text.push_str(&format!(
            " A complete snapshot would void {} stored rows.",
            preview.would_void
        ));
    } else {
        text.push_str(" An ordinary import voids nothing.");
    }
    if preview.still_voided > 0 {
        text.push_str(&format!(
            " {} rows were voided earlier and stay voided.",
            preview.still_voided
        ));
    }
    text
}

fn map_existing_form(slug: &str, accounts: &[AccountListing]) -> String {
    if accounts.is_empty() {
        return String::new();
    }
    let statement_kinds: String = STATEMENT_KINDS
        .iter()
        .map(|kind| option(kind, kind, *kind == "deposit"))
        .collect();
    format!(
        "<form method=\"post\" action=\"/e/{}/mappings\"><section><h2>Map a statement account to an existing account</h2>\
<label><span>Account</span><select name=\"financial_account_id\">{}</select></label>\
<label><span>Bank</span><input name=\"bank\" required placeholder=\"example\"></label>\
<label><span>Statement kind</span><select name=\"statement_kind\">{statement_kinds}</select></label>\
<label><span>Key</span><input name=\"key\" required placeholder=\"1234\"></label>\
<button>Save mapping</button></section></form>",
        esc(slug),
        account_select(accounts)
    )
}

fn move_form(slug: &str, account_id: &str, targets: &[RegisteredEntity]) -> String {
    if targets.is_empty() {
        return "—".to_string();
    }
    let options: String = targets
        .iter()
        .map(|entity| option(&entity.slug, &entity.name, false))
        .collect();
    format!(
        "<form method=\"post\" action=\"/e/{}/accounts/{}/move\" class=\"inline\">\
<select name=\"target\" aria-label=\"Move to entity\" required>{options}</select> \
<button type=\"submit\">Move</button></form>",
        esc(slug),
        esc(account_id)
    )
}

fn accounts_table(
    slug: &str,
    accounts: &[AccountListing],
    mappings: &[ConfigAccount],
    targets: &[RegisteredEntity],
) -> String {
    if accounts.is_empty() {
        return "<section><p class=\"muted\">No financial accounts yet.</p></section>".to_string();
    }
    let mut rows = String::new();
    for listing in accounts {
        let account = &listing.account;
        let ledger = match listing.ledger.as_slice() {
            [] => "—".to_string(),
            items => items
                .iter()
                .map(|row| format!("{} / {}", esc(&row.account_type), esc(&row.kind)))
                .collect::<Vec<_>>()
                .join("<br>"),
        };
        let mapped: Vec<String> = mappings
            .iter()
            .filter(|row| row.financial_account_id == account.id)
            .map(|row| {
                format!(
                    "<code>{} · {} · {}</code>",
                    esc(&row.bank),
                    esc(&row.kind),
                    esc(&display_key(&row.key))
                )
            })
            .collect();
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            {
                let name = match &listing.opening {
                    Some(opening) => format!(
                        "{}<br><span class=\"muted\" title=\"Derived from the earliest imported statement; moves back when an older one is imported\">opening {} on {}</span>",
                        esc(&account.name),
                        esc(&money(opening.opening_minor)),
                        esc(&opening.period_start)
                    ),
                    None => esc(&account.name).to_string(),
                };
                format!(
                    "{}<br><span class=\"muted\">{}</span>",
                    name,
                    transactions::account_link(slug, &account.id)
                )
            },
            esc(&account.kind),
            esc(&account.currency),
            match legacy_note(account, &listing.ledger) {
                Some(note) => format!(
                    "{}<br><span class=\"muted\">{}</span>",
                    esc(&account.tracking_mode),
                    esc(&note)
                ),
                None => esc(&account.tracking_mode).to_string(),
            },
            esc(account.institution.as_deref().unwrap_or("—")),
            account
                .last4
                .as_deref()
                .map(|last4| format!("…{}", esc(last4)))
                .unwrap_or_else(|| "—".to_string()),
            ledger,
            if mapped.is_empty() { "—".to_string() } else { mapped.join("<br>") },
            move_form(slug, &account.id, targets)
        ));
    }
    format!(
        "<section><h2>Financial accounts</h2><table><tr><th>Name</th><th>Kind</th><th>Currency</th>\
<th>Tracking</th><th>Institution</th><th>Last 4</th><th>Ledger account</th><th>Statement mappings</th><th>Move to entity…</th></tr>{rows}</table></section>"
    )
}

/// Open statement chain issues, each with a resolve form.
fn issues_section(slug: &str, accounts: &[AccountListing]) -> String {
    let mut rows = String::new();
    for listing in accounts {
        let owed = account_owed(&listing.account.kind);
        for issue in &listing.open_issues {
            let value = issue_json(issue, owed);
            let text = |pointer: &str| {
                value
                    .pointer(pointer)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}<br><span class=\"muted\">{}</span></td>\
<td>closing {} on {}<br>opening {} on {}<br>difference {}</td><td>{}</td></tr>",
                esc(&listing.account.name),
                esc(&text("/reason")),
                esc(&text("/explanation")),
                esc(&text("/earlier_statement/closing")),
                esc(&issue.prior_period_end),
                esc(&text("/later_statement/opening")),
                esc(&issue.period_start),
                esc(&text("/difference")),
                format_args!(
                    "<form method=\"post\" action=\"/e/{}/issues/{}/resolve\" class=\"inline\">\
<input name=\"note\" maxlength=\"500\" required placeholder=\"Why this is fine\" aria-label=\"Resolution note\"> \
<button type=\"submit\">Resolve</button></form>",
                    esc(slug),
                    esc(&issue.id)
                ),
            ));
        }
    }
    if rows.is_empty() {
        return String::new();
    }
    format!(
        "<section><h2>Open issues</h2><p class=\"muted\">Balance mismatches between adjacent statements (the later one starts within 7 days of the earlier one's end, but does not open at its closing). An issue clears by itself if a re-imported statement makes the balances tie; resolve it only when you know why it is fine.</p>\
<table><tr><th>Account</th><th>Issue</th><th>Balances</th><th>Resolve</th></tr>{rows}</table></section>"
    )
}

/// Coverage gaps: information only, no resolve form.
fn coverage_gaps_section(accounts: &[AccountListing]) -> String {
    let mut rows = String::new();
    for listing in accounts {
        let owed = account_owed(&listing.account.kind);
        for gap in &listing.coverage_gaps {
            let value = coverage_gap_json(gap, owed);
            let text = |pointer: &str| {
                value
                    .pointer(pointer)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{} to {}<br><span class=\"muted\">{} days between statements</span></td>\
<td>closing {} on {}<br>opening {} on {}</td><td>{}</td></tr>",
                esc(&listing.account.name),
                esc(&gap.gap_start),
                esc(&gap.gap_end),
                gap.days_apart,
                esc(&text("/earlier_statement/closing")),
                esc(&gap.prior_period_end),
                esc(&text("/later_statement/opening")),
                esc(&gap.period_start),
                esc(&text("/movement")),
            ));
        }
    }
    if rows.is_empty() {
        return String::new();
    }
    format!(
        "<section><h2>Coverage gaps</h2><p class=\"muted\">Information, not problems: dates no imported statement covers (statements more than 7 days apart), with the net movement still to account for there. Nothing to resolve; a gap disappears once statements covering it are uploaded, in any order.</p>\
<table><tr><th>Account</th><th>Uncovered dates</th><th>Balances</th><th>Net movement</th></tr>{rows}</table></section>"
    )
}

fn failure_hint(column: &str) -> &'static str {
    match column {
        "account" => "Map this account below; the upload is then retried.",
        "unmapped_heading" => "Only unmapped extractor headings were found. Add them on the Extractor map page, or ignore them.",
        "reconciliation" => "The extractor could not reconcile this statement (exit 2).",
        "unsupported" => "The extractor does not support this statement (exit 3). An AFCU heading may need an entry on the Extractor map page.",
        "extractor" => "The extractor is not installed or failed. Run ./scripts/local.sh (see docs/LOCAL_SETUP.md).",
        "entity" => "Add entity = \"<slug>\" to this mapping in local-data/accounts.toml, or pick a default entity.",
        _ => "",
    }
}

fn failure_cell(column: &str, message: &str) -> String {
    let hint = failure_hint(column);
    format!(
        "<span class=\"err\">column={}</span><br><span class=\"muted\">{}</span>{}",
        esc(column),
        esc(&display_key(message)),
        if hint.is_empty() {
            String::new()
        } else {
            format!("<br>{}", esc(hint))
        }
    )
}

fn section_cell(section: &SectionResult) -> String {
    if section.pass_through && section.status == SectionStatus::Unmapped {
        return "<span class=\"skip\">not imported</span> <span class=\"muted\">pass-through service, not an account</span>".to_string();
    }
    match &section.status {
        SectionStatus::Imported {
            inserted,
            revised,
            unchanged,
        } => format!(
            "<span class=\"ok\">imported</span> <span class=\"muted\">{inserted} new, {revised} revised, {unchanged} unchanged</span>{}",
            issues_note(section)
        ),
        SectionStatus::Skipped => {
            "<span class=\"skip\">skipped</span> <span class=\"muted\">already imported, nothing changed</span>".to_string()
        }
        SectionStatus::Unmapped => failure_cell(
            "account",
            "no [[account]] row maps this bank, kind and key",
        ),
        SectionStatus::Failed { column, message } => failure_cell(column, message),
    }
}

/// What an import did to the account's statement chain issues.
fn issues_note(section: &SectionResult) -> String {
    let Some(sync) = &section.issues else {
        return String::new();
    };
    let mut issues = Vec::new();
    if !sync.opened.is_empty() {
        issues.push(format!("{} issue(s) recorded", sync.opened.len()));
    }
    if !sync.cleared.is_empty() {
        issues.push(format!("{} issue(s) cleared", sync.cleared.len()));
    }
    if !sync.open.is_empty() {
        issues.push(format!("{} open on this account", sync.open.len()));
    }
    // Coverage gaps are information, not warnings.
    let mut gaps = Vec::new();
    if !sync.gaps_filled.is_empty() {
        gaps.push(format!("{} coverage gap(s) filled", sync.gaps_filled.len()));
    }
    if !sync.gaps.is_empty() {
        gaps.push(format!("{} coverage gap(s) remain", sync.gaps.len()));
    }
    let mut out = String::new();
    if !issues.is_empty() {
        out.push_str(&format!(
            "<br><span class=\"warn\">{}</span> <span class=\"muted\">see Open issues on the Accounts page</span>",
            esc(&issues.join(", "))
        ));
    }
    if !gaps.is_empty() {
        out.push_str(&format!(
            "<br><span class=\"muted\">{} (information; see Coverage gaps on the Accounts page)</span>",
            esc(&gaps.join(", "))
        ));
    }
    out
}

/// Paystubs from an upload: one row per stub, stored as evidence.
fn paystubs_table(files: &[PaystubFile]) -> String {
    let mut rows = String::new();
    for file in files {
        let name = file
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("file");
        if let Some((column, message)) = &file.error {
            rows.push_str(&format!(
                "<tr><td>{}</td><td colspan=\"5\">{}</td></tr>",
                esc(name),
                failure_cell(column, message)
            ));
            continue;
        }
        for stub in &file.stubs {
            let printed = &stub.checked.printed;
            let status = match stub.status {
                StubStatus::Imported | StubStatus::Revised => {
                    format!("<span class=\"ok\">{}</span>", stub.status.as_str())
                }
                other => format!("<span class=\"skip\">{}</span>", other.as_str()),
            };
            let mut notes = Vec::new();
            for issue in &stub.checked.issues {
                notes.push(format!(
                    "<span class=\"err\">{}</span> {}",
                    esc(issue.code),
                    esc(&issue.explanation)
                ));
            }
            for warning in &stub.checked.warnings {
                let label = warning
                    .label
                    .as_deref()
                    .map(|label| format!(" ({})", esc(label)))
                    .unwrap_or_default();
                notes.push(format!(
                    "<span class=\"warn\">{}</span>{label}",
                    esc(warning.code)
                ));
            }
            if notes.is_empty() {
                notes.push(
                    "<span class=\"ok\">adds up; every line has a recipe role</span>".to_string(),
                );
            }
            let legs: Vec<String> = stub
                .checked
                .lines
                .iter()
                .filter(|line| line.line.section == paystub_adapter::Section::Distribution)
                .zip(stub.links.iter())
                .map(|(line, links)| {
                    let last4 = line.line.account_last4.as_deref().unwrap_or("????");
                    match links.as_slice() {
                        [one] => format!("••{} → {}", esc(last4), esc(&one.name)),
                        [] => format!("••{} (no account)", esc(last4)),
                        _ => format!("••{} (several accounts)", esc(last4)),
                    }
                })
                .collect();
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}<br><span class=\"muted\">{} to {}</span></td><td>{}</td><td>{}<br><span class=\"muted\">{}</span></td><td>{}</td><td>{}</td></tr>",
                esc(name),
                esc(&printed.pay_date),
                esc(&printed.period_start),
                esc(&printed.period_end),
                printed.net.current_minor.map(money).unwrap_or_default(),
                status,
                if stub.checked.recipe_ready() { "recipe-ready" } else { "not recipe-ready" },
                legs.join("<br>"),
                notes.join("<br>"),
            ));
        }
    }
    format!(
        "<section><h2>Paystubs</h2><p class=\"muted\">Earnings statements need no account mapping. They are stored as evidence; commit each paycheck from the Review page. Unmapped labels go in <code>local-data/local/paystub-labels.toml</code>.</p>\
<table><tr><th>File</th><th>Pay date</th><th>Net pay</th><th>Result</th><th>Deposits</th><th>Checks</th></tr>{rows}</table></section>"
    )
}

fn results_table(results: &[RoutedFile]) -> String {
    let mut rows = String::new();
    for file in results {
        let name = file
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("file");
        if let Some((column, message)) = &file.error {
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>—</td><td>—</td><td>{}</td></tr>",
                file.index,
                esc(name),
                failure_cell(column, message)
            ));
            continue;
        }
        if file.sections.is_empty() {
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td class=\"muted\">no account sections</td><td>—</td><td>—</td></tr>",
                file.index,
                esc(name)
            ));
        }
        for section in &file.sections {
            rows.push_str(&format!(
                "<tr><td>{}.{}</td><td>{}</td><td>{} · {} · {}<br><span class=\"muted\">{}</span></td><td>{}</td><td>{}</td></tr>",
                file.index,
                section.section + 1,
                esc(name),
                esc(&section.bank),
                esc(&section.kind),
                esc(&display_key(&section.key)),
                esc(&section.product),
                section
                    .entity
                    .as_ref()
                    .map(|entity| esc(&entity.name))
                    .unwrap_or_else(|| "—".to_string()),
                section_cell(section)
            ));
        }
        for heading in &file.unmapped_headings {
            let activity = match heading.zero_activity {
                Some(true) => ", no activity",
                _ => "",
            };
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}<br><span class=\"muted\">{}</span></td><td>—</td><td><span class=\"skip\">not imported</span> <span class=\"muted\">unmapped heading, {} transaction(s){}</span><br>Add it on the <a href=\"/extractor-map\">Extractor map</a> page if you use this account.</td></tr>",
                file.index,
                esc(name),
                esc(&heading.heading_ref),
                esc(&heading.product),
                heading.transactions,
                activity
            ));
        }
    }
    if rows.is_empty() {
        rows = "<tr><td colspan=\"5\" class=\"muted\">No files.</td></tr>".to_string();
    }
    format!(
        "<section><h2>Account sections</h2><table><tr><th>#</th><th>File</th><th>Account</th><th>Entity</th><th>Result</th></tr>{rows}</table></section>"
    )
}

fn existing_options(accounts: &[(RegisteredEntity, AccountListing)]) -> String {
    accounts
        .iter()
        .map(|(entity, listing)| {
            let label = match &listing.account.last4 {
                Some(last4) => format!("{} · {} (…{last4})", entity.name, listing.account.name),
                None => format!("{} · {}", entity.name, listing.account.name),
            };
            option(
                &format!("{}|{}", entity.slug, listing.account.id),
                &label,
                false,
            )
        })
        .collect()
}

fn unmapped_section(
    results: &[RoutedFile],
    files: &[String],
    default_slug: Option<&str>,
    entity_options: &str,
    accounts: &[(RegisteredEntity, AccountListing)],
) -> String {
    let mut seen: Vec<(String, String, String)> = Vec::new();
    let mut out = String::new();
    for file in results {
        let Some(stored) = file.path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        for section in &file.sections {
            if section.status != SectionStatus::Unmapped {
                continue;
            }
            let id = (
                section.bank.clone(),
                section.kind.clone(),
                section.key.clone(),
            );
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            if section.pass_through {
                out.push_str(&format!(
                    "<div class=\"fix\"><p><strong>{} · {} · {}</strong> <span class=\"muted\">{}</span></p>\
<p class=\"muted\">No opening or closing balance is printed, so this is a pass-through (\"via\") service \
that moves money between your accounts and keeps no balance. It is not a financial account, so no \
account is suggested for it. Using such statements as evidence for the real accounts' transactions \
is planned; until then this section is left unimported.</p></div>",
                    esc(&section.bank),
                    esc(&section.kind),
                    esc(&display_key(&section.key)),
                    esc(&section.product),
                ));
                continue;
            }
            let mut common = hidden("file", stored);
            common.push_str(&hidden("account", &section.section.to_string()));
            common.push_str(&hidden("default_entity", default_slug.unwrap_or("")));
            for name in files {
                common.push_str(&hidden("files", name));
            }
            let defaults = AccountDefaults {
                name: section.product.clone(),
                kind: suggested_kind(&section.kind).to_string(),
                institution: section.bank.clone(),
                last4: section
                    .last4
                    .clone()
                    .or_else(|| {
                        (section.key.len() == 4 && section.key.bytes().all(|b| b.is_ascii_digit()))
                            .then(|| section.key.clone())
                    })
                    .unwrap_or_default(),
            };
            let existing = if accounts.is_empty() {
                String::new()
            } else {
                format!(
                    "<form method=\"post\" action=\"/fix\">{common}{}\
<h2>…or map to an existing account</h2>\
<label><span>Account</span><select name=\"target\">{}</select></label>\
<button class=\"alt\">Map and retry</button></form>",
                    hidden("action", "existing"),
                    existing_options(accounts)
                )
            };
            out.push_str(&format!(
                "<div class=\"fix\"><p><strong>{} · {} · {}</strong> <span class=\"muted\">{}</span></p>\
<div class=\"row\"><form method=\"post\" action=\"/fix\">{common}{}<h2>Create and map</h2>\
<label><span>Entity</span><select name=\"entity\">{entity_options}</select></label>{}\
<button>Create, map and retry</button></form>{existing}</div></div>",
                esc(&section.bank),
                esc(&section.kind),
                esc(&display_key(&section.key)),
                esc(&section.product),
                hidden("action", "create"),
                account_fields(&defaults)
            ));
        }
    }
    if out.is_empty() {
        return String::new();
    }
    format!("<section><h2>Unmapped account sections</h2>{out}</section>")
}

/// A plain inbox name: ASCII letters, digits, `.`, `_`, `-`; a `.pdf` or
/// `.json` extension (lowercased); no leading dot; at most 120 bytes.
pub fn safe_upload_name(original: &str) -> Option<String> {
    let base = original.rsplit(['/', '\\']).next().unwrap_or(original);
    let (stem, ext) = base.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    if ext != "pdf" && ext != "json" {
        return None;
    }
    let mut clean: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    clean = clean.trim_start_matches('.').to_string();
    clean.truncate(100);
    if clean.is_empty() {
        clean = "statement".to_string();
    }
    Some(format!("{clean}.{ext}"))
}

/// Save an upload into the inbox. Identical bytes reuse the stored file; a
/// different file with the same name gets a `-2`, `-3`, ... suffix.
fn store_upload(inbox: &Path, name: &str, data: &[u8]) -> Result<String, AppError> {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "pdf"));
    for attempt in 1..1000 {
        let candidate = if attempt == 1 {
            name.to_string()
        } else {
            format!("{stem}-{attempt}.{ext}")
        };
        let path = inbox.join(&candidate);
        match fs::read(&path) {
            Ok(existing) if existing == data => return Ok(candidate),
            Ok(_) => continue,
            Err(_) => {
                fs::write(&path, data)
                    .map_err(|_| AppError::new("inbox", "cannot save the upload"))?;
                return Ok(candidate);
            }
        }
    }
    Err(AppError::new("inbox", "too many files with that name"))
}
