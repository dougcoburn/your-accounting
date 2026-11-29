//! `ya serve` pages and handlers. Server-rendered HTML forms, no JavaScript.
//!
//! Every handler is a plain function of [`Request`] so tests drive it
//! without a socket. Requests must name this server in `Host` (DNS
//! rebinding) and a POST that carries `Origin` must come from this server
//! (cross-site form posts).

use std::fs;
use std::path::{Path, PathBuf};

use accounting_kernel::v2::Kernel;
use statement_adapter::{
    append_config_account, import_statement_files, load_config, new_id, statement_accounts,
    ConfigAccount, FileResult, FileStatus, ImportConfig,
};

use crate::accounts::{
    create_account, display_key, list_accounts, suggested_kind, AccountForm, AccountListing, KINDS,
};
use crate::error::AppError;
use crate::extractor_map::{map_path, ExtractorMap};
use crate::html::{esc, hidden, option, page, STYLE};
use crate::http::{Request, Response};
use crate::multipart::{boundary, parse_multipart, parse_urlencoded};
use crate::registry::{valid_slug, RegisteredEntity, Registry};

const STATEMENT_KINDS: &[&str] = &["deposit", "card", "loan"];

pub struct App {
    pub data_dir: PathBuf,
    pub port: u16,
    /// Extractor override (tests use the synthetic stub). `None` follows the
    /// usual order: `BANKSTMT_CMD`, `bankstmt_cmd`, `bankstmt`, `uv run`.
    pub bankstmt_cmd: Option<String>,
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
        }
    }

    fn config_path(&self) -> PathBuf {
        self.data_dir.join("accounts.toml")
    }

    fn host_ok(&self, request: &Request) -> bool {
        let Some(host) = request.header("host") else {
            return false;
        };
        let host = host.to_ascii_lowercase();
        let port = self.port;
        host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}")
    }

    fn origin_ok(&self, request: &Request) -> bool {
        match request.header("origin") {
            None => true,
            Some(origin) => {
                let origin = origin.to_ascii_lowercase();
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
            (true, ["e", slug, "accounts"]) => self.create_account(slug, request),
            (true, ["e", slug, "mappings"]) => self.map_existing(slug, request),
            (false, ["e", slug, "upload"]) => self.upload_page(slug),
            (true, ["e", slug, "upload"]) => self.upload(slug, request),
            (true, ["e", slug, "fix"]) => self.fix(slug, request),
            (true, ["e", slug, "retry"]) => self.retry(slug, request),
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

    fn registry(&self) -> Result<Registry, AppError> {
        Registry::open(&self.data_dir)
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
            for (path, label) in [("accounts", "Accounts"), ("upload", "Upload statements")] {
                out.push_str(&format!(
                    "<a href=\"/e/{}/{path}\"{}>{label}</a>",
                    esc(slug),
                    if tab == path { " class=\"on\"" } else { "" }
                ));
            }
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
        if !valid_slug(slug) {
            return Err(AppError::new(
                "entity",
                "no registered entity has that short name",
            ));
        }
        self.registry()?.open_checked(slug)
    }

    // ----- entities -----------------------------------------------------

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
            "<h1>Entities</h1><section><table><tr><th>Entity</th><th>Database</th><th></th></tr>{rows}</table>\
<p><a href=\"/entities/new\">+ Add another entity</a></p></section>"
        );
        Ok(Response::html(
            200,
            page("Entities", &self.nav(None, ""), &body),
        ))
    }

    fn new_entity_page(&self, error: Option<&AppError>, name: &str) -> Result<Response, AppError> {
        let first = self.registry()?.list()?.is_empty();
        let intro = if first {
            "<h1>Create your first entity</h1><p>An entity is one set of books, such as a household or a \
business. Each entity gets its own database. You can add more entities later.</p>"
        } else {
            "<h1>Add an entity</h1><p>Each entity gets its own database.</p>"
        };
        let body = format!(
            "{intro}{}<section><form method=\"post\" action=\"/entities\">\
<label><span>Name</span><input name=\"name\" required maxlength=\"120\" value=\"{}\" placeholder=\"Example Household\"></label>\
<p class=\"muted\">The database file name comes from the name, for example \
<code>Acme LLC</code> becomes <code>db/acme-llc.sqlite</code>.</p>\
<button>Create entity</button></form></section>",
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

    fn config(&self) -> Result<Option<ImportConfig>, AppError> {
        let path = self.config_path();
        if !path.is_file() {
            return Ok(None);
        }
        load_config(&path).map(Some).map_err(|_| {
            AppError::new(
                "config",
                "local-data/accounts.toml cannot be read; fix it by hand",
            )
        })
    }

    /// The config, creating `accounts.toml` with a fresh feed id when missing.
    fn ensure_config(&self) -> Result<ImportConfig, AppError> {
        if let Some(config) = self.config()? {
            return Ok(config);
        }
        let text = format!(
            "# Written by ya serve. Each [[account]] row maps (bank, kind, key) to a\n\
             # financial account in the entity database named by entity.\n\
             feed_id = \"{}\"\nfeed_name = \"Bank statements\"\n",
            new_id()
        );
        fs::create_dir_all(&self.data_dir)
            .and_then(|_| fs::write(self.config_path(), text))
            .map_err(|_| AppError::new("config", "cannot write local-data/accounts.toml"))?;
        self.config()?
            .ok_or_else(|| AppError::new("config", "cannot read local-data/accounts.toml"))
    }

    fn add_mapping(
        &self,
        slug: &str,
        bank: &str,
        kind: &str,
        key: &str,
        financial_account_id: &str,
    ) -> Result<(), AppError> {
        self.ensure_config()?;
        append_config_account(
            &self.config_path(),
            &ConfigAccount {
                bank: bank.to_string(),
                kind: kind.to_string(),
                key: key.to_string(),
                financial_account_id: financial_account_id.to_string(),
                entity: Some(slug.to_string()),
            },
            &new_id(),
        )
        .map_err(|err| match err.to_string().as_str() {
            "column=duplicate" => AppError::new(
                "duplicate",
                "that statement account is already mapped; edit local-data/accounts.toml to change it",
            ),
            "column=config_value" => AppError::new(
                "mapping",
                "bank, kind and key cannot contain quotes, # or backslashes",
            ),
            _ => AppError::new("config", "cannot update local-data/accounts.toml"),
        })
    }

    fn mappings_for(&self, slug: &str) -> Vec<ConfigAccount> {
        self.config()
            .ok()
            .flatten()
            .map(|config| {
                config
                    .account
                    .into_iter()
                    .filter(|row| row.entity.as_deref().is_none_or(|entity| entity == slug))
                    .collect()
            })
            .unwrap_or_default()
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
            _ => {}
        }
        body.push_str(&accounts_table(&accounts, &mappings));
        body.push_str("<div class=\"row\">");
        body.push_str(&create_account_form(slug, &AccountDefaults::default()));
        body.push_str(&map_existing_form(slug, &accounts));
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

    // ----- upload -------------------------------------------------------

    fn upload_page(&self, slug: &str) -> Result<Response, AppError> {
        let (entity, _) = self.entity_kernel(slug)?;
        let body = format!(
            "<h1>{} · Upload statements</h1><section>\
<form method=\"post\" action=\"/e/{}/upload\" enctype=\"multipart/form-data\">\
<label><span>Statement files</span><input type=\"file\" name=\"files\" accept=\".pdf,.json,application/pdf,application/json\" multiple required></label>\
<p class=\"muted\">PDF statements are copied into <code>local-data/inbox/</code> and extracted with bankstmt. \
Already-extracted <code>bank-statement</code> JSON is imported directly. Files stay on this computer.</p>\
<button>Upload and import</button></form></section>",
            esc(&entity.name),
            esc(slug)
        );
        Ok(Response::html(
            200,
            page("Upload", &self.nav(Some(slug), "upload"), &body),
        ))
    }

    fn upload(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        self.entity_kernel(slug)?;
        let parts = request
            .header("content-type")
            .and_then(boundary)
            .and_then(|boundary| parse_multipart(&request.body, &boundary))
            .ok_or_else(|| AppError::new("upload", "send the files as multipart/form-data"))?;
        let inbox = self.data_dir.join("inbox");
        fs::create_dir_all(&inbox).map_err(|_| AppError::new("inbox", "cannot create inbox"))?;
        let mut stored = Vec::new();
        let mut rejected = Vec::new();
        for part in parts.iter().filter(|part| part.name == "files") {
            let Some(original) = part.filename.as_deref().filter(|name| !name.is_empty()) else {
                continue;
            };
            match safe_upload_name(original) {
                Some(name) => stored.push(store_upload(&inbox, &name, &part.data)?),
                None => rejected.push(original.to_string()),
            }
        }
        if stored.is_empty() && rejected.is_empty() {
            return Err(AppError::new(
                "upload",
                "choose at least one PDF or JSON file",
            ));
        }
        let mut message = String::new();
        if !rejected.is_empty() {
            message = format!(
                "{} file(s) skipped: only .pdf and .json statements are accepted (column=unsupported).",
                rejected.len()
            );
        }
        self.import_and_render(
            slug,
            &stored,
            (!message.is_empty()).then_some((message, true)),
        )
    }

    fn retry(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let files = self.stored_files(&form)?;
        self.import_and_render(slug, &files, None)
    }

    /// Create-and-map (or map-to-existing) one unmapped statement account, then
    /// retry the batch. The account is re-read from the stored file, so keys
    /// never travel in the page.
    fn fix(&self, slug: &str, request: &Request) -> Result<Response, AppError> {
        let form = parse_urlencoded(&String::from_utf8_lossy(&request.body));
        let files = self.stored_files(&form)?;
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
        let (_, mut kernel) = self.entity_kernel(slug)?;
        let outcome = match field(&form, "action") {
            "create" => create_account(&mut kernel, &account_form(&form))
                .map(|created| created.financial_account_id),
            "existing" => {
                let id = field(&form, "financial_account_id");
                match kernel.financial_account(id)? {
                    Some(row) => Ok(row.id),
                    None => Err(AppError::new("account", "pick an existing account")),
                }
            }
            _ => Err(AppError::new("action", "unknown action")),
        };
        drop(kernel);
        let message = match outcome
            .and_then(|id| self.add_mapping(slug, &account.bank, &account.kind, &account.key, &id))
        {
            Ok(()) => (
                format!(
                    "Mapped {} {} {}. Retried the upload.",
                    account.bank,
                    account.kind,
                    display_key(&account.key)
                ),
                false,
            ),
            Err(err) => (err.message, true),
        };
        self.import_and_render(slug, &files, Some(message))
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

    fn import_and_render(
        &self,
        slug: &str,
        files: &[String],
        message: Option<(String, bool)>,
    ) -> Result<Response, AppError> {
        let config = self.ensure_config()?;
        let (entity, mut kernel) = self.entity_kernel(slug)?;
        let paths: Vec<PathBuf> = files
            .iter()
            .map(|name| self.data_dir.join("inbox").join(name))
            .collect();
        let results = import_statement_files(
            &mut kernel,
            &config,
            Some(slug),
            &self.data_dir,
            &paths,
            self.bankstmt_cmd.as_deref(),
        )?;
        let accounts = list_accounts(&kernel)?;
        drop(kernel);
        let mut body = format!("<h1>{} · Import results</h1>", esc(&entity.name));
        if let Some((text, error)) = &message {
            body.push_str(&notice(text, *error));
        }
        body.push_str(&results_table(&results, files));
        body.push_str(&unmapped_section(slug, &results, files, &accounts));
        let mut retry = format!("<form method=\"post\" action=\"/e/{}/retry\">", esc(slug));
        for name in files {
            retry.push_str(&hidden("files", name));
        }
        retry.push_str("<button class=\"alt\">Retry these files</button></form>");
        body.push_str(&format!(
            "<section>{retry}<p><a href=\"/e/{}/upload\">Upload more</a> · \
<a href=\"/e/{0}/accounts\">Accounts</a></p></section>",
            esc(slug)
        ));
        Ok(Response::html(
            200,
            page("Import results", &self.nav(Some(slug), "upload"), &body),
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
<p class=\"muted\">Black box is allowed for brokerage and cash only. HSA and all other kinds are transparent. \
A transparent account also gets its ledger account.</p>\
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

fn accounts_table(accounts: &[AccountListing], mappings: &[ConfigAccount]) -> String {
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
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            esc(&account.name),
            esc(&account.kind),
            esc(&account.currency),
            esc(&account.tracking_mode),
            esc(account.institution.as_deref().unwrap_or("—")),
            account
                .last4
                .as_deref()
                .map(|last4| format!("…{}", esc(last4)))
                .unwrap_or_else(|| "—".to_string()),
            ledger,
            if mapped.is_empty() { "—".to_string() } else { mapped.join("<br>") }
        ));
    }
    format!(
        "<section><h2>Financial accounts</h2><table><tr><th>Name</th><th>Kind</th><th>Currency</th>\
<th>Tracking</th><th>Institution</th><th>Last 4</th><th>Ledger account</th><th>Statement mappings</th></tr>{rows}</table></section>"
    )
}

fn status_cell(result: &FileResult) -> String {
    match &result.status {
        FileStatus::Imported {
            inserted,
            revised,
            unchanged,
        } => format!(
            "<span class=\"ok\">imported</span> <span class=\"muted\">{inserted} new, {revised} revised, {unchanged} unchanged</span>"
        ),
        FileStatus::Skipped => {
            "<span class=\"skip\">skipped</span> <span class=\"muted\">already imported, nothing changed</span>".to_string()
        }
        FileStatus::Failed { column, message } => {
            let hint = match column.as_str() {
                "account" => "An account in this statement is not mapped. Fix it below, then the file is retried.",
                "chain" => "This statement's opening balance does not match the previous statement's closing balance.",
                "reconciliation" => "The extractor could not reconcile this statement (exit 2).",
                "unsupported" => "The extractor does not support this statement (exit 3). An AFCU heading may need an entry on the Extractor map page.",
                "extractor" => "The extractor is not installed or failed. Run ./scripts/local.sh (see docs/LOCAL_SETUP.md).",
                _ => "",
            };
            format!(
                "<span class=\"err\">column={}</span><br><span class=\"muted\">{}</span>{}",
                esc(column),
                esc(message),
                if hint.is_empty() { String::new() } else { format!("<br>{}", esc(hint)) }
            )
        }
    }
}

fn results_table(results: &[FileResult], files: &[String]) -> String {
    let mut rows = String::new();
    for result in results {
        let name = result
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("file");
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
            result.index,
            esc(name),
            status_cell(result)
        ));
    }
    if rows.is_empty() {
        rows = format!(
            "<tr><td colspan=\"3\" class=\"muted\">No files ({} given).</td></tr>",
            files.len()
        );
    }
    format!(
        "<section><h2>Files</h2><table><tr><th>#</th><th>File</th><th>Result</th></tr>{rows}</table></section>"
    )
}

fn unmapped_section(
    slug: &str,
    results: &[FileResult],
    files: &[String],
    accounts: &[AccountListing],
) -> String {
    let mut seen: Vec<(String, String, String)> = Vec::new();
    let mut out = String::new();
    for result in results {
        let Some(stored) = result.path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if result.unmapped.is_empty() {
            continue;
        }
        let Ok(all) = fs::read_to_string(json_path_for(&result.path))
            .map_err(|_| ())
            .and_then(|json| statement_accounts(&json).map_err(|_| ()))
        else {
            continue;
        };
        for unmapped in &result.unmapped {
            let id = (
                unmapped.bank.clone(),
                unmapped.kind.clone(),
                unmapped.key.clone(),
            );
            if seen.contains(&id) {
                continue;
            }
            let Some(index) = all.iter().position(|account| {
                account.bank == unmapped.bank
                    && account.kind == unmapped.kind
                    && account.key == unmapped.key
            }) else {
                continue;
            };
            seen.push(id);
            let mut common = hidden("file", stored);
            common.push_str(&hidden("account", &index.to_string()));
            for name in files {
                common.push_str(&hidden("files", name));
            }
            let defaults = AccountDefaults {
                name: unmapped.product.clone(),
                kind: suggested_kind(&unmapped.kind).to_string(),
                institution: unmapped.bank.clone(),
                last4: unmapped
                    .last4
                    .clone()
                    .or_else(|| {
                        (unmapped.key.len() == 4
                            && unmapped.key.bytes().all(|b| b.is_ascii_digit()))
                        .then(|| unmapped.key.clone())
                    })
                    .unwrap_or_default(),
            };
            let existing = if accounts.is_empty() {
                String::new()
            } else {
                format!(
                    "<form method=\"post\" action=\"/e/{}/fix\">{common}{}\
<h2>…or map to an existing account</h2>\
<label><span>Account</span><select name=\"financial_account_id\">{}</select></label>\
<button class=\"alt\">Map and retry</button></form>",
                    esc(slug),
                    hidden("action", "existing"),
                    account_select(accounts)
                )
            };
            out.push_str(&format!(
                "<div class=\"fix\"><p><strong>{} · {} · {}</strong> <span class=\"muted\">{}</span></p>\
<div class=\"row\"><form method=\"post\" action=\"/e/{}/fix\">{common}{}<h2>Create and map</h2>{}\
<button>Create, map and retry</button></form>{existing}</div></div>",
                esc(&unmapped.bank),
                esc(&unmapped.kind),
                esc(&display_key(&unmapped.key)),
                esc(&unmapped.product),
                esc(slug),
                hidden("action", "create"),
                account_fields(&defaults)
            ));
        }
    }
    if out.is_empty() {
        return String::new();
    }
    format!("<section><h2>Unmapped accounts</h2>{out}</section>")
}

fn json_path_for(stored: &Path) -> PathBuf {
    let is_json = stored.extension().and_then(|ext| ext.to_str()) == Some("json");
    if is_json {
        return stored.to_path_buf();
    }
    let stem = stored
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("statement");
    stored
        .parent()
        .and_then(Path::parent)
        .map(|data| data.join("extracted").join(format!("{stem}.json")))
        .unwrap_or_default()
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
