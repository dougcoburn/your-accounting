"""Gate: every published JSON Schema (1.0.0, 1.1.0) is a valid draft 2020-12 schema.

Skips only while the file is missing AND no m1* git tag exists (spec: must
fail, not skip, once M1 is tagged).
"""

import json
import subprocess
from pathlib import Path

import pytest
from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]
VERSIONS = ("1.0.0", "1.1.0")


def _m1_tagged() -> bool:
    out = subprocess.run(
        ["git", "tag", "--list", "m1*"], cwd=ROOT, capture_output=True, text=True, check=False
    )
    return out.returncode == 0 and bool(out.stdout.strip())


@pytest.mark.parametrize("version", VERSIONS)
def test_schema_is_valid_draft_2020_12(version: str) -> None:
    path = ROOT / "schema" / f"bank-statement-{version}.schema.json"
    if not path.exists():
        if version != "1.0.0" or _m1_tagged():
            pytest.fail(f"schema/{path.name} is missing")
        pytest.skip(f"schema/{path.name} not committed yet (Full-stack, M1)")
    schema = json.loads(path.read_text(encoding="utf-8"))
    assert schema.get("$schema") == "https://json-schema.org/draft/2020-12/schema"
    Draft202012Validator.check_schema(schema)
    assert schema["properties"]["schema_version"] == {"const": version}
    assert version in schema["$id"] and schema["title"].endswith(version)


def test_force_included_in_wheel() -> None:
    text = (ROOT / "pyproject.toml").read_text("utf-8")
    for version in VERSIONS:
        assert f'"schema/bank-statement-{version}.schema.json"' in text
