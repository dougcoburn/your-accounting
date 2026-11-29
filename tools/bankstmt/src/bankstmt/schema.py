"""Load and apply the published JSON Schemas (``schema/bank-statement-<v>.schema.json``).

The source of truth lives at the repo root per docs/spec.md; the wheel carries
copies at ``bankstmt/schemas/`` (hatch force-include), used when not run from a checkout.
Documents are validated against the schema named by their own ``schema_version``.
"""

from __future__ import annotations

import json
from importlib.resources import files
from pathlib import Path
from typing import Any

from jsonschema import Draft202012Validator

SCHEMA_VERSIONS = ("1.0.0", "1.1.0")
SCHEMA_FILE = "bank-statement-1.0.0.schema.json"  # 1.0.0, kept for callers
REPO_DIR = Path(__file__).resolve().parents[2] / "schema"
REPO_SCHEMA = REPO_DIR / SCHEMA_FILE


def schema_file(version: str) -> str:
    return f"bank-statement-{version}.schema.json"


def load_schema(version: str = "1.0.0") -> dict[str, Any]:
    if version not in SCHEMA_VERSIONS:
        raise ValueError("unknown schema_version")
    repo = REPO_DIR / schema_file(version)
    if repo.is_file():
        text = repo.read_text("utf-8")
    else:  # installed wheel
        text = files("bankstmt").joinpath("schemas", schema_file(version)).read_text("utf-8")
    data: dict[str, Any] = json.loads(text)
    return data


def schema_errors(doc: Any, schema: dict[str, Any] | None = None) -> list[str]:
    """JSON-pointer paths of schema violations (no values, so no statement data).

    Without an explicit ``schema`` the document's ``schema_version`` picks it; an
    unknown or missing version is itself the error.
    """
    if schema is None:
        version = doc.get("schema_version") if isinstance(doc, dict) else None
        if version not in SCHEMA_VERSIONS:
            return ["/schema_version (unknown version)"]
        schema = load_schema(str(version))
    validator = Draft202012Validator(schema)
    errors = sorted(validator.iter_errors(doc), key=lambda e: list(map(str, e.absolute_path)))
    return ["/" + "/".join(map(str, e.absolute_path)) + f" ({e.validator})" for e in errors]
