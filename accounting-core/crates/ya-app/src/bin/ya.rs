//! Local `ya`. Prints file indexes, account keys and columns, never statement text.
//!
//! - `ya init`: create the data directory and the (empty) entity registry.
//! - `ya serve [--port N]`: the local web UI on http://127.0.0.1:N (default 5170).
//! - `ya mcp [--root <dir>]...`: an MCP server on stdio for agent harnesses.
//!   Statement paths must be inside a `--root` or a `YA_IMPORT_ROOTS` entry
//!   (`:`-separated); without one, or with one that does not exist, the entity
//!   and account tools still work and the statement tools explain how to fix
//!   the roots (`no_root`, `bad_root`). Stdout is protocol only.
//! - `ya import-statements [--entity <slug>] <pdf-or-json-or-dir>...`: each account
//!   section goes to the entity that owns its mapped account; `--entity` is the
//!   default for rows written without an entity.
//! - `ya import-mortgage-statement --entity <slug> <file>...`: store each
//!   servicer statement (ya-mortgage-statement/1) as evidence for its loan and
//!   link it to its bank debit. Prints the file index, last 4, payment date and
//!   outcome, never amounts.
//! - `ya import-amazon-orders --entity <slug> <dir-or-csv>...`: store the
//!   Amazon order export (the unzipped Your Orders folder or its CSV files)
//!   as evidence. Prints counts only, never products, order ids or amounts.
//! - `ya reimbursements --entity <slug>`: counts of the entity's cross-entity
//!   claims (ADR 0013), settlement candidates, half findings by claim
//!   instance, and how each pair's inter-entity accounts resolve. No amounts.
//!   Settling is done on the Reimbursements page of `ya serve`.
//! - `ya inter-entity --entity <slug> --counterpart <slug> (--create |
//!   --due-from <id> --due-to <id>)`: choose or create the due-from and
//!   due-to accounts the entity uses with the other entity.
//! - `ya review-gate --key <key.json> [--json] [--baseline-out <file>]
//!   [--after-reimport <file>] [--after-next-month <file>]`: the slice 9 gate
//!   against a counts-only `ya-review-key/1` key. Reads the books, never writes
//!   them. Prints counts, key group ids and failure classes only. Exit 0 pass,
//!   1 fail or error, 2 incomplete (G6 or G8 had no baseline).

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use statement_adapter::load_config;
use ya_app::accounts::display_key;
use ya_app::http::{bind, serve};
use ya_app::intake::Roots;
use ya_app::mcp::Server;
use ya_app::registry::Registry;
use ya_app::review_gate;
use ya_app::routing::{import_routed, SectionStatus};
use ya_app::service::Books;
use ya_app::web::App;

const USAGE: &str = "usage: ya init | ya serve [--port N] | ya mcp [--root <dir>]... | ya import-statements [--entity <slug>] <pdf-or-json-or-dir>... | ya import-mortgage-statement --entity <slug> <file>... | ya import-amazon-orders --entity <slug> <dir-or-csv>... | ya reimbursements --entity <slug> | ya inter-entity --entity <slug> --counterpart <slug> (--create | --due-from <id> --due-to <id>) | ya review-gate --key <key.json> [--json] [--baseline-out <file>] [--after-reimport <file>] [--after-next-month <file>]";
const DEFAULT_PORT: u16 = 5170;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("init") => init(),
        Some("serve") => serve_cmd(args.collect()),
        Some("mcp") => mcp_cmd(args.collect()),
        Some("import-statements") => import(args.collect()),
        Some("import-mortgage-statement") => import_mortgage(args.collect()),
        Some("import-amazon-orders") => import_amazon(args.collect()),
        Some("reimbursements") => reimbursements_cmd(args.collect()),
        Some("inter-entity") => inter_entity_cmd(args.collect()),
        Some("review-gate") => review_gate_cmd(args.collect()),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(1)
        }
    }
}

