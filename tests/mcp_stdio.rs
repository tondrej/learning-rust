//! End-to-end tests: run the real binary and talk MCP to it over stdio.

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const V2026: &str = "2026-07-28";

/// `_meta` that every 2026-07-28 request carries (no `initialize` any more).
fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": V2026,
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": { "name": "test-client", "version": "1.0.0" }
    })
}

fn request(id: u64, method: &str, mut params: Value) -> Value {
    params["_meta"] = meta();
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

/// Send `messages`, close stdin, and collect the responses by id.
fn exchange(dir: &std::path::Path, messages: &[Value]) -> HashMap<u64, Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_learning-rust"))
        .arg("serve")
        .env("LEARNING_RUST_DIR", dir)
        .env("LOG_LEVEL", "warn")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start server");
    {
        let mut stdin = child.stdin.take().unwrap();
        for m in messages {
            writeln!(stdin, "{m}").unwrap();
        }
    }
    let out = child.wait_with_output().expect("server output");
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).expect("JSON line"))
        .filter_map(|v| Some((v.get("id")?.as_u64()?, v)))
        .collect()
}

fn tool_json(response: &Value) -> Value {
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    serde_json::from_str(text).expect("tool output is JSON")
}

fn workspace() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("MENTOR.md"), "# Mentor\nTeach Rust kindly.").unwrap();
    let book = dir.path().join("references/effective-rust");
    std::fs::create_dir_all(&book).unwrap();
    std::fs::write(book.join("01-preface.md"), "# Preface\nHello").unwrap();
    dir
}

