//! Local statement import. Prints file indexes and account keys, never statement text.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use statement_adapter::{import_statement_paths, load_config, open_local};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("init") => init(),
        Some("import-statements") => import(args.map(PathBuf::from).collect()),
        _ => {
            eprintln!("usage: ya init | ya import-statements <pdf-or-json-or-dir>...");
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
    match open_local(&dir) {
        Ok(_) => {
            println!("database ready");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(1)
        }
    }
}

fn import(paths: Vec<PathBuf>) -> ExitCode {
    if paths.is_empty() {
        eprintln!("usage: ya import-statements <pdf-or-json-or-dir>...");
        return ExitCode::from(1);
    }
    let dir = data_dir();
    let config_path = dir.join("accounts.toml");
    if !config_path.is_file() {
        eprintln!("column=config");
        eprintln!(
            "copy fixtures/statements/accounts.example.toml into the data directory as accounts.toml"
        );
        return ExitCode::from(1);
    }
    let config = match load_config(&config_path) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };
    let mut kernel = match open_local(&dir) {
        Ok(kernel) => kernel,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    };
    match import_statement_paths(&mut kernel, &config, &dir, &paths, None) {
        Ok(outcome) => {
            for err in &outcome.errors {
                eprintln!("{err}");
            }
            println!("imported={}", outcome.imported);
            if outcome.errors.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(1)
        }
    }
}
