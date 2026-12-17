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
            .env(
                "YA_PDFTOTEXT",
                fixtures().join("../paystubs/fake-pdftotext"),
            )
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
        .contains("do not ask about ownership separately"));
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
            "import_statements",
            "move_account",
            "resolve_account_issue",
            "map_heading",
            "ignore_heading",
            "list_paystubs",
            "map_paystub_label",
            "import_monarch_hints",
            "import_mortgage_statement",
            "import_amazon_orders",
            "worklist_counts",
            "list_reimbursements",
            "set_inter_entity_accounts",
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
        .contains("one question per account"));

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
    assert_eq!(checking["suggested_institution"], "Example Bank");
    assert_eq!(checking["pass_through"], false);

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
            "section": checking["section"],
        }),
    );
    assert_eq!(created["mapped"], true);
    assert_eq!(
        created["account"]["last4"], "1234",
        "last 4 defaults from the section"
    );
    assert_eq!(
        created["account"]["institution"], "Example Bank",
        "institution defaults from the bank slug"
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
            json!({ "entity": "example-household", "name": "Brokerage", "kind": "brokerage", "tracking_mode": "black_box" }),
        ),
        "tracking_mode",
        "brokerage is always transparent"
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

    // Move the checking account to the other entity: its imported data and
    // mapping go with it, so a re-scan finds it already imported there.
    let checking_id = created["account"]["financial_account_id"].clone();
    let moved = mcp.call(
        "move_account",
        json!({ "entity": "example-household", "financial_account_id": checking_id, "target_entity": "example-rental-llc" }),
    );
    assert_eq!(moved["moved"]["to"], "example-rental-llc");
    assert_eq!(moved["moved"]["mappings_repointed"], 1);
    assert_eq!(moved["moved"]["rows"]["statements"], 2);
    let scan = mcp.call(
        "scan_statements",
        json!({ "path": root.to_str().unwrap(), "recursive": true }),
    );
    assert_eq!(statuses(&scan), ["already_imported"; 4]);
    assert!(sections(&scan)
        .iter()
        .all(|s| s["mapped_to"]["entity"] == "example-rental-llc"));
    assert_eq!(
        mcp.call_err(
            "move_account",
            json!({ "entity": "example-household", "financial_account_id": checking_id, "target_entity": "example-rental-llc" }),
        ),
        "move"
    );
    // Black box is for cash.
    let cash = mcp.call(
        "create_account",
        json!({ "entity": "example-household", "name": "Petty cash", "kind": "cash", "tracking_mode": "black_box" }),
    );
    assert_eq!(cash["account"]["tracking_mode"], "black_box");
    assert_eq!(cash["account"]["ledger_accounts"], json!([]));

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
            "output leaked statement text or an amount: {secret}"
        );
        assert!(!stderr.contains(&secret));
    }
}

