#!/usr/bin/env python3
"""End-to-end flat v0.2 memory-stdio contract tests."""
import argparse
import hashlib
import hmac
import inspect
import types
import json
import os
import struct
import subprocess
import sys
import tempfile
import uuid


def digest(w, s, c, p, m):
    value = {"work_item_id": w, "session_id": s, "content": c,
             "provenance": p, "metadata": m}
    raw = json.dumps(value, sort_keys=True, separators=(",", ":"),
                     ensure_ascii=False).encode("utf-8")
    return hashlib.sha256(raw).hexdigest()


CAPABILITY_KEY = b"0123456789abcdef0123456789abcdef"


def _put_string(value):
    encoded = value.encode("utf-8")
    return struct.pack(">Q", len(encoded)) + encoded


def _put_strings(values):
    return struct.pack(">Q", len(values)) + b"".join(
        _put_string(value) for value in values)


def signed_capability(work_item_id, session_id, operations=None):
    capability = {
        "capability_id": "cap-e2e-" + str(uuid.uuid4()),
        "issuer": "SO",
        "audience": "ma.memory-adapter",
        "subject": "so-ma-e2e",
        "role": "Worker",
        "work_item_ids": [work_item_id],
        "session_ids": [session_id],
        "operations": operations if operations is not None else ["memory.retrieve"],
        "expires_at": 4102444800,
        "max_spawn_depth": 0,
        "current_spawn_depth": 0,
    }
    message = (b"MA-CAPABILITY-V1\0" +
               b"".join(_put_string(capability[field]) for field in
                       ("capability_id", "issuer", "audience", "subject", "role")) +
               _put_strings(capability["work_item_ids"]) +
               _put_strings(capability["session_ids"]) +
               _put_strings(capability["operations"]) +
               struct.pack(">QBB", capability["expires_at"], 0, 0))
    capability["signature"] = hmac.new(
        CAPABILITY_KEY, message, hashlib.sha256).hexdigest()
    return capability


def call_ma(binary, db, op, payload, capability=None, key_file=None):
    req = {"contract_version": "0.2", "request_id": str(uuid.uuid4()),
           "operation": op, "payload": payload}
    env = os.environ.copy()
    env.pop("MA_REQUIRE_CAPABILITY", None)
    env.pop("MA_CAPABILITY_KEY_FILE", None)
    command = [binary, "--db", db]
    if key_file is not None:
        command.extend(["--capability-key-file", key_file])
    if capability is not None:
        req["capability"] = capability
    result = subprocess.run(
        command, input=json.dumps(req, ensure_ascii=False) + "\n",
        text=True, capture_output=True, env=env, check=False)
    assert result.returncode == 0, result.stderr
    return json.loads(result.stdout.splitlines()[0])


def context():
    return ("wi_" + str(uuid.uuid4()), "session-" + str(uuid.uuid4()),
            {"source_type": "execution_result", "source_id": "run-e2e",
             "captured_at": "2026-11-30T12:00:00Z"})


def payload(w, s, c, p, key=None, d=None, metadata=None):
    result = {"work_item_id": w, "session_id": s, "content": c,
              "provenance": p}
    if metadata is not None:
        result["metadata"] = metadata
    if key is not None:
        result["idempotency_key"] = key
    if d is not None:
        result["payload_digest"] = d
    return result


def status(binary, db, w, s, key, d, capability_key_file):
    return call_ma(binary, db, "get_store_status", {
        "work_item_id": w, "session_id": s,
        "idempotency_key": key, "payload_digest": d},
        capability=signed_capability(w, s), key_file=capability_key_file)