fn data_dir() -> PathBuf {
    env::var("YA_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("local-data"))
}

fn init() -> ExitCode {
    let dir = data_dir();
    for sub in ["inbox", "extracted", "db", "evidence"] {
        if std::fs::create_dir_all(dir.join(sub)).is_err() {
            eprintln!("column=data_dir");
            return ExitCode::from(1);
        }
    }
    match Registry::open(&dir).and_then(|registry| registry.list()) {
        Ok(entities) => {
            println!("data directory ready; entities={}", entities.len());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(1)
        }
    }
}

fn serve_cmd(args: Vec<String>) -> ExitCode {
    let mut port = DEFAULT_PORT;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--port" => match iter.next().and_then(|value| value.parse::<u16>().ok()) {
                Some(value) => port = value,
                None => {
                    eprintln!("{USAGE}");
                    return ExitCode::from(1);
                }
            },
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(1);
            }
        }
    }
    let dir = data_dir();
    if let Err(err) = Registry::open(&dir) {
        eprintln!("{err}");
        return ExitCode::from(1);
    }
    let listener = match bind(port) {
        Ok(listener) => listener,
        Err(_) => {
            eprintln!(
                "column=port: cannot listen on 127.0.0.1:{port}; is ya serve already running?"
            );
            return ExitCode::from(1);
        }
    };
    let port = listener
        .local_addr()
        .map(|addr| addr.port())
        .unwrap_or(port);
    let app = App::new(dir, port);
    println!("ya serve: open http://127.0.0.1:{port}/ (Ctrl-C to stop)");
    serve(listener, |request| app.handle(request));
    ExitCode::SUCCESS
}

fn mcp_cmd(args: Vec<String>) -> ExitCode {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match (arg.as_str(), arg.strip_prefix("--root=")) {
            (_, Some(value)) => roots.push(PathBuf::from(value)),
            ("--root", None) => match iter.next() {
                Some(value) => roots.push(PathBuf::from(value)),
                None => {
                    eprintln!("{USAGE}");
                    return ExitCode::from(1);
                }
            },
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(1);
            }
        }
    }
    if let Some(value) = env::var_os("YA_IMPORT_ROOTS") {
        roots.extend(env::split_paths(&value).filter(|path| !path.as_os_str().is_empty()));
    }
    let roots = Roots::new(&roots);
    let dir = data_dir();
    if let Err(err) = Registry::open(&dir) {
        eprintln!("{err}");
        return ExitCode::from(1);
    }
    let resolved = roots.resolve();
    eprintln!(
        "ya mcp: ready on stdio; import roots={} missing={}",
        resolved.valid.len(),
        resolved.missing.len()
    );
    let server = Server::new(dir, roots);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    match server.run(stdin.lock(), stdout.lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("column=stdio");
            ExitCode::from(1)
        }
    }
}