#[test]
fn starts_without_a_root_and_explains_how_to_add_one() {
    let tmp = Tmp::new("noroot");
    let data = tmp.path().join("data");
    let somewhere = tmp.path().join("statements");
    fs::create_dir_all(&somewhere).unwrap();
    let mut mcp = Mcp::spawn(&data, &[], &[]);
    let init = mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    assert_eq!(init["result"]["serverInfo"]["name"], "ya");
    // Entity and account tools work.
    assert_eq!(mcp.call("list_entities", json!({}))["import_roots"], 0);
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    let account = mcp.call(
        "create_account",
        json!({ "entity": "example-household", "name": "Example Savings", "kind": "savings" }),
    );
    assert_eq!(account["account"]["kind"], "savings");
    assert_eq!(
        mcp.call("list_accounts", json!({}))["accounts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Statement tools explain how to add a root.
    for tool in ["scan_statements", "import_statements"] {
        let reply = mcp.request(
            "tools/call",
            json!({ "name": tool, "arguments": { "path": somewhere.to_str().unwrap() } }),
        );
        let error = &reply["result"]["structuredContent"]["error"];
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(error["code"], "no_root");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("--root") && message.contains("YA_IMPORT_ROOTS"));
    }
    let (ok, _, stderr) = mcp.finish();
    assert!(ok);
    assert!(stderr.contains("roots=0 missing=0"));
}

#[test]
fn missing_root_starts_and_reports_bad_root() {
    let tmp = Tmp::new("badroot");
    let data = tmp.path().join("data");
    let missing = tmp.path().join("not-mounted");
    let elsewhere = tmp.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let mut mcp = Mcp::spawn(&data, &[&missing], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    // Entity and account tools work.
    let entities = mcp.call("list_entities", json!({}));
    assert_eq!(entities["import_roots"], 0);
    assert_eq!(entities["missing_import_roots"][0]["code"], "bad_root");
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    mcp.call(
        "create_account",
        json!({ "entity": "example-household", "name": "Example Savings", "kind": "savings" }),
    );
    // Statement tools name the missing root and how to fix it.
    for tool in ["scan_statements", "import_statements"] {
        for path in [&missing, &elsewhere] {
            let reply = mcp.request(
                "tools/call",
                json!({ "name": tool, "arguments": { "path": path.to_str().unwrap() } }),
            );
            assert_eq!(reply["result"]["isError"], true);
            let error = &reply["result"]["structuredContent"]["error"];
            assert_eq!(error["code"], "bad_root", "{tool} {reply}");
            let message = error["message"].as_str().unwrap();
            assert!(message.contains(missing.to_str().unwrap()));
            assert!(message.contains("--root") && message.contains("YA_IMPORT_ROOTS"));
        }
    }
    // The folder appears (a drive is mounted): no restart needed.
    fs::create_dir_all(&missing).unwrap();
    copy_fixture("october.json", &missing.join("october.json"));
    let scan = mcp.call(
        "scan_statements",
        json!({ "path": missing.to_str().unwrap() }),
    );
    assert_eq!(statuses(&scan), ["unmapped"]);
    assert!(scan.get("root_warnings").is_none());
    let (ok, _, stderr) = mcp.finish();
    assert!(ok, "starts with a root that does not exist");
    assert!(stderr.contains("roots=0 missing=1"));
}

#[test]
fn mixed_roots_use_the_valid_ones_and_warn() {
    let tmp = Tmp::new("mixedroot");
    let data = tmp.path().join("data");
    let good = tmp.path().join("statements");
    let missing = tmp.path().join("not-mounted");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&good).unwrap();
    fs::create_dir_all(&outside).unwrap();
    copy_fixture("october.json", &good.join("october.json"));
    copy_fixture("september.json", &outside.join("september.json"));
    let mut mcp = Mcp::spawn(&data, &[&good, &missing], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    // Paths inside the existing root work, with a warning for the other.
    let scan = mcp.call("scan_statements", json!({ "path": good.to_str().unwrap() }));
    assert_eq!(statuses(&scan), ["unmapped"]);
    assert_eq!(scan["root_warnings"][0]["code"], "bad_root");
    assert_eq!(scan["root_warnings"][0]["root"], missing.to_str().unwrap());
    let imported = mcp.call(
        "import_statements",
        json!({ "path": good.to_str().unwrap() }),
    );
    assert_eq!(imported["root_warnings"][0]["code"], "bad_root");
    // Under the missing root, or outside every existing root: bad_root,
    // since the path may belong to the root that is missing.
    let under_missing = missing.join("october.json");
    for path in [&under_missing, &outside] {
        assert_eq!(
            mcp.call_err("scan_statements", json!({ "path": path.to_str().unwrap() })),
            "bad_root"
        );
    }
    let (ok, _, stderr) = mcp.finish();
    assert!(ok);
    assert!(stderr.contains("roots=1 missing=1"));
}

#[test]
fn pass_through_sections_are_not_accounts() {
    let tmp = Tmp::new("passthrough");
    let data = tmp.path().join("data");
    let root = tmp.path().join("courier");
    let other_root = tmp.path().join("bank");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&other_root).unwrap();
    copy_fixture("passthrough.json", &root.join("courier-september.json"));
    copy_fixture("september.json", &other_root.join("september.json"));
    let mut mcp = Mcp::spawn(&data, &[&root, &other_root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    let scan = mcp.call("scan_statements", json!({ "path": root.to_str().unwrap() }));
    let section = sections(&scan)[0].clone();
    assert_eq!(section["status"], "pass_through");
    assert_eq!(section["pass_through"], true);
    assert_eq!(
        mcp.call_err(
            "create_account",
            json!({ "entity": "example-household", "name": "Courier", "kind": "checking", "section": section["section"] }),
        ),
        "pass_through"
    );
    assert_eq!(
        mcp.call("list_accounts", json!({}))["accounts"],
        json!([]),
        "a refused pass-through creates no account"
    );
    let imported = mcp.call(
        "import_statements",
        json!({ "path": root.to_str().unwrap() }),
    );
    assert_eq!(statuses(&imported), ["pass_through"]);
    // The second root is usable too.
    let scan = mcp.call(
        "scan_statements",
        json!({ "path": other_root.to_str().unwrap() }),
    );
    assert_eq!(statuses(&scan), ["unmapped"]);
    let (ok, _, _) = mcp.finish();
    assert!(ok);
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
            .env(
                "YA_IMPORT_ROOTS",
                std::env::join_paths([root.clone(), tmp.path().join("missing")]).unwrap(),
            )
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
    // A YA_IMPORT_ROOTS entry that does not exist is reported, not fatal.
    assert_eq!(scan["root_warnings"][0]["code"], "bad_root");
    let (ok, _, _) = mcp.finish();
    assert!(ok);
}

/// Find the one section whose file name ends with `suffix`.
fn section_in(scan: &Value, suffix: &str) -> Value {
    sections(scan)
        .into_iter()
        .find(|s| s["section"]["file"].as_str().unwrap().ends_with(suffix))
        .unwrap_or_else(|| panic!("no section in {suffix}: {scan}"))
}

fn file_error(scan: &Value, suffix: &str) -> Value {
    scan["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["file"].as_str().unwrap().ends_with(suffix))
        .unwrap_or_else(|| panic!("no file {suffix}: {scan}"))["error"]
        .clone()
}

/// A November statement that continues October (opening 1160.00), with its
/// own transaction ids. October itself is not in it.
fn november_after_october() -> String {
    fs::read_to_string(fixtures().join("october.json"))
        .unwrap()
        .replace("2026-10-31", "2026-11-30")
        .replace("2026-10-", "2026-11-")
        .replace("2026-09-", "2026-11-")
        .replace("55d5e10b", "75d5e10b")
        .replace("cad99505", "ead99505")
        .replace("1160.00", "1220.00")
        .replace("1100.00", "1160.00")
}

/// Create the household, a checking account from september.json, and
/// import September from `first`.
fn september_imported(mcp: &mut Mcp, first: &Path) {
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    let scan = mcp.call(
        "scan_statements",
        json!({ "path": first.to_str().unwrap() }),
    );
    mcp.call(
        "create_account",
        json!({
            "entity": "example-household",
            "name": "Example Checking 1234",
            "kind": "checking",
            "section": sections(&scan)[0]["section"],
        }),
    );
    let imported = mcp.call(
        "import_statements",
        json!({ "path": first.to_str().unwrap() }),
    );
    assert_eq!(statuses(&imported), ["imported"]);
}

fn open_issues(mcp: &mut Mcp) -> Vec<Value> {
    let accounts = mcp.call("list_accounts", json!({ "entity": "example-household" }));
    accounts["accounts"][0]["open_issues"]
        .as_array()
        .unwrap()
        .clone()
}

fn account_listing(mcp: &mut Mcp) -> Value {
    let accounts = mcp.call("list_accounts", json!({ "entity": "example-household" }));
    accounts["accounts"][0].clone()
}

#[test]
fn an_out_of_order_import_shows_a_coverage_gap_and_fills_it() {
    let tmp = Tmp::new("gap");
    let data = tmp.path().join("data");
    let first = tmp.path().join("first");
    let later = tmp.path().join("later");
    let last = tmp.path().join("last");
    for dir in [&first, &later, &last] {
        fs::create_dir_all(dir).unwrap();
    }
    copy_fixture("september.json", &first.join("september.json"));
    fs::write(later.join("november.json"), november_after_october()).unwrap();
    copy_fixture("october.json", &last.join("october.json"));

    let mut mcp = Mcp::spawn(&data, &[&first, &later, &last], &[]);
    september_imported(&mut mcp, &first);

    // November before October: more than 7 days after September, so a
    // coverage gap (information), not an issue.
    let scan = mcp.call(
        "scan_statements",
        json!({ "path": later.to_str().unwrap() }),
    );
    let november = section_in(&scan, "november.json");
    assert_eq!(november["status"], "ready");
    let chain = &november["chain"][0];
    assert_eq!(chain["reason"], "coverage_gap");
    assert_eq!(chain["side"], "before");
    assert_eq!(chain["blocks_import"], false);
    assert_eq!(chain["records_issue"], false);
    assert_eq!(chain["needs_resolve"], false);
    assert_eq!(chain["days_apart"], 32);
    assert_eq!(chain["earlier_statement"]["period_end"], "2026-09-30");
    assert_eq!(chain["later_statement"]["period_start"], "2026-11-01");
    assert_eq!(
        chain["gap"],
        json!({ "start": "2026-10-01", "end": "2026-10-31" })
    );
    assert_eq!(chain["movement"], "60.00");
    assert!(chain["next_step"]
        .as_str()
        .unwrap()
        .contains("2026-10-01 to 2026-10-31"));
    assert_eq!(scan["summary"]["coverage_gaps"], 1);
    assert!(scan["summary"]["balance_mismatches"].is_null());

    let imported = mcp.call(
        "import_statements",
        json!({ "path": later.to_str().unwrap() }),
    );
    let november = section_in(&imported, "november.json");
    assert_eq!(november["status"], "imported");
    assert!(november["issues"]["opened"].as_array().unwrap().is_empty());
    assert!(november["issues"]["open"].as_array().unwrap().is_empty());
    assert_eq!(november["coverage_gaps"].as_array().unwrap().len(), 1);
    assert_eq!(november["coverage_gaps"][0]["gap"]["start"], "2026-10-01");
    assert!(november["gaps_filled"].as_array().unwrap().is_empty());
    assert_eq!(november["account_opening"]["as_of"], "2026-09-01");
    assert!(
        november["account_opening"]["opening"].is_null(),
        "no amount"
    );
    assert!(imported["summary"]["issues_opened"].is_null());
    let account = account_listing(&mut mcp);
    assert!(account["open_issues"].as_array().unwrap().is_empty());
    assert_eq!(account["coverage_gaps"].as_array().unwrap().len(), 1);
    assert_eq!(account["coverage_gaps"][0]["reason"], "coverage_gap");
    assert_eq!(account["coverage_gaps"][0]["movement"], "60.00");
    assert_eq!(account["opening_balance"]["opening_source"], "printed");
    assert_eq!(account["opening_balance"]["as_of"], "2026-09-01");

    // October fills the gap: nothing either side, and the scan and dry run
    // say which gap it fills.
    let scan = mcp.call("scan_statements", json!({ "path": last.to_str().unwrap() }));
    let october = section_in(&scan, "october.json");
    assert_eq!(october["status"], "ready");
    assert!(october["chain"].is_null(), "{october}");
    assert_eq!(
        october["fills_coverage_gaps"][0]["gap"]["end"],
        "2026-10-31"
    );
    let dry = mcp.call(
        "import_statements",
        json!({ "path": last.to_str().unwrap(), "dry_run": true }),
    );
    assert_eq!(
        section_in(&dry, "october.json")["fills_coverage_gaps"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let imported = mcp.call(
        "import_statements",
        json!({ "path": last.to_str().unwrap() }),
    );
    let october = section_in(&imported, "october.json");
    assert_eq!(october["status"], "imported");
    assert_eq!(october["gaps_filled"].as_array().unwrap().len(), 1);
    assert_eq!(october["gaps_filled"][0]["gap"]["start"], "2026-10-01");
    assert!(october["coverage_gaps"].as_array().unwrap().is_empty());
    assert!(october["issues"]["open"].as_array().unwrap().is_empty());
    assert_eq!(imported["summary"]["gaps_filled"], 1);
    let account = account_listing(&mut mcp);
    assert!(account["coverage_gaps"].as_array().unwrap().is_empty());
    assert!(account["open_issues"].as_array().unwrap().is_empty());

    let (ok, _, stderr) = mcp.finish();
    assert!(ok);
    for amount in ["1000.00", "1100.00", "1160.00", "1220.00", "60.00"] {
        assert!(!stderr.contains(amount), "no amounts on stderr: {stderr}");
    }
}

#[test]
fn a_mismatch_imports_and_stays_open_until_resolved() {
    let tmp = Tmp::new("mismatch");
    let data = tmp.path().join("data");
    let first = tmp.path().join("first");
    let root = tmp.path().join("later");
    fs::create_dir_all(&first).unwrap();
    fs::create_dir_all(&root).unwrap();
    copy_fixture("september.json", &first.join("september.json"));
    // Back to back with September, but the opening is not its closing.
    copy_fixture("chain-mismatch.json", &root.join("restated-october.json"));
    fs::write(root.join("report-unsupported.pdf"), b"%PDF-1.4 synthetic\n").unwrap();
    fs::write(root.join("scan-no-text.pdf"), b"%PDF-1.4 synthetic\n").unwrap();
    fs::write(root.join("export.csv"), b"synthetic").unwrap();

    let mut mcp = Mcp::spawn(&data, &[&first, &root], &[]);
    september_imported(&mut mcp, &first);

    let scan = mcp.call("scan_statements", json!({ "path": root.to_str().unwrap() }));
    let mismatch = section_in(&scan, "restated-october.json");
    assert_eq!(mismatch["status"], "ready");
    let chain = &mismatch["chain"][0];
    assert_eq!(chain["reason"], "balance_mismatch");
    assert_eq!(chain["blocks_import"], false);
    assert_eq!(chain["earlier_statement"]["period_end"], "2026-09-30");
    assert_eq!(chain["earlier_statement"]["closing"], "1100.00");
    assert_eq!(chain["later_statement"]["period_start"], "2026-10-01");
    assert_eq!(chain["later_statement"]["opening"], "1.00");
    assert_eq!(chain["later_statement"]["opening_source"], "printed");
    assert_eq!(chain["difference"], "-1099.00");
    assert_eq!(chain["balance_sign"], "held");
    assert_eq!(chain["needs_resolve"], true);
    assert_eq!(chain["days_apart"], 1);
    assert!(chain["gap"].is_null());
    assert!(chain["next_step"]
        .as_str()
        .unwrap()
        .contains("resolve_account_issue"));
    assert_eq!(scan["summary"]["balance_mismatches"], 1);
    assert!(scan["summary"]["coverage_gaps"].is_null());

    let report = file_error(&scan, "report-unsupported.pdf");
    assert_eq!(report["column"], "unsupported");
    assert_eq!(report["reason"], "no_layout_matched");
    assert!(report["next_step"].as_str().unwrap().contains("skip it"));
    assert_eq!(
        file_error(&scan, "scan-no-text.pdf")["reason"],
        "no_text_layer"
    );
    assert_eq!(
        file_error(&scan, "export.csv")["reason"],
        "format_not_supported"
    );

    let imported = mcp.call(
        "import_statements",
        json!({ "path": root.to_str().unwrap() }),
    );
    let october = section_in(&imported, "restated-october.json");
    assert_eq!(october["status"], "imported");
    let issue_id = october["issues"]["opened"][0]["issue_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(october["issues"]["opened"][0]["reason"], "balance_mismatch");

    // Re-importing changes nothing; the mismatch stays open.
    let again = mcp.call(
        "import_statements",
        json!({ "path": root.to_str().unwrap() }),
    );
    assert_eq!(
        section_in(&again, "restated-october.json")["status"],
        "skipped_already_imported"
    );
    let open = open_issues(&mut mcp);
    assert_eq!(open.len(), 1);

    // The issue moves with its account.
    mcp.call("create_entity", json!({ "name": "Example Business" }));
    mcp.call(
        "move_account",
        json!({
            "entity": "example-household",
            "financial_account_id": open[0]["financial_account_id"],
            "target_entity": "example-business",
        }),
    );
    let moved = mcp.call("list_accounts", json!({ "entity": "example-business" }));
    assert_eq!(
        moved["accounts"][0]["open_issues"][0]["issue_id"],
        issue_id.as_str()
    );

    let args =
        |note: &str| json!({ "entity": "example-business", "issue_id": issue_id, "note": note });
    assert_eq!(mcp.call_err("resolve_account_issue", args("  ")), "note");
    assert_eq!(
        mcp.call_err(
            "resolve_account_issue",
            json!({ "entity": "example-household", "issue_id": issue_id, "note": "x" })
        ),
        "issue"
    );
    let resolved = mcp.call(
        "resolve_account_issue",
        args("The bank restated October; difference explained."),
    );
    assert_eq!(resolved["issue"]["status"], "resolved");
    assert_eq!(
        resolved["issue"]["resolution_note"],
        "The bank restated October; difference explained."
    );
    let moved = mcp.call("list_accounts", json!({ "entity": "example-business" }));
    assert!(moved["accounts"][0]["open_issues"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        mcp.call_err("resolve_account_issue", args("again")),
        "issue"
    );

    let (ok, _, stderr) = mcp.finish();
    assert!(ok);
    for amount in ["1100.00", "1099", "1.00"] {
        assert!(!stderr.contains(amount), "no amounts on stderr: {stderr}");
    }
}

#[test]
fn an_unmapped_heading_is_warned_then_ignored_or_mapped() {
    let tmp = Tmp::new("heading");
    let data = tmp.path().join("data");
    let root = tmp.path().join("statements");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("statement-heading.pdf"), b"%PDF-1.4 synthetic\n").unwrap();

    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    let path = json!({ "path": root.to_str().unwrap() });

    // The mapped section is offered; the unmapped heading is a warning.
    let scan = mcp.call("scan_statements", path.clone());
    assert_eq!(statuses(&scan), ["unmapped"]);
    let file = &scan["files"][0];
    assert!(file["error"].is_null(), "{file}");
    let warning = &file["warnings"][0];
    assert_eq!(warning["code"], "unmapped_heading");
    assert_eq!(warning["heading_ref"], "afcu:share savings");
    assert_eq!(warning["transactions"], 0);
    assert_eq!(warning["zero_activity"], true);
    assert!(warning["next_step"]
        .as_str()
        .unwrap()
        .contains("ignore_heading"));
    assert_eq!(scan["summary"]["unmapped_headings"], 1);
    // The owner's extractor map was not written; the work dir is gone.
    assert!(!data.join("local/accounts.toml").exists());
    let leftovers = fs::read_dir(data.join("tmp"))
        .map(|dir| dir.count())
        .unwrap_or(0);
    assert_eq!(leftovers, 0);

    mcp.call(
        "create_account",
        json!({
            "entity": "example-household",
            "name": "Example Checking 4321",
            "kind": "checking",
            "section": sections(&scan)[0]["section"],
        }),
    );
    let imported = mcp.call("import_statements", path.clone());
    assert_eq!(statuses(&imported), ["imported"]);
    assert_eq!(
        imported["files"][0]["warnings"][0]["heading_ref"],
        "afcu:share savings"
    );

    // Ignored: no longer flagged.
    let ignored = mcp.call(
        "ignore_heading",
        json!({ "heading_ref": "afcu:share savings" }),
    );
    assert_eq!(ignored["changed"], true);
    assert_eq!(ignored["ignored_headings"], json!(["afcu:share savings"]));
    let scan = mcp.call("scan_statements", path.clone());
    assert!(scan["files"][0]["warnings"].is_null(), "{scan}");
    assert_eq!(scan["files"][0]["ignored_headings"], 1);
    assert_eq!(statuses(&scan), ["already_imported"]);

    // Un-ignored: flagged again.
    let unignored = mcp.call(
        "ignore_heading",
        json!({ "heading_ref": "afcu:share savings", "ignore": false }),
    );
    assert_eq!(unignored["changed"], true);
    let scan = mcp.call("scan_statements", path.clone());
    assert_eq!(scan["files"][0]["warnings"][0]["zero_activity"], true);

    // Mapped: the section appears, ready for an account.
    assert_eq!(
        mcp.call_err(
            "map_heading",
            json!({ "heading_ref": "afcu:share savings", "key": "ya-unmapped-heading-0" })
        ),
        "key"
    );
    let mapped = mcp.call(
        "map_heading",
        json!({ "heading_ref": "afcu:share savings", "key": "savings" }),
    );
    assert_eq!(
        mapped["mapped_heading"]["heading_ref"],
        "afcu:share savings"
    );
    let map = fs::read_to_string(data.join("local/accounts.toml")).unwrap();
    assert!(map.contains("[accounts.\"afcu:share savings\"]"), "{map}");
    let scan = mcp.call("scan_statements", path);
    assert!(scan["files"][0]["warnings"].is_null(), "{scan}");
    assert_eq!(statuses(&scan), ["already_imported", "unmapped"]);

    let (ok, _, stderr) = mcp.finish();
    assert!(ok);
    for amount in ["25.00", "300.00", "280.00"] {
        assert!(!stderr.contains(amount), "no amounts on stderr: {stderr}");
    }
}

/// Scan, dry run and import a statement whose savings heading is unmapped:
/// the warning carries the count and activity flag, the mapped checking
/// section imports, and nothing is written for the savings section.
fn unmapped_heading_is_warning_only(name: &str, transactions: u64, zero_activity: bool) {
    let tmp = Tmp::new(name);
    let data = tmp.path().join("data");
    let root = tmp.path().join("statements");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join(format!("{name}.pdf")), b"%PDF-1.4 synthetic\n").unwrap();

    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    let path = json!({ "path": root.to_str().unwrap() });
    let check_warning = |result: &Value| {
        let file = &result["files"][0];
        assert!(file["error"].is_null(), "{file}");
        let warnings = file["warnings"].as_array().expect("warnings");
        assert_eq!(warnings.len(), 1, "{file}");
        assert_eq!(warnings[0]["code"], "unmapped_heading");
        assert_eq!(warnings[0]["heading_ref"], "afcu:share savings");
        assert_eq!(warnings[0]["transactions"], transactions);
        assert_eq!(warnings[0]["zero_activity"], zero_activity);
    };

    let scan = mcp.call("scan_statements", path.clone());
    check_warning(&scan);
    assert_eq!(statuses(&scan), ["unmapped"], "only the checking section");
    assert_eq!(sections(&scan)[0]["last4"], "4321");
    mcp.call(
        "create_account",
        json!({
            "entity": "example-household",
            "name": "Example Checking 4321",
            "kind": "checking",
            "section": sections(&scan)[0]["section"],
        }),
    );

    let mut dry = path.clone();
    dry["dry_run"] = json!(true);
    let dry = mcp.call("import_statements", dry);
    check_warning(&dry);
    assert_eq!(statuses(&dry), ["ready"]);

    let imported = mcp.call("import_statements", path.clone());
    check_warning(&imported);
    assert_eq!(statuses(&imported), ["imported"], "{imported}");

    // Nothing for the savings section: one account, mapped to checking only.
    let accounts = mcp.call("list_accounts", json!({}));
    let accounts = accounts["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1, "{accounts:?}");
    let mappings = accounts[0]["mappings"].as_array().unwrap();
    assert_eq!(mappings.len(), 1);
    assert_eq!(mappings[0]["key"], "4321");
    // The cached extraction holds no rows for it either.
    let cached: Value = serde_json::from_str(
        &fs::read_to_string(data.join(format!("extracted/{name}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(
        cached["accounts"][1]["transactions"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    let again = mcp.call("import_statements", path);
    assert_eq!(statuses(&again), ["skipped_already_imported"]);
    let (ok, _, stderr) = mcp.finish();
    assert!(ok);
    for amount in ["25.00", "40.00", "20.00", "5.00", "0.00"] {
        assert!(!stderr.contains(amount), "no amounts on stderr: {stderr}");
    }
}

#[test]
fn a_zero_activity_unmapped_heading_with_empty_rows_is_warning_only() {
    // Zero-amount rows (a 0.00 dividend, a 0.00 balance forward), as the
    // extractor emits for an idle share savings; the strict reader refuses
    // them with column=amount.
    unmapped_heading_is_warning_only("statement-heading-zero-row", 0, true);
}

#[test]
fn an_unmapped_heading_with_activity_is_warning_only() {
    unmapped_heading_is_warning_only("statement-heading-active", 2, false);
}

fn paystub_fixture() -> PathBuf {
    fixtures().join("../paystubs/synthetic-paystub.pdf")
}

fn file_entry<'a>(result: &'a Value, suffix: &str) -> &'a Value {
    result["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["file"].as_str().unwrap().ends_with(suffix))
        .unwrap_or_else(|| panic!("no file {suffix}: {result}"))
}

#[test]
fn paystubs_scan_import_dedupe_and_link_deposits() {
    let tmp = Tmp::new("paystub");
    let data = tmp.path().join("data");
    let root = tmp.path().join("pay");
    fs::create_dir_all(&root).unwrap();
    fs::copy(paystub_fixture(), root.join("june-paystub.pdf")).unwrap();
    copy_fixture("september.json", &root.join("september.json"));

    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    // A deposit account whose last 4 matches one leg.
    mcp.call(
        "create_account",
        json!({ "entity": "example-household", "name": "Example Savings", "kind": "savings", "last4": "2222" }),
    );
    let path = json!({ "path": root.to_str().unwrap() });

    let scan = mcp.call("scan_statements", path.clone());
    assert_eq!(
        file_entry(&scan, "september.json")["document_kind"],
        "statement"
    );
    let paystub = file_entry(&scan, "june-paystub.pdf");
    assert_eq!(paystub["document_kind"], "paystub");
    assert_eq!(paystub["needs_account_mapping"], false);
    let stubs = paystub["stubs"].as_array().unwrap();
    assert_eq!(stubs.len(), 2);
    let later = &stubs[0];
    assert_eq!(later["status"], "ready");
    assert_eq!(later["pay_date"], "2024-06-28");
    assert_eq!(
        later["period"],
        json!({ "start": "2024-06-16", "end": "2024-06-30" })
    );
    assert_eq!(later["net_pay"], "5555.00");
    assert_eq!(later["recipe_ready"], true);
    assert_eq!(later["issues"], json!([]));
    let recipe = &later["recipe_input"];
    assert_eq!(recipe["recipe"], "paycheck_gross_to_net");
    assert_eq!(recipe["effective_date"], "2024-06-28");
    assert_eq!(recipe["hsa_employer_minor"], 350_00);
    assert_eq!(recipe["hsa_employee_minor"], 100_00);
    assert_eq!(recipe["roth_401k_minor"], 200_00);
    assert_eq!(recipe["pre_tax_401k_minor"], 800_00);
    let legs = later["deposits"].as_array().unwrap();
    assert_eq!(legs.len(), 3);
    assert_eq!(legs[0]["link"], "none");
    assert_eq!(legs[1]["link"], "one");
    assert_eq!(legs[1]["account"]["name"], "Example Savings");
    assert_eq!(legs[1]["account"]["entity"], "example-household");
    assert_eq!(stubs[1]["pay_date"], "2024-06-14");
    assert_eq!(scan["summary"]["paystub_ready"], 2);
    // A scan stores nothing.
    assert!(!data.join("paystubs.sqlite").exists());

    let imported = mcp.call("import_statements", path.clone());
    let statuses: Vec<&str> = file_entry(&imported, "june-paystub.pdf")["stubs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["imported", "imported"]);
    assert_eq!(imported["summary"]["paystub_imported"], 2);
    // The statement in the same folder is still a statement (unmapped).
    assert_eq!(
        file_entry(&imported, "september.json")["sections"][0]["status"],
        "unmapped"
    );

    let again = mcp.call("import_statements", path.clone());
    assert_eq!(again["summary"]["paystub_already_imported"], 2);
    let listed = mcp.call("list_paystubs", json!({}));
    assert_eq!(listed["summary"]["stored"], 2);
    assert_eq!(listed["summary"]["recipe_ready"], 2);
    assert_eq!(listed["posting"], "evidence_only");
    assert_eq!(listed["paystubs"][0]["pay_date"], "2024-06-28");
    assert_eq!(listed["paystubs"][0]["revision"], 1);

    // The same paychecks printed differently: flagged, and a revision.
    fs::copy(paystub_fixture(), root.join("june-paystub-broken.pdf")).unwrap();
    let only = json!({ "path": root.join("june-paystub-broken.pdf").to_str().unwrap() });
    let scan = mcp.call("scan_statements", only.clone());
    let broken = &file_entry(&scan, "june-paystub-broken.pdf")["stubs"][0];
    assert_eq!(broken["status"], "would_revise");
    assert_eq!(broken["recipe_ready"], false);
    assert_eq!(broken["issues"][0]["code"], "net_pay_mismatch");
    assert_eq!(broken["issues"][0]["expected"], "5555.00");
    assert_eq!(broken["issues"][0]["printed"], "5550.00");
    assert_eq!(broken["issues"][1]["code"], "deposits_do_not_sum_to_net");
    let imported = mcp.call("import_statements", only);
    assert_eq!(
        file_entry(&imported, "june-paystub-broken.pdf")["stubs"][0]["status"],
        "revised"
    );
    let listed = mcp.call("list_paystubs", json!({}));
    assert_eq!(listed["summary"]["stored"], 2);
    assert_eq!(listed["paystubs"][0]["revision"], 2);
    assert_eq!(listed["summary"]["recipe_ready"], 1);

    let (ok, _, stderr) = mcp.finish();
    assert!(ok);
    for amount in ["5555.00", "5550.00", "8400.00", "350.00", "1355.00"] {
        assert!(!stderr.contains(amount), "no amounts on stderr: {stderr}");
    }
    assert!(!stderr.contains("Roth"), "no labels on stderr: {stderr}");
}

#[test]
fn an_unknown_paystub_label_is_warned_then_mapped() {
    let tmp = Tmp::new("paylabel");
    let data = tmp.path().join("data");
    let root = tmp.path().join("pay");
    fs::create_dir_all(&root).unwrap();
    fs::copy(paystub_fixture(), root.join("july-paystub.pdf")).unwrap();
    // The employer's real Roth label is not the hypothesized one.
    let text = fs::read_to_string(fixtures().join("../paystubs/synthetic-paystub.txt"))
        .unwrap()
        .replace("Roth 401k %", "401k Roth Pct");
    let text_path = tmp.path().join("relabelled.txt");
    fs::write(&text_path, text).unwrap();

    let mut mcp = Mcp::spawn(&data, &[&root], &[("PAYSTUB_TEXT", &text_path)]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    let path = json!({ "path": root.to_str().unwrap() });
    let imported = mcp.call("import_statements", path.clone());
    let stub = &file_entry(&imported, "july-paystub.pdf")["stubs"][0];
    assert_eq!(stub["status"], "imported");
    assert_eq!(stub["recipe_ready"], false);
    assert!(stub["recipe_input"].is_null());
    let warning = &stub["warnings"][0];
    assert_eq!(warning["code"], "unmapped_label");
    assert_eq!(warning["section"], "deductions");
    assert_eq!(warning["label"], "401k Roth Pct");
    assert!(warning["next_step"]
        .as_str()
        .unwrap()
        .contains("map_paystub_label"));
    // Not dropped: the line is there, with no role.
    let roth = stub["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["label"] == "401k Roth Pct")
        .unwrap();
    assert!(roth["role"].is_null());
    assert_eq!(roth["current_minor"], 200_00);

    assert_eq!(
        mcp.call_err(
            "map_paystub_label",
            json!({ "section": "deductions", "label": "401k Roth Pct", "role": "tax_federal" })
        ),
        "paystub_map"
    );
    mcp.call(
        "map_paystub_label",
        json!({ "section": "deductions", "label": "401k Roth Pct", "role": "roth_401k" }),
    );
    let map = fs::read_to_string(data.join("local/paystub-labels.toml")).unwrap();
    assert!(map.contains("\"401k Roth Pct\" = \"roth_401k\""), "{map}");
    // Stored stubs are re-checked against the map: no re-import needed.
    let listed = mcp.call("list_paystubs", json!({}));
    assert_eq!(listed["summary"]["recipe_ready"], 2);
    assert_eq!(
        listed["paystubs"][0]["recipe_input"]["roth_401k_minor"],
        200_00
    );
    let again = mcp.call("import_statements", path);
    assert_eq!(again["summary"]["paystub_already_imported"], 2);

    let (ok, _, stderr) = mcp.finish();
    assert!(ok);
    assert!(!stderr.contains("401k"), "no labels on stderr: {stderr}");
    assert!(!stderr.contains("200.00"), "no amounts on stderr: {stderr}");
}

#[test]
fn stale_mapping_entity_follows_the_account() {
    // A mapping row whose entity no longer holds its account (seen after
    // accounts moved between entities) is routed to the entity that does,
    // and importing rewrites the row. An id no entity has stays broken with
    // a message that says so.
    let tmp = Tmp::new("stale-entity");
    let data = tmp.path().join("data");
    let root = tmp.path().join("statements");
    for dir in [&data, &root] {
        fs::create_dir_all(dir).unwrap();
    }
    let mut doc: Value =
        serde_json::from_slice(&fs::read(fixtures().join("no-last4.json")).unwrap()).unwrap();
    doc["bank"] = json!("kasteel");
    doc["layout"] = json!("kasteel.owner_statement");
    doc["accounts"][0]["account"]["account_key"] = json!("owner-cash");
    doc["accounts"][0]["account"]["product"] = json!("Owner cash");
    fs::write(root.join("owner.json"), serde_json::to_vec(&doc).unwrap()).unwrap();
    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "t", "version": "0" }
        }),
    );
    mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    mcp.call("create_entity", json!({ "name": "Person" }));
    mcp.call("create_entity", json!({ "name": "Rentals" }));
    let path = root.to_str().unwrap();
    let scan = mcp.call("scan_statements", json!({ "path": path }));
    let section = sections(&scan)[0]["section"].clone();
    let created = mcp.call(
        "create_account",
        json!({ "entity": "rentals", "name": "Owner cash", "kind": "checking", "section": section }),
    );
    let id = created["account"]["financial_account_id"]
        .as_str()
        .unwrap()
        .to_string();

    let config = data.join("accounts.toml");
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.contains("entity = \"rentals\""), "{text}");
    fs::write(
        &config,
        text.replace("entity = \"rentals\"", "entity = \"person\""),
    )
    .unwrap();

    let scan = mcp.call("scan_statements", json!({ "path": path }));
    let found = sections(&scan)[0].clone();
    assert_eq!(found["status"], "ready", "{found}");
    assert_eq!(found["mapped_to"]["entity"], "rentals");
    let note = found["mapping_note"].as_str().unwrap();
    assert!(
        note.contains("entity person") && note.contains("entity rentals"),
        "{note}"
    );

    let imported = mcp.call("import_statements", json!({ "path": path }));
    let first = sections(&imported)[0].clone();
    assert_eq!(first["status"], "imported", "{first}");
    assert_eq!(first["entity"], "rentals");
    assert!(first["mapping_note"]
        .as_str()
        .unwrap()
        .contains("accounts.toml now names rentals"));
    assert!(fs::read_to_string(&config)
        .unwrap()
        .contains("entity = \"rentals\""));
    let scan = mcp.call("scan_statements", json!({ "path": path }));
    let clean = sections(&scan)[0].clone();
    assert_eq!(clean["status"], "already_imported", "{clean}");
    assert!(clean.get("mapping_note").is_none());

    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, text.replace(&id, "fa_missing0000")).unwrap();
    let scan = mcp.call("scan_statements", json!({ "path": path }));
    let broken = sections(&scan)[0].clone();
    assert_eq!(broken["status"], "mapping_broken", "{broken}");
    assert!(broken["problem"]["message"]
        .as_str()
        .unwrap()
        .contains("no entity has that account"));
}

#[test]
fn membership_keyed_heading_ref_is_written_as_given() {
    // AFCU: "<bank>:<membership last 4>:<heading>" maps one membership's
    // heading only; the extractor prefers it over the plain heading.
    let tmp = Tmp::new("member-heading");
    let data = tmp.path().join("data");
    let root = tmp.path().join("statements");
    for dir in [&data, &root] {
        fs::create_dir_all(dir).unwrap();
    }
    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    let mapped = mcp.call(
        "map_heading",
        json!({
            "heading_ref": "afcu:1111:Share   Savings",
            "key": "share-savings-1111",
            "last4": "1111",
        }),
    );
    assert_eq!(
        mapped["mapped_heading"]["heading_ref"],
        "afcu:1111:share savings"
    );
    let map = fs::read_to_string(data.join("local/accounts.toml")).unwrap();
    assert!(
        map.contains("[accounts.\"afcu:1111:share savings\"]"),
        "{map}"
    );
}

#[test]
fn import_monarch_hints_only_voids_with_complete_snapshot() {
    let tmp = Tmp::new("hints-snapshot");
    let data = tmp.path().join("data");
    let root = tmp.path().join("import");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&root).unwrap();
    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    let created = mcp.call(
        "create_account",
        json!({
            "entity": "example-household",
            "name": "Pebble Checking",
            "kind": "checking",
            "last4": "2210",
        }),
    );
    let account = created["account"]["financial_account_id"]
        .as_str()
        .unwrap()
        .to_string();
    fs::write(
        data.join("accounts.toml"),
        format!(
            "feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFEED\"\n\
             feed_name = \"Bank statements\"\n\
             hint_feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFE02\"\n\
             hint_feed_name = \"Monarch hints\"\n\
             \n[[hint_account]]\n\
             last4 = \"2210\"\n\
             financial_account_id = \"{account}\"\n\
             entity = \"example-household\"\n"
        ),
    )
    .unwrap();
    let header = "Date,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id";
    let early = "2025-10-01,Early Shop (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-1.00,e-household,Casey Sample,Reviewed,2025-10-01 09:00:00,Rowan Checker,false,hintearly";
    let mid = "2025-10-15,Middle Shop (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-2.00,e-household,Casey Sample,Reviewed,2025-10-15 09:00:00,Rowan Checker,false,hintmid";
    let late = "2025-10-31,Late Shop (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-3.00,e-household,Casey Sample,Reviewed,2025-10-31 09:00:00,Rowan Checker,false,hintlate";
    let all = root.join("all.csv");
    let filtered = root.join("filtered.csv");
    fs::write(
        &all,
        format!("# synthetic\n{header}\n{early}\n{mid}\n{late}\n"),
    )
    .unwrap();
    fs::write(
        &filtered,
        format!("# synthetic\n{header}\n{early}\n{late}\n"),
    )
    .unwrap();
    let all_path = all.to_str().unwrap();
    let filtered_path = filtered.to_str().unwrap();

    let first = mcp.call("import_monarch_hints", json!({ "path": all_path }));
    assert_eq!(first["inserted"], 3);
    // The default upload adds and updates only.
    let narrowed = mcp.call("import_monarch_hints", json!({ "path": filtered_path }));
    assert_eq!(narrowed["voided"], 0);
    assert_eq!(narrowed["unchanged"], 2);
    let restored = mcp.call("import_monarch_hints", json!({ "path": all_path }));
    assert_eq!(restored["voided"], 0);
    assert_eq!(restored["still_voided"], 0);
    assert_eq!(restored["unchanged"], 3);

    // The dry run reports the would-be void and writes nothing.
    let plain = mcp.call(
        "import_monarch_hints",
        json!({ "path": filtered_path, "dry_run": true }),
    );
    assert_eq!(plain["would_void"], 0);
    let preview = mcp.call(
        "import_monarch_hints",
        json!({ "path": filtered_path, "dry_run": true, "complete_snapshot": true }),
    );
    assert_eq!(preview["complete_snapshot"], true);
    assert_eq!(preview["would_void"], 1);
    let still = mcp.call("import_monarch_hints", json!({ "path": all_path }));
    assert_eq!(still["unchanged"], 3);

    let snapshot = mcp.call(
        "import_monarch_hints",
        json!({ "path": filtered_path, "complete_snapshot": true }),
    );
    assert_eq!(snapshot["voided"], 1);
    let again = mcp.call("import_monarch_hints", json!({ "path": all_path }));
    assert_eq!(again["inserted"], 0);
    assert_eq!(again["voided"], 0);
    assert_eq!(again["still_voided"], 1);
    let blob = again.to_string();
    assert!(!blob.contains("Middle Shop"), "{blob}");
    assert!(!blob.contains("2.00"), "{blob}");
}

#[test]
fn moving_an_account_repoints_its_monarch_hint_mapping() {
    let tmp = Tmp::new("hint-move");
    let data = tmp.path().join("data");
    let root = tmp.path().join("import");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&root).unwrap();
    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    mcp.call("create_entity", json!({ "name": "Example Rental LLC" }));
    let created = mcp.call(
        "create_account",
        json!({
            "entity": "example-household",
            "name": "Pebble Checking",
            "kind": "checking",
            "last4": "2210",
        }),
    );
    let account = created["account"]["financial_account_id"]
        .as_str()
        .unwrap()
        .to_string();
    let config = |entity: &str| {
        format!(
            "# local mapping\n\
             feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFEED\"\n\
             feed_name = \"Bank statements\"\n\
             hint_feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFE02\"\n\
             hint_feed_name = \"Monarch hints\"\n\
             \n[[account]]\n\
             bank = \"example\"\n\
             kind = \"deposit\"\n\
             key = \"2210\"\n\
             financial_account_id = \"{account}\"\n\
             entity = \"{entity}\"\n\
             \n[[hint_account]]\n\
             last4 = \"2210\"\n\
             financial_account_id = \"{account}\"\n\
             entity = \"{entity}\"\n\
             \n[[hint_account]]\n\
             last4 = \"3321\"\n\
             financial_account_id = \"{account}\"\n\
             entity = \"{entity}\"\n\
             \n[[hint_account]]\n\
             name = \"Acme Corp Payroll\"\n\
             payroll = true\n\
             entity = \"example-household\"\n"
        )
    };
    fs::write(data.join("accounts.toml"), config("example-household")).unwrap();
    let csv = "\
# synthetic
Date,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id
2025-10-04,Moth Market (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-64.18,e-household,Casey Sample,Reviewed,2025-10-04 09:00:00,Rowan Checker,false,hintmove1
";
    let path = root.join("hints.csv");
    fs::write(&path, csv).unwrap();
    let before = mcp.call(
        "import_monarch_hints",
        json!({ "path": path.to_str().unwrap(), "dry_run": true }),
    );
    assert_eq!(before["accounts"][0]["entity"], "example-household");

    let moved = mcp.call(
        "move_account",
        json!({ "entity": "example-household", "financial_account_id": account, "target_entity": "example-rental-llc" }),
    );
    assert_eq!(moved["moved"]["to"], "example-rental-llc");
    // The statement row and both hint rows for the account; not the payroll row.
    assert_eq!(moved["moved"]["mappings_repointed"], 3);

    // Only the entity lines changed: comments, order and the payroll row stay.
    let text = fs::read_to_string(data.join("accounts.toml")).unwrap();
    let mut expected = config("example-rental-llc");
    expected = expected.replace(
        "name = \"Acme Corp Payroll\"\npayroll = true\nentity = \"example-rental-llc\"",
        "name = \"Acme Corp Payroll\"\npayroll = true\nentity = \"example-household\"",
    );
    assert_eq!(text, expected);
    assert!(text.contains(
        "name = \"Acme Corp Payroll\"\npayroll = true\nentity = \"example-household\"\n"
    ));

    // The next Monarch import binds to the target entity and succeeds.
    let dry = mcp.call(
        "import_monarch_hints",
        json!({ "path": path.to_str().unwrap(), "dry_run": true }),
    );
    assert_eq!(dry["accounts"][0]["entity"], "example-rental-llc");
    let imported = mcp.call(
        "import_monarch_hints",
        json!({ "path": path.to_str().unwrap() }),
    );
    assert_eq!(imported["inserted"], 1);
}

#[test]
fn hint_uploads_follow_a_moved_hint_mapping_and_only_void_with_complete_snapshot() {
    let tmp = Tmp::new("hints-move-snapshot");
    let data = tmp.path().join("data");
    let root = tmp.path().join("import");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&root).unwrap();
    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    mcp.call("create_entity", json!({ "name": "Example Rental LLC" }));
    let created = mcp.call(
        "create_account",
        json!({
            "entity": "example-household",
            "name": "Pebble Checking",
            "kind": "checking",
            "last4": "2210",
        }),
    );
    let account = created["account"]["financial_account_id"]
        .as_str()
        .unwrap()
        .to_string();
    fs::write(
        data.join("accounts.toml"),
        format!(
            "feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFEED\"\n\
             feed_name = \"Bank statements\"\n\
             hint_feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFE02\"\n\
             hint_feed_name = \"Monarch hints\"\n\
             \n[[hint_account]]\n\
             last4 = \"2210\"\n\
             financial_account_id = \"{account}\"\n\
             entity = \"example-household\"\n"
        ),
    )
    .unwrap();
    let header = "Date,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id";
    let early = "2025-10-01,Early Shop (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-1.00,e-household,Casey Sample,Reviewed,2025-10-01 09:00:00,Rowan Checker,false,moveearly";
    let mid = "2025-10-15,Middle Shop (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-2.00,e-household,Casey Sample,Reviewed,2025-10-15 09:00:00,Rowan Checker,false,movemid";
    let late = "2025-10-31,Late Shop (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-3.00,e-household,Casey Sample,Reviewed,2025-10-31 09:00:00,Rowan Checker,false,movelate";
    let all = root.join("all.csv");
    let filtered = root.join("filtered.csv");
    fs::write(
        &all,
        format!("# synthetic\n{header}\n{early}\n{mid}\n{late}\n"),
    )
    .unwrap();
    fs::write(
        &filtered,
        format!("# synthetic\n{header}\n{early}\n{late}\n"),
    )
    .unwrap();
    let all_path = all.to_str().unwrap();
    let filtered_path = filtered.to_str().unwrap();

    let first = mcp.call("import_monarch_hints", json!({ "path": all_path }));
    assert_eq!(first["inserted"], 3);

    // #108: the move carries the hint rows and repoints the hint mapping.
    let moved = mcp.call(
        "move_account",
        json!({ "entity": "example-household", "financial_account_id": account, "target_entity": "example-rental-llc" }),
    );
    assert_eq!(moved["moved"]["to"], "example-rental-llc");

    // A filtered upload in the target entity adds and updates only.
    let narrowed = mcp.call("import_monarch_hints", json!({ "path": filtered_path }));
    assert_eq!(narrowed["voided"], 0);
    assert_eq!(narrowed["inserted"], 0);
    let restored = mcp.call("import_monarch_hints", json!({ "path": all_path }));
    assert_eq!(restored["voided"], 0);
    assert_eq!(restored["inserted"], 0);
    assert_eq!(restored["still_voided"], 0);
    assert_eq!(restored["unchanged"], 3);

    // The preview and the opt-in see the moved rows in the target entity.
    let preview = mcp.call(
        "import_monarch_hints",
        json!({ "path": filtered_path, "dry_run": true, "complete_snapshot": true }),
    );
    assert_eq!(preview["accounts"][0]["entity"], "example-rental-llc");
    assert_eq!(preview["would_void"], 1);
    let snapshot = mcp.call(
        "import_monarch_hints",
        json!({ "path": filtered_path, "complete_snapshot": true }),
    );
    assert_eq!(snapshot["voided"], 1);
    let again = mcp.call("import_monarch_hints", json!({ "path": all_path }));
    assert_eq!(again["inserted"], 0);
    assert_eq!(again["still_voided"], 1);

    // Nothing was written back into the source entity.
    let books = ya_app::registry::Registry::open(&data).expect("books");
    let (_, source) = books.open_checked("example-household").expect("source");
    assert_eq!(source.observation_count().expect("count"), 0);
    drop(source);
    let (_, target) = books.open_checked("example-rental-llc").expect("target");
    assert_eq!(target.observation_count().expect("count"), 3);
}

#[test]
fn import_monarch_hints_is_idempotent_and_names_no_merchant() {
    let tmp = Tmp::new("hints");
    let data = tmp.path().join("data");
    let root = tmp.path().join("import");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&root).unwrap();
    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    mcp.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    mcp.call("create_entity", json!({ "name": "Example Household" }));
    let created = mcp.call(
        "create_account",
        json!({
            "entity": "example-household",
            "name": "Pebble Checking",
            "kind": "checking",
            "last4": "2210",
        }),
    );
    let account = created["account"]["financial_account_id"]
        .as_str()
        .unwrap()
        .to_string();
    fs::write(
        data.join("accounts.toml"),
        format!(
            "feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFEED\"\n\
             feed_name = \"Bank statements\"\n\
             hint_feed_id = \"01ARZ3NDEKTSV4RRFFQ69GFE02\"\n\
             hint_feed_name = \"Monarch hints\"\n\
             \n[[hint_account]]\n\
             last4 = \"2210\"\n\
             financial_account_id = \"{account}\"\n\
             entity = \"example-household\"\n"
        ),
    )
    .unwrap();
    let csv = "\
# synthetic
Date,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id
2025-10-04,Moth Market (fictional),Groceries,Pebble Checking (...2210),ACH MEMO,,-64.18,e-household,Casey Sample,Reviewed,2025-10-04 09:00:00,Rowan Checker,false,hintgrocer
";
    let path = root.join("hints.csv");
    fs::write(&path, csv).unwrap();
    let dry = mcp.call(
        "import_monarch_hints",
        json!({ "path": path.to_str().unwrap(), "dry_run": true }),
    );
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["data_rows"], 1);
    assert_eq!(dry["accounts"][0]["last4"], "2210");
    assert_eq!(dry["accounts"][0]["entity"], "example-household");
    assert_eq!(dry["accounts"][0]["payroll"], false);
    let imported = mcp.call(
        "import_monarch_hints",
        json!({ "path": path.to_str().unwrap() }),
    );
    assert_eq!(imported["inserted"], 1);
    assert_eq!(imported["voided"], 0);
    assert_eq!(imported["worklist"]["unreviewed"], 0);
    let again = mcp.call(
        "import_monarch_hints",
        json!({ "path": path.to_str().unwrap() }),
    );
    assert_eq!(again["inserted"], 0);
    assert_eq!(again["revised"], 0);
    assert_eq!(again["unchanged"], 1);
    assert_eq!(again["voided"], 0);

    let bad = root.join("bad.csv");
    fs::write(
        &bad,
        "\
# synthetic
Date,Merchant,Category,Account,Original Statement,Notes,Amount,Tags,Owner,Reviewed,Reviewed At,Reviewed By,Pending,Id
2025-10-04,Secret Merchant,Groceries,Other Checking (...9999),ACH MEMO,,-1.11,e-household,Casey Sample,Reviewed,2025-10-04 09:00:00,Rowan Checker,false,hintmiss
",
    )
    .unwrap();
    let reply = mcp.request(
        "tools/call",
        json!({
            "name": "import_monarch_hints",
            "arguments": { "path": bad.to_str().unwrap() }
        }),
    );
    let blob = reply.to_string();
    assert!(blob.contains("column=Account"), "{blob}");
    assert!(!blob.contains("Secret Merchant"), "{blob}");
    assert!(!blob.contains("1.11"), "{blob}");
    assert!(!blob.contains("9999"), "{blob}");
}

use accounting_kernel::v2::{ImportBatch, Kernel, NewFeed, ObservationInput};
use ya_app::accounts::{create_account, AccountForm};
use ya_app::review;
use ya_app::service::Books;
use ya_app::worklist;

fn kernel(dir: &Path, slug: &str) -> Kernel {
    Books::new(dir.to_path_buf())
        .entity_kernel(slug)
        .expect("kernel")
        .1
}

fn account(kernel: &mut Kernel, name: &str, kind: &str, last4: &str) -> String {
    create_account(
        kernel,
        &AccountForm {
            name: name.to_string(),
            kind: kind.to_string(),
            tracking_mode: "transparent".to_string(),
            institution: String::new(),
            last4: last4.to_string(),
        },
    )
    .expect("account")
    .financial_account_id
}

fn row(
    account: &str,
    external: &str,
    direction: &str,
    amount: i64,
    date: &str,
) -> ObservationInput {
    ObservationInput {
        id: None,
        external_id: external.to_string(),
        financial_account_id: account.to_string(),
        cross_check_account_id: None,
        occurred_date: date.to_string(),
        posted_date: None,
        direction: direction.to_string(),
        amount_minor: amount,
        currency: "USD".to_string(),
        description: "PEBBLE MARKET <script>alert(1)".to_string(),
        row_hash: format!(
            "{:0>64}",
            external
                .bytes()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ),
        payload_json: "{}".to_string(),
        corroborates_id: None,
    }
}

struct Books3 {
    slug: String,
    checking: String,
    savings: String,
    card: String,
}

fn setup(dir: &Path) -> Books3 {
    let entity = Books::new(dir.to_path_buf())
        .registry()
        .expect("registry")
        .create_entity("Acme Corp")
        .expect("entity");
    let mut k = kernel(dir, &entity.slug);
    let checking = account(&mut k, "Pebble Checking", "checking", "2210");
    let savings = account(&mut k, "Pebble Savings", "savings", "3310");
    let card = account(&mut k, "Pebble Card", "credit_card", "4410");
    Books3 {
        slug: entity.slug,
        checking,
        savings,
        card,
    }
}

fn import_rows(dir: &Path, slug: &str, feed: &str, rows: Vec<ObservationInput>) -> Vec<String> {
    let mut k = kernel(dir, slug);
    let rev = k.revision().expect("rev");
    let mut tx = k.begin_transaction(Some(rev)).expect("begin");
    let feed = tx
        .ensure_feed(NewFeed {
            id: None,
            kind: "bankstmt_json".to_string(),
            name: feed.to_string(),
        })
        .expect("feed");
    let outcome = tx
        .import_observations(ImportBatch {
            feed_id: feed,
            importer_id: "synthetic".to_string(),
            importer_version: "1".to_string(),
            document_id: None,
            rows,
        })
        .expect("import");
    tx.commit().expect("commit");
    outcome.observation_ids
}

/// Slice 10 boundary: `ya mcp` exposes no tool that suggests, applies,
/// commits or voids a recipe or a review group. The owner does those on the
/// review page. Importing statements or hint rows is not a review action.
#[test]
fn ya_mcp_exposes_no_tool_that_suggests_applies_commits_or_voids() {
    let tmp = Tmp::new("boundary");
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let mut mcp = Mcp::spawn(&data, &[], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    let listed = mcp.request("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"worklist_counts"), "{names:?}");
    // The names this slice adds to, exactly: nothing new that writes a review.
    assert_eq!(
        names,
        [
            "list_entities",
            "create_entity",
            "list_accounts",
            "scan_statements",
            "create_account",
            "map_account",
            "import_statements",
            "move_account",
            "resolve_account_issue",
            "map_heading",
            "ignore_heading",
            "list_paystubs",
            "map_paystub_label",
            "import_monarch_hints",
            "import_mortgage_statement",
            "import_amazon_orders",
            "worklist_counts",
            "list_reimbursements",
            "set_inter_entity_accounts",
        ]
    );
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        for word in [
            "suggest",
            "apply",
            "commit",
            "void",
            "correct",
            "reconcile",
            "group",
        ] {
            assert!(
                !name
                    .split('_')
                    .any(|part| part == word || part.starts_with(word)),
                "{name} names a review action ({word})"
            );
        }
        // Titles and descriptions: no offer to suggest, apply, commit or void
        // a recipe, a group or a review. Import tools describe imports.
        let text = format!(
            "{} {}",
            tool["title"].as_str().unwrap_or(""),
            tool["description"].as_str().unwrap_or("")
        )
        .to_lowercase();
        for phrase in [
            "suggest a recipe",
            "apply a recipe",
            "apply recipe",
            "apply_recipe",
            "commit a group",
            "commit the group",
            "commit a suggestion",
            "void a group",
            "void an observation",
            "void a transaction",
            "correct a group",
        ] {
            assert!(!text.contains(phrase), "{name} offers: {phrase}");
        }
        // worklist_counts is read-only and non-destructive.
    }
    let counts = tools
        .iter()
        .find(|tool| tool["name"] == "worklist_counts")
        .expect("worklist_counts");
    assert_eq!(counts["annotations"]["readOnlyHint"], true);
    assert_ne!(counts["annotations"]["destructiveHint"], true);
    assert_eq!(counts["inputSchema"]["required"], json!(["entity"]));
    let (ok, _, _) = mcp.finish();
    assert!(ok);
}

fn review_commit(dir: &Path, slug: &str, key: &str, category: Option<&str>) {
    let mut k = kernel(dir, slug);
    let rev = k.revision().expect("rev");
    review::commit_group(
        &mut k,
        &[],
        &ya_app::paycheck::ReviewInputs::default(),
        key,
        &review::CommitPicks {
            category_id: category,
            overrides: None,
            remember: None,
            rules: None,
            split_categories: None,
            legs: None,
            amazon: None,
            belongs: None,
        },
        rev,
    )
    .expect("commit");
}

fn add_expense_category(dir: &Path, slug: &str, name: &str) -> String {
    let mut k = kernel(dir, slug);
    {
        let rev = k.revision().expect("rev");
        review::add_category(&mut k, rev, name, "expense")
    }
    .expect("category")
}

#[test]
fn worklist_counts_reports_counts_only_and_refuses_bad_input() {
    let tmp = Tmp::new("counts");
    let dir = tmp.path().join("data");
    fs::create_dir_all(&dir).unwrap();
    let b = setup(&dir);
    let slug = b.slug.clone();
    // October: a transfer pair (committed below), a card purchase (committed
    // below), and a card purchase left unreviewed. November: one card purchase.
    let oct = import_rows(
        &dir,
        &slug,
        "October",
        vec![
            row(&b.checking, "oct-1", "outflow", 3_000, "2025-10-12"),
            row(&b.savings, "oct-2", "inflow", 3_000, "2025-10-12"),
            row(&b.card, "oct-3", "outflow", 2_200, "2025-10-14"),
            row(&b.card, "oct-4", "outflow", 1_500, "2025-10-20"),
        ],
    );
    import_rows(
        &dir,
        &slug,
        "November",
        vec![row(&b.card, "nov-1", "outflow", 1_800, "2025-11-14")],
    );
    let mut pair = [oct[0].clone(), oct[1].clone()];
    pair.sort();
    review_commit(&dir, &slug, &format!("s.transfer.{}", pair.join(".")), None);
    let groceries = add_expense_category(&dir, &slug, "Groceries");
    review_commit(
        &dir,
        &slug,
        &format!("s.card_purchase.{}", oct[2]),
        Some(&groceries),
    );

    let mut mcp = Mcp::spawn(&dir, &[], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    let all = mcp.call("worklist_counts", json!({ "entity": slug }));
    let october = mcp.call(
        "worklist_counts",
        json!({ "entity": slug, "month": "2025-10" }),
    );
    let november = mcp.call(
        "worklist_counts",
        json!({ "entity": slug, "month": "2025-11" }),
    );

    // The same counts as the shared worklist loader, for every month and each month.
    let k = kernel(&dir, &slug);
    for (got, month) in [
        (&all, None),
        (&october, Some("2025-10")),
        (&november, Some("2025-11")),
    ] {
        let report = worklist::load(&k, &[], month).expect("worklist");
        let mut want = worklist::to_json(&report);
        want.as_object_mut().unwrap().remove("rows");
        want["entity"] = json!({ "slug": slug, "name": "Acme Corp" });
        assert_eq!(*got, want, "{month:?}");
        assert!(got.get("rows").is_none(), "no rows");
    }
    drop(k);

    assert_eq!(all["month"], Value::Null);
    assert_eq!(all["strip"]["population"], 5);
    assert_eq!(all["strip"]["reconciled"], 3);
    assert_eq!(october["month"], "2025-10");
    assert_eq!(october["strip"]["population"], 4);
    assert_eq!(october["strip"]["reconciled"], 3);
    assert_eq!(november["strip"]["population"], 1);
    assert_eq!(november["strip"]["reconciled"], 0);
    for counts in [&all, &october, &november] {
        let strip = &counts["strip"];
        let sum = [
            "unassigned",
            "suggested",
            "interpreted",
            "reconciled",
            "voided",
        ]
        .iter()
        .map(|key| strip[key].as_i64().unwrap())
        .sum::<i64>();
        assert_eq!(sum, strip["population"].as_i64().unwrap(), "strip sums");
    }
    assert!(
        november["strip"]["suggested"].as_i64().unwrap()
            + november["strip"]["unassigned"].as_i64().unwrap()
            == 1
    );

    // Errors: unknown entity, missing entity, bad month. Nothing is echoed back.
    assert_eq!(
        mcp.call_err("worklist_counts", json!({ "entity": "no-such-entity" })),
        "entity"
    );
    assert_eq!(mcp.call_err("worklist_counts", json!({})), "arguments");
    for bad in ["2025-13", "October", "2025-1", "2025-10-01", "<script>"] {
        assert_eq!(
            mcp.call_err("worklist_counts", json!({ "entity": slug, "month": bad })),
            "month",
            "{bad}"
        );
    }
    let (ok, transcript, stderr) = mcp.finish();
    assert!(ok);
    for secret in [
        "PEBBLE MARKET",
        "alert(1)",
        "30.00",
        "22.00",
        "3000",
        "2200",
        "2210",
        "3310",
        "4410",
    ] {
        assert!(!transcript.contains(secret), "{secret} in JSON output");
        assert!(!stderr.contains(secret), "{secret} on stderr");
    }
    assert!(
        stderr.lines().count() <= 1,
        "stderr is the startup line only: {stderr}"
    );
}

/// Slice 11: import_mortgage_statement stores a statement as evidence for
/// its loan and links the matching debit. The reply has the last 4 and the
/// payment date, never an amount or a description.
#[test]
fn mcp_imports_a_mortgage_statement_and_links_its_debit() {
    let tmp = Tmp::new("mortgage");
    let data = tmp.path().join("data");
    let root = tmp.path().join("root");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&root).unwrap();
    let books = setup(&data);
    let mut k = kernel(&data, &books.slug);
    account(&mut k, "Juniper Mortgage", "loan", "7310");
    drop(k);
    import_rows(
        &data,
        &books.slug,
        "pebble",
        vec![row(
            &books.checking,
            "pmt",
            "outflow",
            245_000,
            "2025-10-02",
        )],
    );
    let statement = root.join("statement.txt");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../fixtures/mortgage/layout-a-juniper-2025-10.txt"),
        &statement,
    )
    .unwrap();
    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    let args = json!({ "entity": books.slug, "path": statement.to_str().unwrap() });
    let first = mcp.call("import_mortgage_statement", args.clone());
    assert_eq!(first["outcome"], "linked");
    assert_eq!(first["loan_last4"], "7310");
    assert_eq!(first["payment_date"], "2025-10-01");
    let text = first.to_string();
    assert!(!text.contains("2450") && !text.contains("612.40"), "{text}");
    let again = mcp.call("import_mortgage_statement", args);
    assert_eq!(again["outcome"], "already_linked");
}

#[test]
fn mcp_imports_phh_and_mr_cooper_pdfs_via_pdftotext() {
    fn synthetic_pdf(lines: &[&str]) -> Vec<u8> {
        let mut stream = String::from("BT\n/F1 8 Tf\n");
        let mut y = 760i32;
        for line in lines {
            let escaped = line
                .replace('\\', "\\\\")
                .replace('(', "\\(")
                .replace(')', "\\)");
            stream.push_str(&format!("1 0 0 1 24 {y} Tm ({escaped}) Tj\n"));
            y -= 12;
        }
        stream.push_str("ET\n");
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = Vec::new();
        let push_obj = |pdf: &mut Vec<u8>, offsets: &mut Vec<usize>, num: usize, body: &str| {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{num} 0 obj\n{body}\nendobj\n").as_bytes());
        };
        push_obj(
            &mut pdf,
            &mut offsets,
            1,
            "<< /Type /Catalog /Pages 2 0 R >>",
        );
        push_obj(
            &mut pdf,
            &mut offsets,
            2,
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        );
        push_obj(
            &mut pdf,
            &mut offsets,
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 900 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
        );
        push_obj(
            &mut pdf,
            &mut offsets,
            4,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
        );
        push_obj(
            &mut pdf,
            &mut offsets,
            5,
            &format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len()),
        );
        let xref = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
        );
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        pdf
    }

    let tmp = Tmp::new("mortgage-pdf");
    let data = tmp.path().join("data");
    let root = tmp.path().join("root");
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&root).unwrap();
    let books = setup(&data);
    let mut k = kernel(&data, &books.slug);
    account(&mut k, "Juniper Mortgage", "loan", "7310");
    drop(k);
    import_rows(
        &data,
        &books.slug,
        "pebble",
        vec![
            row(&books.checking, "phh-oct", "outflow", 144_444, "2025-10-02"),
            row(&books.checking, "phh-nov", "outflow", 144_444, "2025-11-02"),
            row(
                &books.checking,
                "coop-dec",
                "outflow",
                123_456,
                "2025-12-02",
            ),
        ],
    );

    let phh_pdf = root.join("phh-2025-11.pdf");
    fs::write(
        &phh_pdf,
        synthetic_pdf(&[
            "PHH Mortgage Services                                     www.PHHMortgage.com",
            "Account Number:   9900117310",
            "Monthly mortgage statement dated: November 12, 2025",
            "",
            "Transaction Activity",
            "Posted   Received/   Description        Principal ($)  Interest ($)  Escrow ($)  Late Charges, Suspense &  Optional     Total ($)",
            " 10/01   10/01       Payment              $1,111.11      $222.22      $111.11       $0.00       $0.00       $0.00      $1,444.44",
            " 11/01   11/01       Payment              $1,111.11      $222.22      $111.11       $0.00       $0.00       $0.00      $1,444.44",
        ]),
    )
    .unwrap();

    let phh_zero = root.join("phh-welcome.pdf");
    fs::write(
        &phh_zero,
        synthetic_pdf(&[
            "PHH Mortgage Services                                     www.PHHMortgage.com",
            "Account Number:   9900117310",
            "Monthly mortgage statement dated: October 15, 2025",
            "",
            "Transaction Activity",
            "Posted   Received/   Description        Principal ($)  Interest ($)  Escrow ($)  Late Charges, Suspense &  Optional     Total ($)",
            " 10/01               Escrow Deposit       $0.00          $0.00      $500.00         $0.00       $0.00       $0.00       $500.00",
        ]),
    )
    .unwrap();

    let cooper_pdf = root.join("cooper-2025-12.pdf");
    fs::write(
        &cooper_pdf,
        synthetic_pdf(&[
            "MORTGAGE LOAN STATEMENT                                   www.mrcooper.com",
            "STATEMENT DATE         LOAN NUMBER",
            "12/18/2025             4400997310",
            "",
            "TRANSACTION ACTIVITY (11/19/2025 to 12/18/2025)",
            "DATE         DESCRIPTION        TOTAL        PRINCIPAL      INTEREST       ESCROW      OTHER",
            "12/01/2025   Payment         $1,234.56        $111.11     $1,111.11       $12.34",
            "",
            "Mr. Cooper is a brand name for Nationstar Mortgage LLC",
        ]),
    )
    .unwrap();

    let pdftotext = if std::process::Command::new("pdftotext")
        .arg("-v")
        .output()
        .is_ok()
    {
        PathBuf::from("pdftotext")
    } else {
        let script = tmp.path().join("test-pdftotext.sh");
        fs::write(
            &script,
            r#"#!/bin/sh
set -eu
has_layout=0
pdf=""
for arg in "$@"; do
  case "$arg" in
    -layout) has_layout=1 ;;
    *.pdf|*.PDF) pdf="$arg" ;;
  esac
done
[ "$has_layout" = "1" ] || { echo "missing -layout" >&2; exit 2; }
python3 - "$pdf" <<'PY'
import sys
data = open(sys.argv[1], "rb").read().decode("latin1")
for line in data.splitlines():
    if line.endswith(") Tj") and "(" in line:
        s = line[line.index("(") + 1 : -4]
        print(s.replace(chr(92) + "(", "(").replace(chr(92) + ")", ")").replace(chr(92) * 2, chr(92)))
PY
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        script
    };
    let mut mcp = Mcp::spawn(&data, &[&root], &[("YA_PDFTOTEXT", pdftotext.as_path())]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));

    let multi = mcp.call(
        "import_mortgage_statement",
        json!({ "entity": books.slug, "path": phh_pdf.to_str().unwrap() }),
    );
    assert_eq!(multi["outcome"], "linked");
    assert_eq!(multi["payments"], 2);
    assert_eq!(multi["loan_last4"], "7310");
    assert!(!multi.to_string().contains("1444") && !multi.to_string().contains("9900117310"));

    let zero = mcp.call(
        "import_mortgage_statement",
        json!({ "entity": books.slug, "path": phh_zero.to_str().unwrap() }),
    );
    assert_eq!(zero["outcome"], "no_payments");
    assert_eq!(zero["payments"], 0);
    assert_eq!(zero["loan_last4"], "7310");

    let coop = mcp.call(
        "import_mortgage_statement",
        json!({ "entity": books.slug, "path": cooper_pdf.to_str().unwrap() }),
    );
    assert_eq!(coop["outcome"], "linked");
    assert_eq!(coop["payments"], 1);
    assert_eq!(coop["payment_date"], "2025-12-01");
    assert!(!coop.to_string().contains("1234") && !coop.to_string().contains("4400997310"));
}

