use serde_json::{json, Map, Value};
use std::io::Write;
use std::process::{Command, Stdio};
use uuid::Uuid;

struct TempDb(String);

impl TempDb {
    fn new() -> Self {
        Self(format!(
            "{}/ma-flat-v02-{}.db",
            std::env::temp_dir().display(),
            Uuid::new_v4()
        ))
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(format!("{}-wal", self.0));
        let _ = std::fs::remove_file(format!("{}-shm", self.0));
    }
}

fn request(db: &str, operation: &str, payload: Value) -> Value {
    let req = json!({
        "contract_version": "0.2",
        "request_id": Uuid::new_v4().to_string(),
        "operation": operation,
        "payload": payload
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_memory-stdio"))
        .args(["--db", db])
        .env_remove("MA_REQUIRE_CAPABILITY")
        .env_remove("MA_CAPABILITY_KEY_FILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{req}").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(output.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap()
}

fn context() -> (String, String, Value) {
    (
        format!("wi_{}", Uuid::new_v4()),
        format!("session_{}", Uuid::new_v4()),
        json!({
            "source_type": "execution_result",
            "source_id": "t1",
            "captured_at": "2026-11-30T12:00:00Z"
        }),
    )
}

fn digest(wid: &str, sid: &str, content: &str, prov: &Value) -> String {
    ai_memory_adapter::storage::compute_flat_v02_payload_digest(
        wid,
        sid,
        content,
        prov,
        &Map::new(),
    )
    .unwrap()
}

fn store(
    db: &str,
    wid: &str,
    sid: &str,
    content: &str,
    prov: &Value,
    key: Option<&str>,
    dig: Option<&str>,
) -> Value {
    let mut payload = json!({
        "work_item_id": wid,
        "session_id": sid,
        "content": content,
        "provenance": prov
    });
    if let Some(key) = key {
        payload["idempotency_key"] = json!(key);
    }
    if let Some(dig) = dig {
        payload["payload_digest"] = json!(dig);
    }
    request(db, "store", payload)
}

#[test]
fn flat_v02_store_status_persisted_not_found_and_restart_replay() {
    let db = TempDb::new();
    let (wid, sid, prov) = context();
    let key = Uuid::new_v4().to_string();
    let content = "restart replay content";
    let dig = digest(&wid, &sid, content, &prov);

    let missing = request(
        &db.0,
        "get_store_status",
        json!({
            "work_item_id": wid, "session_id": sid,
            "idempotency_key": "unknown", "payload_digest": dig
        }),
    );
    assert_eq!(missing["result"]["status"], "NOT_FOUND");

    let first = store(&db.0, &wid, &sid, content, &prov, Some(&key), Some(&dig));
    assert_eq!(first["ok"], true);
    let id = first["result"]["memory_id"].as_str().unwrap();

    let status = request(
        &db.0,
        "get_store_status",
        json!({
            "work_item_id": wid, "session_id": sid,
            "idempotency_key": key, "payload_digest": dig
        }),
    );
    assert_eq!(status["result"]["status"], "PERSISTED");
    assert_eq!(status["result"]["memory_id"], id);
    assert_eq!(status["result"]["payload_digest"], dig);

    let replay = store(&db.0, &wid, &sid, content, &prov, Some(&key), Some(&dig));
    assert_eq!(replay["result"]["memory_id"], id);
}

#[test]
fn flat_v02_idempotency_conflict_on_store_and_status() {
    let db = TempDb::new();
    let (wid, sid, prov) = context();
    let key = Uuid::new_v4().to_string();
    let a = "content A";
    let b = "content B";
    let da = digest(&wid, &sid, a, &prov);
    let db_digest = digest(&wid, &sid, b, &prov);

    assert_eq!(
        store(&db.0, &wid, &sid, a, &prov, Some(&key), Some(&da))["ok"],
        true
    );
    let conflict = store(&db.0, &wid, &sid, b, &prov, Some(&key), Some(&db_digest));
    assert_eq!(conflict["ok"], false);
    assert_eq!(conflict["error"]["code"], "IDEMPOTENCY_CONFLICT");

    let status = request(
        &db.0,
        "get_store_status",
        json!({
            "work_item_id": wid, "session_id": sid,
            "idempotency_key": key, "payload_digest": db_digest
        }),
    );
    assert_eq!(status["ok"], true);
    assert_eq!(status["result"]["status"], "IDEMPOTENCY_CONFLICT");
}

#[test]
fn flat_v02_store_without_idempotency_and_retrieve() {
    let db = TempDb::new();
    let (wid, sid, prov) = context();
    let content = "retrievable flat v02 content";
    let stored = store(&db.0, &wid, &sid, content, &prov, None, None);
    assert_eq!(stored["ok"], true);

    let result = request(
        &db.0,
        "retrieve",
        json!({
            "work_item_id": wid, "session_id": sid, "query": content, "limit": 5
        }),
    );
    assert_eq!(result["ok"], true);
    assert!(result["result"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["content"] == content));
}

#[test]
fn flat_v02_scope_isolation_for_idempotency_key() {
    let db = TempDb::new();
    let (wid, sid, prov) = context();
    let other_wid = format!("wi_{}", Uuid::new_v4());
    let key = Uuid::new_v4().to_string();
    let content = "scope isolation content";
    let first_digest = digest(&wid, &sid, content, &prov);
    let second_digest = digest(&other_wid, &sid, content, &prov);

    let first = store(
        &db.0,
        &wid,
        &sid,
        content,
        &prov,
        Some(&key),
        Some(&first_digest),
    );
    let second = store(
        &db.0,
        &other_wid,
        &sid,
        content,
        &prov,
        Some(&key),
        Some(&second_digest),
    );
    assert_eq!(first["ok"], true);
    assert_eq!(second["ok"], true);
    assert_ne!(first["result"]["memory_id"], second["result"]["memory_id"]);
}