fn import_amazon(args: Vec<String>) -> ExitCode {
    let mut entity: Option<String> = None;
    let mut paths = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--entity" {
            entity = iter.next();
            if entity.is_none() {
                eprintln!("{USAGE}");
                return ExitCode::from(1);
            }
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    let Some(entity) = entity.filter(|_| !paths.is_empty()) else {
        eprintln!("{USAGE}");
        return ExitCode::from(1);
    };
    let mut files = Vec::new();
    for path in &paths {
        for file in ya_app::amazon::export_paths(path) {
            match std::fs::read(&file) {
                Ok(bytes) => files.push(bytes),
                Err(_) => {
                    eprintln!("file={} code=file", files.len() + 1);
                    return ExitCode::from(1);
                }
            }
        }
    }
    if files.is_empty() {
        eprintln!("code=amazon_file no Amazon export files at that path");
        return ExitCode::from(1);
    }
    let books = Books::new(data_dir());
    match ya_app::amazon::import_into(&books, &entity, &files) {
        Ok((reports, summary)) => {
            for (index, report) in reports.iter().enumerate() {
                println!(
                    "file={} kind={} rows={} new={}",
                    index + 1,
                    report.kind.code(),
                    report.rows,
                    report.new_document
                );
            }
            println!(
                "items={} charges={} matched_charges={} tied_charges={} refunds={} matched_refunds={} bounded={}",
                summary.items,
                summary.charges,
                summary.matched_charges,
                summary.tied_charges,
                summary.refunds,
                summary.matched_refunds,
                summary.bounded
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(1)
        }
    }
}

fn import_mortgage(args: Vec<String>) -> ExitCode {
    let mut entity: Option<String> = None;
    let mut paths = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--entity" {
            entity = iter.next();
            if entity.is_none() {
                eprintln!("{USAGE}");
                return ExitCode::from(1);
            }
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    let Some(entity) = entity.filter(|_| !paths.is_empty()) else {
        eprintln!("{USAGE}");
        return ExitCode::from(1);
    };
    let books = Books::new(data_dir());
    let mut failed = false;
    for (index, path) in paths.iter().enumerate() {
        let result = std::fs::read(path)
            .map_err(|_| ya_app::error::AppError::new("file", "cannot read the file"))
            .and_then(|bytes| ya_app::mortgage::import_file_into(&books, &entity, &bytes, None));
        match result {
            Ok(report) if report.statements.is_empty() => println!(
                "file={} loan_last4={} payments=0 outcome=no_payments",
                index + 1,
                report.loan_last4
            ),
            Ok(report) => {
                for stmt in &report.statements {
                    println!(
                        "file={} loan_last4={} payment_date={} outcome={}",
                        index + 1,
                        stmt.loan_last4,
                        stmt.payment_date,
                        stmt.outcome
                    );
                }
            }
            Err(err) => {
                failed = true;
                eprintln!("file={} {err}", index + 1);
            }
        }
    }
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn import(args: Vec<String>) -> ExitCode {
    let mut entity: Option<String> = None;
    let mut paths = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--entity" {
            match iter.next() {
                Some(value) => entity = Some(value),
                None => {
                    eprintln!("{USAGE}");
                    return ExitCode::from(1);
                }
            }
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    if paths.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(1);
    }
    let dir = data_dir();
    let config_path = dir.join("accounts.toml");
    if !config_path.is_file() {
        eprintln!("column=config");
        eprintln!("map an account in ya serve, or copy fixtures/statements/accounts.example.toml into the data directory as accounts.toml");
        return ExitCode::from(1);
    }
    let config = match load_config(&config_path) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };
    let routed = match import_routed(&dir, &config, entity.as_deref(), &paths, None) {
        Ok(routed) => routed,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };
    let mut imported = 0;
    let mut failed = false;
    for file in &routed {
        if let Some((_, message)) = &file.error {
            failed = true;
            eprintln!("file={} {message}", file.index);
            continue;
        }
        for heading in &file.unmapped_headings {
            eprintln!(
                "file={} warning=unmapped_heading transactions={}: map it on the Extractor map page or ignore it",
                file.index, heading.transactions
            );
        }
        for section in &file.sections {
            let entity = section
                .entity
                .as_ref()
                .map(|entity| entity.slug.as_str())
                .unwrap_or("-");
            let key = display_key(&section.key);
            match &section.status {
                SectionStatus::Imported { .. } => {
                    imported += 1;
                    // Counts only: issue amounts stay in ya serve and ya mcp.
                    let issues = section
                        .issues
                        .as_ref()
                        .map(|sync| {
                            format!(
                                " issues_opened={} issues_cleared={} issues_open={} gaps_filled={} coverage_gaps={}",
                                sync.opened.len(),
                                sync.cleared.len(),
                                sync.open.len(),
                                sync.gaps_filled.len(),
                                sync.gaps.len()
                            )
                        })
                        .unwrap_or_default();
                    println!(
                        "file={} section={} account_key={key} entity={entity} imported{issues}",
                        file.index,
                        section.section + 1
                    );
                }
                SectionStatus::Skipped => {
                    imported += 1;
                    println!(
                        "file={} section={} account_key={key} entity={entity} skipped",
                        file.index,
                        section.section + 1
                    );
                }
                SectionStatus::Unmapped => {
                    failed = true;
                    eprintln!("file={} section={} account_key={key} column=account: map this account in ya serve", file.index, section.section + 1);
                }
                SectionStatus::Failed { message, .. } => {
                    failed = true;
                    eprintln!(
                        "file={} section={} entity={entity} {}",
                        file.index,
                        section.section + 1,
                        display_key(message)
                    );
                }
            }
        }
    }
    println!("imported={imported}");
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

#[derive(Default)]
struct GateArgs {
    key: Option<PathBuf>,
    json: bool,
    baseline_out: Option<PathBuf>,
    after_reimport: Option<PathBuf>,
    after_next_month: Option<PathBuf>,
}

fn gate_args(args: Vec<String>) -> Option<GateArgs> {
    let mut out = GateArgs::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let slot = match arg.as_str() {
            "--json" => {
                out.json = true;
                continue;
            }
            "--key" => &mut out.key,
            "--baseline-out" => &mut out.baseline_out,
            "--after-reimport" => &mut out.after_reimport,
            "--after-next-month" => &mut out.after_next_month,
            _ => return None,
        };
        *slot = Some(PathBuf::from(iter.next()?));
    }
    out.key.is_some().then_some(out)
}

