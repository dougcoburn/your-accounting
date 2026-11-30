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

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use statement_adapter::load_config;
use ya_app::accounts::display_key;
use ya_app::http::{bind, serve};
use ya_app::intake::Roots;
use ya_app::mcp::Server;
use ya_app::registry::Registry;
use ya_app::routing::{import_routed, SectionStatus};
use ya_app::web::App;

const USAGE: &str = "usage: ya init | ya serve [--port N] | ya mcp [--root <dir>]... | ya import-statements [--entity <slug>] <pdf-or-json-or-dir>...";
const DEFAULT_PORT: u16 = 5170;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("init") => init(),
        Some("serve") => serve_cmd(args.collect()),
        Some("mcp") => mcp_cmd(args.collect()),
        Some("import-statements") => import(args.collect()),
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
