//! `ya mcp` end to end over stdio: spawn the binary, speak JSON-RPC, and
//! scan, create, map, import and dedupe against a temporary data directory.
//! Synthetic fixtures only (fixtures/statements). No real data.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("ya-mcp-{name}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("tmp");
        Self(dir.canonicalize().expect("canonical tmp"))
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/statements")
}

fn copy_fixture(name: &str, dest: &Path) {
    fs::copy(fixtures().join(name), dest).expect("copy fixture");
}

/// Descriptions and amounts in a fixture: none may appear in any output.
fn secrets(names: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for name in names {
        let doc: Value =
            serde_json::from_slice(&fs::read(fixtures().join(name)).expect("fixture")).unwrap();
        for account in doc["accounts"].as_array().unwrap() {
            for txn in account["transactions"].as_array().unwrap() {
                out.push(txn["description"].as_str().unwrap().to_string());
                out.push(txn["amount"].as_str().unwrap().to_string());
            }
        }
    }
    out
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    transcript: String,
}

impl Mcp {
    fn spawn(data: &Path, roots: &[&Path], extra_env: &[(&str, &Path)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ya"));
        command
            .arg("mcp")
            .env("YA_DATA_DIR", data)
            .env_remove("YA_IMPORT_ROOTS")
            .env("BANKSTMT_CMD", fixtures().join("fake-bankstmt"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for root in roots {
            command.arg("--root").arg(root);
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn ya mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
            next_id: 0,
            transcript: String::new(),
        }
    }

    fn send(&mut self, message: &Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).unwrap();
        self.stdin.flush().unwrap();
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read");
        assert!(line.ends_with('\n'), "a reply is one line");
        self.transcript.push_str(&line);
        let reply: Value = serde_json::from_str(&line).expect("stdout is JSON-RPC only");
        assert_eq!(reply["jsonrpc"], "2.0");
        reply
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let reply = self.read();
        assert_eq!(reply["id"], id);
        reply
    }

    /// A tool call that must succeed; returns `structuredContent`.
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        let result = &reply["result"];
        assert_eq!(result["isError"], false, "{name} failed: {reply}");
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap(),
            result["structuredContent"]
        );
        result["structuredContent"].clone()
    }

    /// A tool call that must fail as a tool error; returns its error code.
    fn call_err(&mut self, name: &str, arguments: Value) -> String {
        let reply = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_eq!(
            reply["result"]["isError"], true,
            "{name} should fail: {reply}"
        );
        reply["result"]["structuredContent"]["error"]["code"]
            .as_str()
            .unwrap()
            .to_string()
    }

    /// Close stdin, wait, and return (exit ok, everything on stderr).
    fn finish(mut self) -> (bool, String, String) {
        drop(self.stdin);
        let mut rest = String::new();
        self.stdout.read_to_string(&mut rest).unwrap();
        self.transcript.push_str(&rest);
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        let status = self.child.wait().unwrap();
        assert!(rest.is_empty(), "no unsolicited stdout: {rest}");
        (status.success(), self.transcript, stderr)
    }
}

fn sections(scan: &Value) -> Vec<Value> {
    scan["files"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|file| file["sections"].as_array().unwrap().clone())
        .collect()
}