def run(binary, db, so_repo):
    capability_key_file = db + ".capability-key"
    with open(capability_key_file, "wb") as key_file:
        key_file.write(CAPABILITY_KEY)
    if os.name == "posix":
        os.chmod(capability_key_file, 0o600)
    vectors = [
        ("wi-001", "session-ascii-001", "Deploy completed successfully.",
         {"source_type": "execution_result", "source_id": "run-001",
          "captured_at": "2026-11-30T10:00:00Z"},
         {"attempt": 1, "environment": "staging"},
         "7a43a89b412497df045058a9f8dced8617514d63ad6580f06f9b350793a18aca"),
        ("wi-中文-002", "session-zh-002", "已完成跨仓同步与验证。",
         {"source_type": "user_instruction", "source_id": "指令-002",
          "captured_at": "2026-11-30T10:01:00Z"},
         {"说明": "确保 UTF-8 编码", "语言": "简体中文"},
         "f7c4be01611aad49c59a8bb1234299ab04cfd4d364b56bf3f499735e80df0f23"),
        ("wi-nested-003", "session-nested-003",
         "Nested metadata canonicalization test.",
         {"source_type": "external_reference", "source_id": "spec-003",
          "captured_at": "2026-11-30T10:02:00Z"},
         {"checks": [{"name": "digest", "passed": True},
                     {"name": "receipt", "passed": False}],
          "labels": ["storage", "consistency", "v0.2"],
          "retry": {"count": 2, "enabled": True}},
         "8fdc0ffa0934e17daa81a074d0eb013e85e549183961bc56eb208f33c5eb1160"),
    ]
    for w, s, c, p, m, expected in vectors:
        assert digest(w, s, c, p, m) == expected
    print("PASS T01")

    w, s, p = context()
    c, key = "E2E persisted content", str(uuid.uuid4())
    # Legacy flat retrieval intentionally exposes only explicitly public
    # metadata. Keep the E2E fixture eligible without weakening that guard.
    public_metadata = {"confidentiality_level": "public"}
    d = digest(w, s, c, p, public_metadata)
    assert status(binary, db, w, s, "unknown", d, capability_key_file)["result"]["status"] == "NOT_FOUND"
    print("PASS T02")

    first = call_ma(binary, db, "store", payload(w, s, c, p, key, d,
                                                    public_metadata))
    assert first["ok"] and first["result"]["memory_id"]
    mid = first["result"]["memory_id"]
    st = status(binary, db, w, s, key, d, capability_key_file)
    assert st["result"]["status"] == "PERSISTED"
    assert st["result"]["memory_id"] == mid and st["result"]["payload_digest"] == d
    print("PASS T03")

    replay = call_ma(binary, db, "store", payload(w, s, c, p, key, d,
                                                     public_metadata))
    assert replay["result"]["memory_id"] == mid
    assert status(binary, db, w, s, key, d, capability_key_file)["result"]["status"] == "PERSISTED"
    print("PASS T04")

    other = "different content"
    od = digest(w, s, other, p, public_metadata)
    conflict = call_ma(binary, db, "store", payload(w, s, other, p, key, od,
                                                       public_metadata))
    assert not conflict["ok"] and conflict["error"]["code"] == "IDEMPOTENCY_CONFLICT"
    st = status(binary, db, w, s, key, od, capability_key_file)
    assert st["ok"] and st["result"]["status"] == "IDEMPOTENCY_CONFLICT"
    print("PASS T05")

    w2 = "wi_" + str(uuid.uuid4())
    d2 = digest(w2, s, c, p, public_metadata)
    second = call_ma(binary, db, "store", payload(w2, s, c, p, key, d2,
                                                     public_metadata))
    assert second["ok"] and second["result"]["memory_id"] != mid
    scoped_status = status(binary, db, w2, s, key, d2, capability_key_file)
    assert scoped_status["result"]["status"] == "PERSISTED"
    assert scoped_status["result"]["memory_id"] == second["result"]["memory_id"]
    assert "content" not in scoped_status["result"]
    cross_work_item_status = status(binary, db, "wi_" + str(uuid.uuid4()), s, key, d2, capability_key_file)
    assert cross_work_item_status["result"]["status"] == "NOT_FOUND"
    cross_session_status = status(binary, db, w2, "other-session", key, d2, capability_key_file)
    assert cross_session_status["result"]["status"] == "NOT_FOUND"
    print("PASS T06")

    found = call_ma(binary, db, "retrieve", {
        "work_item_id": w, "session_id": s, "query": c, "limit": 5})
    assert any(x.get("content") == c for x in found["result"]["entries"])
    w3 = "wi_" + str(uuid.uuid4())
    absent = call_ma(binary, db, "retrieve", {
        "work_item_id": w3, "session_id": s, "query": c, "limit": 5})
    assert not any(x.get("content") == c for x in absent["result"]["entries"])
    print("PASS T07")

    if so_repo:
        sys.path.insert(0, so_repo)
        from src.session_ops.memory_adapter_client import (
            CLIENT_OPERATIONS_BY_VERSION,
            MemoryAdapterClient,
            MemoryProvenance,
        )
        client_command = [binary, "--db", db]
        client_kwargs = {
            "contract_version": "0.2",
            "timeout_seconds": 20,
        }
        client_params = inspect.signature(
            MemoryAdapterClient.__init__).parameters
        capability_enabled = "capability_signer" in client_params
        if capability_enabled:
            client_command.extend([
                "--capability-key-file", capability_key_file,
            ])

            def capability_snapshot_provider(
                    work_item_id, session_id, operation,
                    current_spawn_depth):
                return types.SimpleNamespace(
                    work_item_id=work_item_id,
                    session_id=session_id)

            def capability_signer(
                    snapshot, operation, current_spawn_depth, ttl_seconds):
                return signed_capability(
                    snapshot.work_item_id, snapshot.session_id,
                    operations=[operation])

            client_kwargs.update(
                capability_enabled=True,
                capability_signer=capability_signer,
                capability_snapshot_provider=capability_snapshot_provider,
            )
        prov = MemoryProvenance(
            source_type="execution_result", source_id="e2e-client",
            captured_at="2026-11-30T12:00:00Z")
        if "get_store_status" in CLIENT_OPERATIONS_BY_VERSION.get("0.2", ()):
            status_client = MemoryAdapterClient(client_command, **client_kwargs)
            client_status = status_client.get_store_status(
                work_item_id=w, session_id=s, idempotency_key=key,
                payload_digest=d)
            assert client_status.status == "PERSISTED"
            assert client_status.memory_id == mid
            missing_status = status_client.get_store_status(
                work_item_id=w, session_id=s, idempotency_key="unknown",
                payload_digest=d)
            assert missing_status.status == "NOT_FOUND"
        client = MemoryAdapterClient(
            [binary, "--db", db], contract_version="0.2",
            timeout_seconds=20)
        client.store(
            work_item_id=w, session_id=s, content="client integration",
            provenance=prov, metadata={"confidentiality_level": "public"})
        entries = client.retrieve(
            work_item_id=w, session_id=s, query="client integration", limit=5)
        assert any(getattr(x, "content", None) == "client integration"
                   for x in entries.entries)
    else:
        cw, cs, cp = context()
        cc = "UTF-8 集成验证"
        cd = digest(cw, cs, cc, cp, public_metadata)
        saved = call_ma(binary, db, "store", payload(cw, cs, cc, cp,
                                                       "utf8-e2e", cd,
                                                       public_metadata))
        assert saved["ok"]
        entries = call_ma(binary, db, "retrieve", {
            "work_item_id": cw, "session_id": cs, "query": cc, "limit": 5})
        assert any(x.get("content") == cc for x in entries["result"]["entries"])
    print("PASS T08")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/memory-stdio")
    parser.add_argument("--so-repo")
    args = parser.parse_args()
    binary = os.path.abspath(args.binary)
    assert os.path.isfile(binary), binary
    with tempfile.TemporaryDirectory(prefix="so-ma-v02-") as directory:
        run(binary, os.path.join(directory, "e2e.sqlite3"), args.so_repo)


if __name__ == "__main__":
    main()