/// Slice 12: import_amazon_orders stores the unzipped export folder as
/// evidence and answers with counts only.
#[test]
fn mcp_imports_the_amazon_export_folder_with_counts_only() {
    let tmp = Tmp::new("amazon");
    let data = tmp.path().join("data");
    let root = tmp.path().join("root");
    fs::create_dir_all(&data).unwrap();
    let books = setup(&data);
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/amazon/Your Orders");
    for file in [
        "Your Amazon Orders/Order History.csv",
        "Your Amazon Orders/Digital Content Orders.csv",
        "Your Returns & Refunds/Refund Details.csv",
    ] {
        let to = root.join("Your Orders").join(file);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(source.join(file), &to).unwrap();
    }
    let mut mcp = Mcp::spawn(&data, &[&root], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    let folder = root.join("Your Orders");
    let reply = mcp.call(
        "import_amazon_orders",
        json!({ "entity": books.slug, "path": folder.to_str().unwrap() }),
    );
    assert_eq!(reply["items"], 11);
    assert_eq!(reply["charges"], 8);
    assert_eq!(reply["refunds"], 1);
    assert_eq!(reply["files"].as_array().unwrap().len(), 3);
    let text = reply.to_string();
    for secret in ["B0SYNTH", "900-SYNTH00", "32.39", "Lamp"] {
        assert!(!text.contains(secret), "{text}");
    }
    let again = mcp.call(
        "import_amazon_orders",
        json!({ "entity": books.slug, "path": folder.to_str().unwrap() }),
    );
    assert!(again["files"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["new_document"] == false));
}

/// ADR 0013: inter-entity accounts are set per entity pair over MCP, and
/// list_reimbursements answers with counts and states only.
#[test]
fn mcp_sets_inter_entity_accounts_and_lists_reimbursement_counts() {
    let tmp = Tmp::new("reimburse");
    let data = tmp.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let books = ya_app::service::Books::new(data.clone());
    let mut registry = books.registry().unwrap();
    registry.create_entity("Household").unwrap();
    registry.create_entity("Sidecar").unwrap();
    drop(registry);
    let mut mcp = Mcp::spawn(&data, &[], &[]);
    mcp.request("initialize", json!({ "protocolVersion": "2025-06-18" }));
    let before = mcp.call("list_reimbursements", json!({ "entity": "household" }));
    assert_eq!(before["pairs"][0]["due_from"], "missing");
    assert_eq!(
        mcp.call_err(
            "set_inter_entity_accounts",
            json!({ "entity": "household", "counterpart": "sidecar" })
        ),
        "arguments"
    );
    let made = mcp.call(
        "set_inter_entity_accounts",
        json!({ "entity": "household", "counterpart": "sidecar", "create": true }),
    );
    assert_eq!(made["created_accounts"], 2);
    let after = mcp.call("list_reimbursements", json!({ "entity": "household" }));
    assert_eq!(after["pairs"][0]["counterpart"], "sidecar");
    assert_eq!(after["pairs"][0]["due_from"], "saved");
    assert_eq!(after["pairs"][0]["due_to"], "saved");
    assert_eq!(after["open_receivable"], 0);
    assert_eq!(after["findings"], json!([]));
    let (ok, _, _) = mcp.finish();
    assert!(ok);
}