fn statuses(scan: &Value) -> Vec<String> {
    sections(scan)
        .iter()
        .map(|section| section["status"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn stdio_end_to_end_scan_create_import_dedupe() {
    let tmp = Tmp::new("e2e");
    let data = tmp.path().join("data");
    let root = tmp.path().join("statements");
    let outside = tmp.path().join("outside");
    let stub_dir = tmp.path().join("stub");
    for dir in [&data, &root.join("2026-10"), &outside, &stub_dir] {
        fs::create_dir_all(dir).unwrap();
    }
    copy_fixture("multi-account.json", &root.join("2026-10/combined.json"));
    copy_fixture("september.json", &root.join("checking-september.json"));
    copy_fixture("october.json", &outside.join("october.json"));
    // A PDF goes through the synthetic extractor stub; its output lives
    // outside the root so the scan does not also find it as JSON.
    copy_fixture("card-september.json", &stub_dir.join("card.json"));
    fs::write(root.join("card-september.pdf"), b"%PDF-1.4 synthetic\n").unwrap();
    fs::write(root.join("export.qfx"), b"synthetic").unwrap();
    fs::write(root.join("notes.txt"), b"synthetic").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();

    let stub_json = stub_dir.join("card.json");
    let mut mcp = Mcp::spawn(&data, &[&root], &[("BANKSTMT_STUB_JSON", &stub_json)]);

    // Handshake.
    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test-harness", "version": "0" },
        }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "ya");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("Never guess ownership"));
    mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    assert_eq!(mcp.request("ping", json!({}))["result"], json!({}));

    let listed = mcp.request("tools/list", json!({}));
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "list_entities",
            "create_entity",
            "list_accounts",
            "scan_statements",
            "create_account",
            "map_account",
            "import_statements"
        ]
    );
    for tool in listed["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object");
    }
    let prompts = mcp.request("prompts/list", json!({}));
    assert_eq!(
        prompts["result"]["prompts"][0]["name"],
        "import_statements_workflow"
    );
    let prompt = mcp.request(
        "prompts/get",
        json!({ "name": "import_statements_workflow", "arguments": { "folder": "the folder" } }),
    );
    assert!(prompt["result"]["messages"][0]["content"]["text"]
        .as_str()
        .unwrap()
        .contains("Which entity owns it"));

    // Zero-entity boot.
    let entities = mcp.call("list_entities", json!({}));
    assert_eq!(entities["entities"], json!([]));

    // Scan before anything is mapped: read-only, nothing written.
    let scan = mcp.call(
        "scan_statements",
        json!({ "path": root.to_str().unwrap(), "recursive": true }),
    );
    assert!(
        !data.join("accounts.toml").exists(),
        "scan writes no config"
    );
    assert_eq!(scan["ignored_files"], 1);
    let files: Vec<(&str, &str)> = scan["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["file"].as_str().unwrap(),
                file["format"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        files.len(),
        4,
        "the symlink out of the root is not followed: {files:?}"
    );
    assert!(files
        .iter()
        .all(|(file, _)| file.starts_with(root.to_str().unwrap())));
    assert!(files.contains(&(root.join("export.qfx").to_str().unwrap(), "unsupported")));
    assert!(files.contains(&(root.join("card-september.pdf").to_str().unwrap(), "pdf")));
    assert_eq!(statuses(&scan), ["unmapped"; 4]);
    let all = sections(&scan);
    let checking = all
        .iter()
        .find(|s| {
            s["section"]["file"]
                .as_str()
                .unwrap()
                .ends_with("combined.json")
                && s["statement_kind"] == "deposit"
        })
        .unwrap()
        .clone();
    let card = all
        .iter()
        .find(|s| {
            s["section"]["file"]
                .as_str()
                .unwrap()
                .ends_with("combined.json")
                && s["statement_kind"] == "card"
        })
        .unwrap()
        .clone();
    assert_eq!(checking["last4"], "1234");
    assert_eq!(checking["suggested_kind"], "checking");
    assert_eq!(
        checking["period"],
        json!({ "start": "2026-10-01", "end": "2026-10-31" })
    );
    assert_eq!(card["suggested_kind"], "credit_card");

    // Two entities; one statement routes its sections to both.
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    mcp.call("create_entity", json!({ "name": "Example Rental LLC" }));
    assert_eq!(
        mcp.call_err("create_entity", json!({ "name": "example household" })),
        "duplicate"
    );
    let created = mcp.call(
        "create_account",
        json!({
            "entity": "example-household",
            "name": "Example Checking 1234",
            "kind": "checking",
            "institution": "Example Bank",
            "section": checking["section"],
        }),
    );
    assert_eq!(created["mapped"], true);
    assert_eq!(
        created["account"]["last4"], "1234",
        "last 4 defaults from the section"
    );
    assert_eq!(created["account"]["ledger_accounts"][0]["kind"], "cash");
    let card_account = mcp.call(
        "create_account",
        json!({
            "entity": "example-rental-llc",
            "name": "Example Card 5588",
            "kind": "credit_card",
        }),
    );
    let card_id = card_account["account"]["financial_account_id"].clone();
    assert_eq!(card_account["mapped"], false);
    mcp.call(
        "map_account",
        json!({ "entity": "example-rental-llc", "financial_account_id": card_id, "section": card["section"] }),
    );
    // Mapping a mapped section again is refused and writes nothing.
    assert_eq!(
        mcp.call_err(
            "map_account",
            json!({ "entity": "example-household", "financial_account_id": created["account"]["financial_account_id"], "section": card["section"] }),
        ),
        "duplicate"
    );
    assert_eq!(
        mcp.call_err(
            "create_account",
            json!({ "entity": "example-household", "name": "Dup", "kind": "checking", "section": checking["section"] }),
        ),
        "duplicate"
    );
    assert_eq!(
        mcp.call_err(
            "create_account",
            json!({ "entity": "example-household", "name": "HSA", "kind": "hsa", "tracking_mode": "black_box" }),
        ),
        "tracking_mode"
    );
    assert_eq!(
        mcp.call_err(
            "create_account",
            json!({ "entity": "nobody", "name": "X", "kind": "checking" }),
        ),
        "entity"
    );
    let accounts = mcp.call("list_accounts", json!({}));
    assert_eq!(accounts["accounts"].as_array().unwrap().len(), 2);
    let household = mcp.call("list_accounts", json!({ "entity": "example-household" }));
    let mapped: Vec<&Value> = household["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|account| !account["mappings"].as_array().unwrap().is_empty())
        .collect();
    assert_eq!(mapped.len(), 1);
    assert_eq!(mapped[0]["mappings"][0]["key"], "1234");

    // Scan again: mapped sections preview what an import would do.
    let scan = mcp.call(
        "scan_statements",
        json!({ "path": root.to_str().unwrap(), "recursive": true }),
    );
    let all = sections(&scan);
    let ready: Vec<&Value> = all.iter().filter(|s| s["status"] == "ready").collect();
    assert_eq!(ready.len(), 4, "{scan}");
    let checking_oct = ready
        .iter()
        .find(|s| s["statement_kind"] == "deposit" && s["period"]["start"] == "2026-10-01")
        .unwrap();
    assert_eq!(checking_oct["mapped_to"]["entity"], "example-household");
    assert_eq!(checking_oct["would_import"]["new"], 2);
    let card_sep = all
        .iter()
        .find(|s| s["section"]["file"].as_str().unwrap().ends_with(".pdf"))
        .unwrap();
    assert_eq!(
        card_sep["status"], "ready",
        "the PDF card statement maps to the card account"
    );
    assert_eq!(card_sep["mapped_to"]["entity"], "example-rental-llc");

    // Dry run writes nothing.
    let dry = mcp.call(
        "import_statements",
        json!({ "path": root.to_str().unwrap(), "recursive": true, "dry_run": true }),
    );
    assert_eq!(dry["dry_run"], true);
    assert_eq!(statuses(&dry), statuses(&scan));

    // Import: each section lands in its owning entity.
    let imported = mcp.call(
        "import_statements",
        json!({ "path": root.to_str().unwrap(), "recursive": true }),
    );
    assert_eq!(imported["dry_run"], false);
    let done = sections(&imported);
    assert_eq!(done.len(), 4);
    assert!(done.iter().all(|s| s["status"] == "imported"), "{imported}");
    let entity_of = |kind: &str| -> Vec<String> {
        done.iter()
            .filter(|s| s["statement_kind"] == kind)
            .map(|s| s["entity"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(entity_of("deposit"), ["example-household"; 2]);
    assert_eq!(entity_of("card"), ["example-rental-llc"; 2]);
    assert_eq!(
        imported["summary"]["file_error"], 1,
        "the QFX file is reported, not imported"
    );

    // Dedupe: the same import again is a no-op, and scan says so.
    let again = mcp.call(
        "import_statements",
        json!({ "paths": [root.to_str().unwrap()], "recursive": true }),
    );
    assert_eq!(statuses(&again), ["skipped_already_imported"; 4]);
    let scan = mcp.call(
        "scan_statements",
        json!({ "path": root.to_str().unwrap(), "recursive": true }),
    );
    assert_eq!(statuses(&scan), ["already_imported"; 4]);
    for section in sections(&scan) {
        assert_eq!(section["would_import"]["new"], 0);
        assert_eq!(section["would_import"]["closing_already_recorded"], true);
    }

    // Paths outside the root are refused, however they are spelled.
    let outside_file = outside.join("october.json");
    let dotdot = root.join("..").join("outside").join("october.json");
    let via_link = root.join("escape").join("october.json");
    for path in [&outside, &outside_file, &dotdot, &via_link] {
        let path = path.to_str().unwrap();
        assert_eq!(
            mcp.call_err("scan_statements", json!({ "path": path })),
            "outside_root"
        );
        assert_eq!(
            mcp.call_err("import_statements", json!({ "path": path })),
            "outside_root"
        );
        assert_eq!(
            mcp.call_err(
                "create_account",
                json!({ "entity": "example-household", "name": "X", "kind": "checking", "section": { "file": path, "index": 0 } }),
            ),
            "outside_root"
        );
    }
    assert_eq!(
        mcp.call_err("scan_statements", json!({ "path": "/" })),
        "outside_root"
    );
    // A refused create made no account.
    assert_eq!(
        mcp.call("list_accounts", json!({}))["accounts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Protocol errors.
    let unknown = mcp.request(
        "tools/call",
        json!({ "name": "drop_tables", "arguments": {} }),
    );
    assert_eq!(unknown["error"]["code"], -32602);
    let missing = mcp.request("no/such/method", json!({}));
    assert_eq!(missing["error"]["code"], -32601);
    mcp.stdin.write_all(b"{not json\n").unwrap();
    mcp.stdin.flush().unwrap();
    assert_eq!(mcp.read()["error"]["code"], -32700);

    let (ok, transcript, stderr) = mcp.finish();
    assert!(ok, "exits 0 when stdin closes");
    assert_eq!(stderr.lines().count(), 1, "one startup line only: {stderr}");
    assert!(stderr.starts_with("ya mcp: ready"));
    for secret in secrets(&[
        "multi-account.json",
        "september.json",
        "card-september.json",
    ]) {
        assert!(
            !transcript.contains(&secret),
            "output leaked statement text or an amount"
        );
        assert!(!stderr.contains(&secret));
    }
}

#[test]
fn refuses_to_start_without_a_root() {
    let tmp = Tmp::new("noroot");
    let output = Command::new(env!("CARGO_BIN_EXE_ya"))
        .arg("mcp")
        .env("YA_DATA_DIR", tmp.path().join("data"))
        .env_remove("YA_IMPORT_ROOTS")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("column=root"));

    let output = Command::new(env!("CARGO_BIN_EXE_ya"))
        .args(["mcp", "--root"])
        .arg(tmp.path().join("missing"))
        .env("YA_DATA_DIR", tmp.path().join("data"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[test]
fn roots_from_env_and_version_fallback() {
    let tmp = Tmp::new("envroot");
    let root = tmp.path().join("statements");
    fs::create_dir_all(&root).unwrap();
    copy_fixture("october.json", &root.join("october.json"));
    let mut mcp = {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ya"));
        command
            .arg("mcp")
            .env("YA_DATA_DIR", tmp.path().join("data"))
            .env("YA_IMPORT_ROOTS", &root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Mcp {
            child,
            stdin,
            stdout,
            next_id: 0,
            transcript: String::new(),
        }
    };
    let init = mcp.request("initialize", json!({ "protocolVersion": "1999-01-01" }));
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    let scan = mcp.call("scan_statements", json!({ "path": root.to_str().unwrap() }));
    assert_eq!(statuses(&scan), ["unmapped"]);
    let (ok, _, _) = mcp.finish();
    assert!(ok);
}
