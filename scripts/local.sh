#!/usr/bin/env bash
# Build ya and create the local data directory. Does not install the extractor.
# bankstmt requires Python 3.12 and pins pdfplumber==0.11.10, pdfminer.six==20260107, jsonschema==4.25.1.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo is not on PATH. Install the Rust toolchain, then run this again." >&2
  exit 1
fi

if ! command -v uv >/dev/null 2>&1; then
  echo "uv is not on PATH. Install uv so Python 3.12 is available for bankstmt." >&2
  exit 1
fi

mkdir -p local-data/inbox local-data/extracted local-data/db local-data/evidence

if [[ ! -f local-data/accounts.toml ]]; then
  cp fixtures/statements/accounts.example.toml local-data/accounts.toml
  echo "Wrote local-data/accounts.toml from the synthetic example. Edit the account ids before importing."
fi

cargo build --manifest-path accounting-core/Cargo.toml -p statement-adapter --bin ya
./accounting-core/target/debug/ya init
echo "Next: edit local-data/accounts.toml, then ya import-statements <pdf-or-json-or-dir>..."