/// Counts only: a read error names the file role, never a path or a value.
fn read_baseline(
    path: Option<&PathBuf>,
    role: &str,
) -> Result<Option<review_gate::Baseline>, String> {
    let Some(path) = path else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(path)
        .map_err(|_| format!("column={role}: cannot read the baseline file"))?;
    review_gate::parse_baseline(&text)
        .map(Some)
        .map_err(|err| format!("column={role}: {}", err.message))
}

/// `--name value` flags and bare `--name` switches.
fn flags(
    args: Vec<String>,
    switches: &[&str],
) -> Option<std::collections::BTreeMap<String, String>> {
    let mut found = std::collections::BTreeMap::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let name = arg.strip_prefix("--")?.to_string();
        if switches.contains(&name.as_str()) {
            found.insert(name, String::new());
        } else {
            found.insert(name, iter.next()?);
        }
    }
    Some(found)
}

fn reimbursements_cmd(args: Vec<String>) -> ExitCode {
    let Some(entity) = flags(args, &[]).and_then(|f| f.get("entity").cloned()) else {
        eprintln!("{USAGE}");
        return ExitCode::from(1);
    };
    let books = Books::new(data_dir());
    match ya_app::reimburse::reimbursement_counts(&books, &entity) {
        Ok(counts) => {
            println!(
                "open_receivable={} open_payable={} completed={} candidates={} findings={}",
                counts.open_receivable,
                counts.open_payable,
                counts.completed,
                counts.candidates,
                counts.findings.len()
            );
            for (slug, from, to) in &counts.pairs {
                println!("pair={slug} due_from={from} due_to={to}");
            }
            for finding in &counts.findings {
                println!(
                    "finding={} instance={} counterpart={} writable={}",
                    finding.code, finding.instance, finding.counterpart, finding.writable
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("code={}", err.code);
            ExitCode::from(1)
        }
    }
}

fn inter_entity_cmd(args: Vec<String>) -> ExitCode {
    use ya_app::reimburse::PairChoice;
    let Some(f) = flags(args, &["create"]) else {
        eprintln!("{USAGE}");
        return ExitCode::from(1);
    };
    let (Some(entity), Some(counterpart)) = (f.get("entity"), f.get("counterpart")) else {
        eprintln!("{USAGE}");
        return ExitCode::from(1);
    };
    let choice = match (f.contains_key("create"), f.get("due-from"), f.get("due-to")) {
        (true, None, None) => PairChoice::Create,
        (false, Some(due_from), Some(due_to)) => PairChoice::Accounts { due_from, due_to },
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(1);
        }
    };
    let books = Books::new(data_dir());
    match ya_app::reimburse::set_inter_entity_accounts(&books, entity, counterpart, choice) {
        Ok(created) => {
            println!("saved created_accounts={created}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("code={}", err.code);
            ExitCode::from(1)
        }
    }
}

fn review_gate_cmd(args: Vec<String>) -> ExitCode {
    let Some(args) = gate_args(args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(1);
    };
    let Ok(text) = std::fs::read_to_string(args.key.as_ref().expect("key")) else {
        eprintln!("column=key: cannot read the key file");
        return ExitCode::from(1);
    };
    let key = match review_gate::parse_key(&text) {
        Ok(key) => key,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };
    let (reimport, next_month) = match (
        read_baseline(args.after_reimport.as_ref(), "after_reimport"),
        read_baseline(args.after_next_month.as_ref(), "after_next_month"),
    ) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(err), _) | (_, Err(err)) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };
    let books = Books::new(data_dir());
    let input = match review_gate::collect(&books, &key.month) {
        Ok(input) => input,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };
    let report = review_gate::evaluate(&key, &input, reimport.as_ref(), next_month.as_ref());
    if let Some(path) = &args.baseline_out {
        let baseline = review_gate::baseline_to_json(&review_gate::baseline(&key, &input));
        if std::fs::write(path, format!("{baseline:#}\n")).is_err() {
            eprintln!("column=baseline_out: cannot write the baseline file");
            return ExitCode::from(1);
        }
    }
    if args.json {
        println!("{:#}", review_gate::to_json(&report));
    } else {
        print!("{}", review_gate::render_text(&report));
    }
    ExitCode::from(report.exit_code())
}
