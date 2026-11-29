#!/usr/bin/env bash
# Build ya, install the vendored extractor (tools/bankstmt) with uv, and create
# the local data directory. Safe to run again after every pull.
# bankstmt requires Python 3.12 and pins pdfplumber==0.11.10, pdfminer.six==20260107, jsonschema==4.25.1.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo is not on PATH. Install the Rust toolchain, then run this again." >&2
  exit 1
fi

if ! command -v uv >/dev/null 2>&1; then
  echo "uv is not on PATH. Install uv (https://docs.astral.sh/uv/, e.g. brew install uv), then run this again." >&2
  echo "bankstmt is installed from ./tools/bankstmt with uv and needs Python 3.12." >&2
  exit 1
fi

# --reinstall picks up a re-copied tools/bankstmt; it is a no-op otherwise.
uv tool install --quiet --reinstall --python 3.12 ./tools/bankstmt
if ! command -v bankstmt >/dev/null 2>&1; then
  echo "bankstmt was installed but is not on PATH. Run: uv tool update-shell, then open a new terminal." >&2
  echo "Until then ya falls back to: uv run --project tools/bankstmt bankstmt" >&2
fi

mkdir -p local-data/inbox local-data/extracted local-data/db local-data/evidence

if [[ ! -f local-data/accounts.toml ]]; then
  cp fixtures/statements/accounts.example.toml local-data/accounts.toml
  echo "Wrote local-data/accounts.toml from the synthetic example. Edit the account ids before importing."
fi

cargo build --manifest-path accounting-core/Cargo.toml -p statement-adapter --bin ya
./accounting-core/target/debug/ya init
echo "Next: edit local-data/accounts.toml, then ya import-statements <pdf-or-json-or-dir>..."