#[test]
fn discover_and_lists_on_2026_07_28() {
    let dir = workspace();
    let r = exchange(
        dir.path(),
        &[
            request(1, "server/discover", json!({})),
            request(2, "tools/list", json!({})),
            request(3, "resources/list", json!({})),
            request(4, "prompts/list", json!({})),
            request(5, "prompts/get", json!({ "name": "mentor" })),
            request(
                6,
                "resources/read",
                json!({ "uri": "learning-rust://references/effective-rust/01-preface.md" }),
            ),
        ],
    );

    let discover = &r[&1]["result"];
    assert!(
        discover["supportedVersions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == V2026),
        "{discover}"
    );
    assert_eq!(
        discover["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "learning-rust"
    );
    assert!(discover["capabilities"]["tools"].is_object());

    let tools = &r[&2]["result"];
    assert_eq!(tools["resultType"], "complete");
    let names: Vec<_> = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for name in [
        "start_session",
        "record_review",
        "log_learning",
        "query",
        "edit_flashcard",
        "delete_flashcard",
    ] {
        assert!(names.contains(&name), "missing {name}: {names:?}");
    }
    let delete = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "delete_flashcard")
        .unwrap();
    assert_eq!(delete["annotations"]["destructiveHint"], true);
    assert_eq!(delete["inputSchema"]["required"], json!(["id"]));

    // The flashcard rule is in the schemas that create and edit cards.
    let tool = |name: &str| {
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()
            .clone()
    };
    let rule = "must make sense alone";
    let log = tool("log_learning");
    let new_cards = log["inputSchema"]["properties"]["newFlashcards"]["description"]
        .as_str()
        .unwrap();
    assert!(new_cards.contains(rule), "{new_cards}");
    let edit = tool("edit_flashcard");
    let question = edit["inputSchema"]["properties"]["question"]["description"]
        .as_str()
        .unwrap();
    assert!(question.contains(rule), "{question}");
    let query = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "query")
        .unwrap();
    assert_eq!(query["annotations"]["readOnlyHint"], true);
    assert_eq!(query["inputSchema"]["type"], "object");
    assert!(query["inputSchema"]["properties"]["target"].is_object());

    let resources = &r[&3]["result"];
    assert_eq!(
        resources["resources"][0]["uri"],
        "learning-rust://references/effective-rust/01-preface.md"
    );
    assert_eq!(resources["ttlMs"], 60000);
    assert_eq!(resources["cacheScope"], "private");

    assert_eq!(r[&4]["result"]["prompts"][0]["name"], "mentor");
    assert!(
        r[&5]["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap()
            .contains("Teach Rust kindly")
    );
    assert_eq!(r[&6]["result"]["contents"][0]["text"], "# Preface\nHello");
}

#[test]
fn tool_workflow_and_errors_on_2026_07_28() {
    let dir = workspace();
    let call = |id, name: &str, args: Value| {
        request(id, "tools/call", json!({ "name": name, "arguments": args }))
    };
    let r = exchange(
        dir.path(),
        &[
            call(1, "start_session", json!({})),
            call(
                2,
                "record_review",
                json!({ "type": "concept", "id": "nope", "result": "pass" }),
            ),
            call(3, "query", json!({ "target": "bogus" })),
            request(
                4,
                "resources/read",
                json!({ "uri": "learning-rust://references/effective-rust/missing.md" }),
            ),
            request(
                5,
                "resources/read",
                json!({ "uri": "learning-rust://references/../state.json" }),
            ),
        ],
    );

    let start = tool_json(&r[&1]);
    assert_eq!(start["summary"]["totalConcepts"], 18);
    assert_eq!(
        r[&1]["result"]["structuredContent"]["summary"]["totalConcepts"],
        18
    );
    assert!(dir.path().join("state.json").exists());

    assert_eq!(r[&2]["result"]["isError"], true);
    assert_eq!(tool_json(&r[&2])["code"], "CONCEPT_NOT_FOUND");

    assert_eq!(r[&3]["result"]["isError"], true);
    assert_eq!(tool_json(&r[&3])["code"], "VALIDATION_ERROR");

    // 2026-07-28 uses -32602 for a missing resource.
    assert_eq!(r[&4]["error"]["code"], -32602, "{}", r[&4]);
    assert_eq!(r[&5]["error"]["code"], -32602, "{}", r[&5]);
}

#[test]
fn log_learning_then_review_on_2026_07_28() {
    let dir = workspace();
    let call = |id, name: &str, args: Value| {
        request(id, "tools/call", json!({ "name": name, "arguments": args }))
    };
    let r = exchange(
        dir.path(),
        &[call(
            1,
            "log_learning",
            json!({
                "codebase": "axum",
                "topic": "extractors",
                "summary": "FromRequestParts and FromRequest",
                "conceptsCovered": ["traits-definition-impl-bounds-objects"],
                "newFlashcards": [{ "question": "What does FromRequestParts skip?", "answer": "The body." }]
            }),
        )],
    );
    let logged = tool_json(&r[&1]);
    assert_eq!(logged["conceptsUpdated"], 1);
    let id = logged["flashcardIds"][0].as_str().unwrap().to_string();
    assert!(std::path::Path::new(logged["sessionFile"].as_str().unwrap()).exists());

    let r = exchange(
        dir.path(),
        &[call(
            2,
            "record_review",
            json!({ "type": "flashcard", "id": id, "ease": "normal" }),
        )],
    );
    assert_eq!(tool_json(&r[&2])["interval"], 2);
}

#[test]
fn edit_and_delete_flashcard_on_2026_07_28() {
    let dir = workspace();
    let call = |id, name: &str, args: Value| {
        request(id, "tools/call", json!({ "name": name, "arguments": args }))
    };
    let r = exchange(
        dir.path(),
        &[call(
            1,
            "log_learning",
            json!({
                "codebase": "none",
                "topic": "cards",
                "summary": "two cards",
                "newFlashcards": [
                    { "question": "Keep?", "answer": "Yes." },
                    { "question": "Delete?", "answer": "Yes." }
                ]
            }),
        )],
    );
    let ids = tool_json(&r[&1])["flashcardIds"].clone();
    let (keep, gone) = (ids[0].as_str().unwrap(), ids[1].as_str().unwrap());

    // The server runs the requests of one exchange in parallel, and `query`
    // reads without the lock that writes wait for. So each call that depends
    // on the one before it gets its own exchange.
    let one = |id: u64, name: &str, args: Value| {
        let mut r = exchange(dir.path(), &[call(id, name, args)]);
        r.remove(&id).expect("response")
    };
    let edited = one(
        2,
        "edit_flashcard",
        json!({ "id": keep, "answer": "Still yes." }),
    );
    assert_eq!(tool_json(&edited)["answer"], "Still yes.");
    let deleted = one(3, "delete_flashcard", json!({ "id": gone }));
    assert_eq!(tool_json(&deleted)["deleted"], true);
    let again = one(4, "delete_flashcard", json!({ "id": gone }));
    assert_eq!(again["result"]["isError"], true);
    assert_eq!(tool_json(&again)["code"], "FLASHCARD_NOT_FOUND");
    let empty_edit = one(5, "edit_flashcard", json!({ "id": keep }));
    assert_eq!(empty_edit["result"]["isError"], true);
    assert_eq!(tool_json(&empty_edit)["code"], "VALIDATION_ERROR");
    let list = tool_json(&one(6, "query", json!({ "target": "flashcards" })));
    assert_eq!(list["total"], 1);
    assert_eq!(list["items"][0]["question"], "Keep?");
    assert_eq!(list["items"][0]["answer"], "Still yes.");
}

#[test]
fn legacy_initialize_handshake_still_works() {
    let dir = workspace();
    let r = exchange(
        dir.path(),
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "old-client", "version": "0.1.0" }
            }}),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": "query", "arguments": { "target": "summary" }
            }}),
        ],
    );
    assert_eq!(r[&1]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(r[&1]["result"]["serverInfo"]["name"], "learning-rust");
    let instructions = r[&1]["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("must make sense alone"),
        "{instructions}"
    );
    assert!(
        instructions.contains("compile every exercise"),
        "{instructions}"
    );
    assert_eq!(tool_json(&r[&2])["concepts"]["total"], 18);
}
