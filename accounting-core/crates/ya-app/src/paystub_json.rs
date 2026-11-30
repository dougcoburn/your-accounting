//! JSON shapes for paystubs in `ya mcp` results. Amounts appear here (tool
//! output to the owner's own agent) and nowhere in logs or stderr.

use serde_json::{json, Map, Value};

use crate::intake::Format;
use crate::paystubs::{PaystubFile, StoredStub, StubResult};
use crate::scan_detail::money;
use paystub_adapter::{CheckedStub, Finding, Section};

fn path_text(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

fn finding_json(finding: &Finding) -> Value {
    let mut value = serde_json::to_value(finding).unwrap_or_else(|_| json!({}));
    if let (Some(expected), Some(printed)) = (finding.expected_minor, finding.printed_minor) {
        value["expected"] = json!(money(expected));
        value["printed"] = json!(money(printed));
        value["difference"] = json!(money(printed - expected));
    }
    if finding.code == "unmapped_label" {
        value["next_step"] = json!(format!(
            "Ask the owner what this {} line is, then map_paystub_label it (section {}, the label as shown, and a role). Until then the stub is stored but not recipe-ready.",
            finding.section.unwrap_or("paystub"),
            finding.section.unwrap_or("deductions"),
        ));
    }
    value
}

fn stub_next_step(stub: &CheckedStub) -> &'static str {
    if !stub.issues.is_empty() {
        "The stub does not add up as printed. Show the owner the issues; it is stored as evidence either way, and the recipe will not use it until a corrected stub is imported."
    } else if !stub.recipe_ready() {
        "Map the unmapped labels with map_paystub_label; the stored stub is re-checked against the map every time it is read (list_paystubs), so no re-import is needed."
    } else {
        "Nothing to do: the stub adds up and every line has a recipe role. Posting through paycheck_gross_to_net (U28) is not built yet; the stub is kept as evidence."
    }
}

/// One stub: dates, totals, findings, deposit links and recipe input.
pub fn stub_json(result: &StubResult) -> Value {
    let stub = &result.checked;
    let printed = &stub.printed;
    let mut legs = Vec::new();
    let distribution = stub
        .lines
        .iter()
        .filter(|line| line.line.section == Section::Distribution);
    for (line, links) in distribution.zip(result.links.iter()) {
        let mut leg = json!({
            "label": line.line.base_label,
            "account_last4": line.line.account_last4,
            "amount_minor": line.line.current_minor,
            "amount": line.line.current_minor.map(money),
        });
        match links.as_slice() {
            [] => {
                leg["account"] = Value::Null;
                leg["link"] = json!("none");
            }
            [one] => {
                leg["account"] = json!({
                    "entity": one.entity,
                    "financial_account_id": one.financial_account_id,
                    "name": one.name,
                    "kind": one.kind,
                });
                leg["link"] = json!("one");
            }
            many => {
                leg["account"] = Value::Null;
                leg["link"] = json!("ambiguous");
                leg["candidates"] = json!(many
                    .iter()
                    .map(|a| json!({ "entity": a.entity, "financial_account_id": a.financial_account_id, "name": a.name }))
                    .collect::<Vec<_>>());
            }
        }
        legs.push(leg);
    }
    let mut value = json!({
        "page": printed.page,
        "status": result.status.as_str(),
        "pay_date": printed.pay_date,
        "period": { "start": printed.period_start, "end": printed.period_end },
        "voucher": printed.voucher,
        "gross_minor": printed.gross.current_minor,
        "gross": printed.gross.current_minor.map(money),
        "net_pay_minor": printed.net.current_minor,
        "net_pay": printed.net.current_minor.map(money),
        "recipe_ready": stub.recipe_ready(),
        "issues": stub.issues.iter().map(finding_json).collect::<Vec<_>>(),
        "warnings": stub.warnings.iter().map(finding_json).collect::<Vec<_>>(),
        "deposits": legs,
        "next_step": stub_next_step(stub),
    });
    match &stub.recipe_input {
        Some(input) => value["recipe_input"] = serde_json::to_value(input).unwrap_or(Value::Null),
        None => {
            value["lines"] = serde_json::to_value(&stub.lines).unwrap_or(Value::Null);
        }
    }
    value
}

/// A paystub file entry for the `files` list of a scan or import.
pub fn file_json(file: &PaystubFile) -> Value {
    let mut entry = json!({
        "file": path_text(&file.path),
        "format": Format::Pdf.as_str(),
        "document_kind": "paystub",
        "needs_account_mapping": false,
        "stubs": file.stubs.iter().map(stub_json).collect::<Vec<_>>(),
    });
    if !file.warnings.is_empty() {
        entry["warnings"] = json!(file.warnings.iter().map(finding_json).collect::<Vec<_>>());
    }
    if let Some((column, message)) = &file.error {
        entry["error"] = json!({
            "column": column,
            "message": message,
            "next_step": if column == "paystub_map" {
                "Fix the line named in <data>/local/paystub-labels.toml (or remove it), then scan again."
            } else {
                "The file looks like an earnings statement but a required field could not be read; check it is a text PDF saved from the payroll site."
            },
        });
    }
    entry
}

/// Mark statement files `document_kind: statement`, append paystub files to
/// a scan or import result, and count them in its summary (`paystub_<status>`, `paystub_issues`, `paystub_warnings`).
pub fn add_paystubs(value: &mut Value, files: &[PaystubFile]) {
    if let Some(list) = value.get_mut("files").and_then(Value::as_array_mut) {
        for entry in list.iter_mut() {
            if entry.get("document_kind").is_none() {
                entry["document_kind"] = json!("statement");
            }
        }
    }
    if files.is_empty() {
        return;
    }
    let mut totals = value
        .get("summary")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_else(Map::new);
    let mut bump = |key: &str| {
        let count = totals.get(key).and_then(Value::as_u64).unwrap_or(0) + 1;
        totals.insert(key.to_string(), json!(count));
    };
    let mut entries = Vec::new();
    for file in files {
        if file.error.is_some() {
            bump("paystub_file_error");
        }
        for stub in &file.stubs {
            bump(&format!("paystub_{}", stub.status.as_str()));
            if !stub.checked.issues.is_empty() {
                bump("paystub_issues");
            }
            if !stub.checked.warnings.is_empty() {
                bump("paystub_warnings");
            }
        }
        entries.push(file_json(file));
    }
    if let Some(list) = value.get_mut("files").and_then(Value::as_array_mut) {
        list.extend(entries);
    } else {
        value["files"] = Value::Array(entries);
    }
    value["summary"] = Value::Object(totals);
}

/// `list_paystubs`: stored stubs re-checked against the current map.
pub fn stored_json(stored: &[(StoredStub, StubResult)]) -> Value {
    let stubs: Vec<Value> = stored
        .iter()
        .map(|(row, result)| {
            let mut value = stub_json(result);
            if let Some(object) = value.as_object_mut() {
                object.remove("page");
                object.remove("status");
            }
            value["evidence_id"] = json!(row.id);
            value["revision"] = json!(row.revision);
            value["recorded_at"] = json!(row.recorded_at);
            value
        })
        .collect();
    let ready = stored
        .iter()
        .filter(|(_, r)| r.checked.recipe_ready())
        .count();
    json!({
        "paystubs": stubs,
        "summary": {
            "stored": stored.len(),
            "recipe_ready": ready,
            "not_ready": stored.len() - ready,
        },
        "posting": "evidence_only",
        "posting_note": "paycheck_gross_to_net (U28) is not built; stubs are kept as evidence and are not posted to any entity's books.",
    })
}
