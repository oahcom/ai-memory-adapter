from __future__ import annotations

import json
import tempfile
import unittest
from dataclasses import asdict
from pathlib import Path

import anti_pattern_check as checker


class AntiPatternCheckerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def write(self, relative: str, content: str) -> Path:
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def ids(self, findings):
        return [finding.id for finding in findings]

    def test_dead_const_detected(self):
        self.write("src/convergence.rs", "pub const REPEATED_FINGERPRINT_LIMIT: usize = 4;\n")
        findings = checker.scan(self.root)
        self.assertEqual(self.ids(findings), ["AP-UNREACHABLE/dead-const"])
        self.assertEqual(findings[0].severity, "MAJOR")

    def test_dead_const_capture_group_line_is_correct(self):
        self.write("src/convergence.rs", "\n    pub const UNUSED_LIMIT: usize = 4;\n")
        finding = checker.scan(self.root)[0]
        self.assertEqual(finding.line, 2)

    def test_lifetimes_are_not_masked_as_character_literals(self):
        source = (
            "pub struct ContextCompiler<'a> {\n"
            "    store: &'a StructuredMemoryStore,\n"
            "    pub fn new(store: &'a StructuredMemoryStore) -> Self {\n"
            "        Self { store }\n"
            "    }\n"
            "    pub fn compile(&self, request: Request) {\n"
            "        request.max_chars.min(MAX_CONTEXT_CHARS);\n"
            "    }\n"
            "}\n"
        )
        masked = checker._mask_rust(source)
        self.assertEqual(len(source), len(masked))
        self.assertIn("ContextCompiler<", masked)
        self.assertIn("request.max_chars.min(MAX_CONTEXT_CHARS)", masked)
        self.assertIn("&'a StructuredMemoryStore", masked)

    def test_same_file_code_reference_is_not_reported(self):
        self.write(
            "src/context/compile.rs",
            "pub const MAX_CONTEXT_CHARS: usize = 65536;\n"
            "fn compile(request: Request) { "
            "let _ = request.max_chars.min(MAX_CONTEXT_CHARS); }\n",
        )
        self.assertEqual(checker.scan(self.root), [])

    def test_format_capture_is_notice_low(self):
        self.write(
            "src/loop_driver.rs",
            'pub const DIGEST_PREFIX: &str = "sha256-v2";\n'
            'fn digest(x: &str) { let _ = format!("{DIGEST_PREFIX}:{x}"); }\n',
        )
        findings = checker.scan(self.root)
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0].severity, "NOTICE")
        self.assertEqual(findings[0].confidence, "low")
        self.assertIn("string/macro", findings[0].message)

    def test_cross_file_code_reference_is_not_reported(self):
        self.write("src/a.rs", "pub const USED_LIMIT: usize = 4;\n")
        self.write("src/b.rs", "fn limit() { let _ = USED_LIMIT; }\n")
        self.assertEqual(checker.scan(self.root), [])

    def test_dead_const_in_comment_does_not_count_as_use(self):
        self.write("src/a.rs", "const UNUSED_LIMIT: usize = 4;\n")
        self.write("src/b.rs", "// UNUSED_LIMIT is obsolete\n")
        self.assertEqual(len(checker.scan(self.root)), 1)

    def test_dead_const_in_string_does_not_count_as_code_use(self):
        self.write("src/a.rs", "const UNUSED_LIMIT: usize = 4;\n")
        self.write(
            "src/b.rs",
            'pub fn text() -> &\'static str { "UNUSED_LIMIT" }\n',
        )
        findings = checker.scan(self.root)
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0].severity, "NOTICE")
        self.assertEqual(findings[0].confidence, "low")

    def test_cfg_test_module_reference_is_excluded(self):
        self.write(
            "src/a.rs",
            "const UNUSED_LIMIT: usize = 4;\n"
            "#[cfg(test)] mod tests { "
            "fn test() { let _ = UNUSED_LIMIT; } }\n",
        )
        self.assertEqual(len(checker.scan(self.root)), 1)

    def test_dead_enum_variant_detected(self):
        self.write(
            "src/review_context.rs",
            """
pub enum RecordKind { Finding, AntiPattern }

fn is_allowed_reviewer_finding(kind: RecordKind) -> bool {
    matches!(kind, RecordKind::Finding)
}
""",
        )
        findings = checker.scan(self.root)
        enum_findings = [f for f in findings if f.id.endswith("dead-enum-variant")]
        self.assertEqual(len(enum_findings), 1)
        self.assertIn("RecordKind::AntiPattern", enum_findings[0].message)
        self.assertEqual(enum_findings[0].severity, "MAJOR")

    def test_same_line_enum_variants_are_not_deduplicated(self):
        items = checker._deduplicate([
            checker.Finding(
                "AP-UNREACHABLE/dead-enum-variant", "src/review_context.rs",
                1, "MAJOR", "high", "RecordKind::Finding",
            ),
            checker.Finding(
                "AP-UNREACHABLE/dead-enum-variant", "src/review_context.rs",
                1, "MAJOR", "high", "RecordKind::AntiPattern",
            ),
        ])
        self.assertEqual(len(items), 2)

    def test_enum_variant_with_explicit_allow_is_not_reported(self):
        self.write(
            "src/review_context.rs",
            """
pub enum RecordKind { Finding, AntiPattern }
fn is_allowed_reviewer_finding(kind: RecordKind) -> bool {
    matches!(kind, RecordKind::Finding | RecordKind::AntiPattern)
}
""",
        )
        self.assertFalse(any("dead-enum-variant" in x.id for x in checker.scan(self.root)))

    def test_enum_variant_without_filter_is_not_reported(self):
        self.write("src/review_context.rs", "pub enum RecordKind { Finding, AntiPattern }\n")
        self.assertFalse(any("dead-enum-variant" in x.id for x in checker.scan(self.root)))

    def test_serde_style_enum_is_not_lexically_classified_as_dead(self):
        self.write(
            "src/review_context.rs",
            """
#[derive(serde::Deserialize)]
pub enum ProcessingState { Running, Complete }
""",
        )
        self.assertFalse(any("dead-enum-variant" in x.id for x in checker.scan(self.root)))

    def test_adapter_error_variants_are_not_reported(self):
        self.write("src/adapter/error.rs", "pub enum AdapterError { Storage, Validation }\n")
        self.assertFalse(any("dead-enum-variant" in x.id for x in checker.scan(self.root)))

    def test_dead_migration_path_detects_attribute_call(self):
        self.write(
            "scripts/workitem_scheduler.py",
            """
def load_state(self):
    self._migrate_state()
    atomic_write()
""",
        )
        findings = checker.scan(self.root)
        self.assertEqual(self.ids(findings), ["AP-UNREACHABLE/dead-migration-path"])
        self.assertEqual(findings[0].severity, "MAJOR")

    def test_migration_path_line_uses_call_line(self):
        self.write(
            "scripts/workitem_scheduler.py",
            """
def load_state(self):
    prepare()
    self._migrate_state()
    atomic_write()
""",
        )
        finding = checker.scan(self.root)[0]
        self.assertEqual(finding.line, 4)

    def test_migration_without_persistence_is_not_reported(self):
        self.write(
            "scripts/workitem_scheduler.py",
            "def load_state(self):\n    self._migrate_state()\n",
        )
        self.assertEqual(checker.scan(self.root), [])

    def test_persistence_without_migration_is_not_reported(self):
        self.write(
            "scripts/workitem_scheduler.py",
            "def load_state(self):\n    atomic_write()\n",
        )
        self.assertEqual(checker.scan(self.root), [])

    def test_nested_tuple_loop_targets_are_not_flagged(self):
        self.write(
            "scripts/check_write_overlap.py",
            """
for index, left in enumerate(active_writers):
    for left_path in left.paths:
        print(index, left.repo.casefold(), left_path)
""",
        )
        self.assertEqual(checker.scan(self.root), [])

    def test_scheduler_item_loop_targets_are_not_flagged(self):
        self.write(
            "scripts/workitem_scheduler.py",
            """
for item in items:
    print(item["depends_on"])
    print(item["id"])
""",
        )
        self.assertEqual(checker.scan(self.root), [])

    def test_ordinary_for_loop_is_not_reported(self):
        self.write(
            "scripts/workitem_scheduler.py",
            "for item in items:\n    consume(item)\n",
        )
        self.assertEqual(checker.scan(self.root), [])

    def test_contract_detects_ddl_string_literal(self):
        self.write(
            "docs/review/anti-patterns.md",
            "The must-not-constraint rule forbids "
            "UNIQUE(work_item_id, content_hash).\n",
        )
        self.write(
            "src/storage/sqlite.rs",
            'sqlx::query("CREATE TABLE engineering_memories '
            '(UNIQUE(work_item_id, content_hash))");\n',
        )
        findings = checker.scan(self.root)
        self.assertEqual(
            self.ids(findings),
            ["AP-CONTRACT-DRIFT/must-not-constraint"],
        )
        self.assertEqual(findings[0].severity, "BLOCKER")

    def test_contract_drift_uses_original_source_line_numbers(self):
        self.write("docs/review/anti-patterns.md", "must-not-constraint\n")
        self.write(
            "src/storage/sqlite.rs",
            'let a = "unrelated";\n'
            'sqlx::query("CREATE TABLE t (\n'
            '  UNIQUE(work_item_id, content_hash)\n'
            ')");\n',
        )
        finding = checker.scan(self.root)[0]
        self.assertEqual(finding.line, 3)

    def test_contract_ignores_unique_outside_create_table(self):
        self.write("docs/review/anti-patterns.md", "must-not-constraint\n")
        self.write(
            "src/storage/sqlite.rs",
            'let sql = "SELECT UNIQUE(work_item_id, content_hash)";\n',
        )
        self.assertEqual(checker.scan(self.root), [])

    def test_contract_ignores_commented_ddl(self):
        self.write("docs/review/anti-patterns.md", "must-not-constraint\n")
        self.write(
            "src/storage/sqlite.rs",
            '// sqlx::query("CREATE TABLE t '
            '(UNIQUE(work_item_id, content_hash))");\n',
        )
        self.assertEqual(checker.scan(self.root), [])

    def test_json_schema_and_finding_keys_are_exact(self):
        finding = checker.Finding(
            "AP-TEST/example", "src/example.rs", 1, "NOTICE", "low", "example"
        )
        payload = {
            "schema": checker.SCHEMA,
            "root": str(self.root.resolve()),
            "total_findings": 1,
            "truncated": False,
            "summary": checker._summary([finding]),
            "findings": [asdict(finding)],
        }
        self.assertEqual(
            set(payload),
            {"schema", "root", "total_findings", "truncated", "summary", "findings"},
        )
        self.assertEqual(
            set(payload["findings"][0]),
            {"id", "file", "line", "severity", "confidence", "message"},
        )
        self.assertEqual(
            set(payload["summary"]),
            {"BLOCKER", "MAJOR", "NOTICE"},
        )
        self.assertEqual(json.loads(json.dumps(payload))["schema"], checker.SCHEMA)

    def test_default_cli_exit_is_zero_with_findings(self):
        self.write("src/example.rs", "const UNUSED_LIMIT: usize = 1;\n")
        self.assertEqual(checker.main(["--root", str(self.root)]), 0)

    def test_strict_cli_exit_is_one_with_findings(self):
        self.write("src/example.rs", "const UNUSED_LIMIT: usize = 1;\n")
        self.assertEqual(checker.main(["--root", str(self.root), "--strict"]), 1)

    # AP-ERROR-RELABEL: positive and negative cases.

    def test_error_relabel_detects_map_err_to_mismatch(self):
        self.write(
            "src/review_verdict.rs",
            """
fn verify() {
    verify_context_hash().map_err(|_| ReviewVerdictError::ContextHashMismatch);
}
""",
        )
        findings = checker.scan(self.root)
        relabel = [f for f in findings if f.id.endswith("error-relabel")]
        self.assertEqual(len(relabel), 1)
        self.assertEqual(relabel[0].id, "AP-ERROR-RELABEL/error-relabel")
        self.assertEqual(relabel[0].severity, "MAJOR")

    def test_error_relabel_ignores_map_err_to_storage(self):
        self.write(
            "src/storage.rs",
            """
fn store() {
    write().map_err(|_| StorageError::Storage("write failed"));
}
""",
        )
        self.assertFalse(any(
            f.id.endswith("error-relabel") for f in checker.scan(self.root)
        ))

    def test_error_relabel_ignores_python_value_error_from_original(self):
        self.write(
            "scripts/handler.py",
            """
def run():
    try:
        operation()
    except X as exc:
        raise ValueError("invalid input") from exc
""",
        )
        self.assertFalse(any(
            f.id.endswith("error-relabel") for f in checker.scan(self.root)
        ))

    # AP-STALE-SNAPSHOT: workflow-only mutable-field authority checks.

    def test_event_payload_mutable_body_without_api_is_reported(self):
        self.write(
            ".github/workflows/review.yml",
            "steps:\n"
            "  - run: echo '${{ github.event.pull_request.body }}'\n",
        )
        findings = checker.scan(self.root)
        stale = [f for f in findings if f.id.endswith("event-payload-authority")]
        self.assertEqual(len(stale), 1)
        self.assertEqual(stale[0].id, "AP-STALE-SNAPSHOT/event-payload-authority")
        self.assertEqual(stale[0].severity, "MAJOR")

    def test_event_payload_mutable_body_with_gh_api_is_not_reported(self):
        self.write(
            ".github/workflows/review.yml",
            "steps:\n"
            "  - run: echo '${{ github.event.pull_request.body }}'\n"
            "  - run: gh api repos/${OWNER}/${REPO}/pulls/${NUMBER}\n",
        )
        self.assertFalse(any(
            f.id.endswith("event-payload-authority")
            for f in checker.scan(self.root)
        ))

    def test_event_payload_identity_fields_are_not_reported(self):
        self.write(
            ".github/workflows/convergence-capture.yml",
            "run_id: ${{ github.event.workflow_run.id }}\n"
            "number: ${{ github.event.workflow_run.pull_requests[0].number }}\n",
        )
        self.assertFalse(any(
            f.id.endswith("event-payload-authority")
            for f in checker.scan(self.root)
        ))

    def test_event_payload_string_outside_workflows_is_not_reported(self):
        self.write(
            "scripts/read_event.py",
            'payload = "${{ github.event.pull_request.body }}"\n',
        )
        self.assertFalse(any(
            f.id.endswith("event-payload-authority")
            for f in checker.scan(self.root)
        ))

    # AP-UNREACHABLE/single-iteration-loop: narrow range-loop heuristic.

    def test_single_iteration_loop_detects_unused_range_retry_target(self):
        self.write(
            "scripts/retry.py",
            """
def save():
    for _ in range(CAS_RETRIES):
        raise RuntimeError("failed")
        return
""",
        )
        findings = checker.scan(self.root)
        loops = [f for f in findings if f.id.endswith("single-iteration-loop")]
        self.assertEqual(len(loops), 1)
        self.assertEqual(loops[0].id, "AP-UNREACHABLE/single-iteration-loop")
        self.assertEqual(loops[0].severity, "MAJOR")

    def test_single_iteration_loop_ignores_loop_with_continue(self):
        self.write(
            "scripts/retry.py",
            """
for attempt in range(CAS_RETRIES):
    if retryable():
        continue
    raise RuntimeError("failed")
""",
        )
        self.assertFalse(any(
            f.id.endswith("single-iteration-loop") for f in checker.scan(self.root)
        ))

    def test_single_iteration_loop_ignores_iterable_loop(self):
        self.write(
            "scripts/retry.py",
            """
for item in items:
    consume(item)
""",
        )
        self.assertFalse(any(
            f.id.endswith("single-iteration-loop") for f in checker.scan(self.root)
        ))

    def test_single_iteration_loop_ignores_enumerate_tuple_loop(self):
        self.write(
            "scripts/retry.py",
            """
for index, left in enumerate(active_writers):
    consume(index, left)
""",
        )
        self.assertFalse(any(
            f.id.endswith("single-iteration-loop") for f in checker.scan(self.root)
        ))

    def test_external_test_files_do_not_mask_dead_constants(self):
        self.write(
            "src/production.rs",
            "pub const UNUSED_PRODUCTION_LIMIT: usize = 4;\n",
        )
        test_files = (
            "src/storage/tests.rs",
            "src/storage/tests_a.rs",
            "src/storage/test_support.rs",
            "src/storage/test_support_api.rs",
        )
        for index, relative in enumerate(test_files):
            self.write(
                relative,
                "fn test() { let _ = UNUSED_PRODUCTION_LIMIT; }\n"
                f"const TEST_ONLY_UNUSED_{index}: usize = {index};\n",
            )

        self.write(
            "src/storage/structured.rs",
            "#[cfg(test)] mod custom_suite;\n",
        )
        self.write(
            "src/storage/structured/custom_suite.rs",
            "fn test() { let _ = UNUSED_PRODUCTION_LIMIT; }\n"
            "const CUSTOM_SUITE_UNUSED: usize = 1;\n",
        )

        findings = [
            finding for finding in checker.scan(self.root)
            if finding.id == "AP-UNREACHABLE/dead-const"
        ]
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0].file, "src/production.rs")
        self.assertIn("UNUSED_PRODUCTION_LIMIT", findings[0].message)

    def test_external_path_cfg_test_module_is_excluded(self):
        self.write(
            "src/lib.rs",
            '#[cfg(test)] #[path = "custom/verification.rs"] '
            "mod custom_suite;\n",
        )
        self.write(
            "src/production.rs",
            "pub const UNUSED_PRODUCTION_LIMIT: usize = 4;\n",
        )
        self.write(
            "src/custom/verification.rs",
            "fn test() { let _ = UNUSED_PRODUCTION_LIMIT; }\n"
            "const CUSTOM_TEST_UNUSED: usize = 1;\n",
        )

        findings = [
            finding for finding in checker.scan(self.root)
            if finding.id == "AP-UNREACHABLE/dead-const"
        ]
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0].file, "src/production.rs")

    def test_external_test_files_are_excluded_from_rust_file_discovery(self):
        paths = (
            "src/storage/structured/tests_a.rs",
            "src/storage/tests.rs",
            "src/storage/test_support.rs",
            "src/storage/test_support_api.rs",
        )
        for relative in paths:
            self.write(relative, "const TEST_ONLY_UNUSED: usize = 1;\n")

        discovered = {
            path.relative_to(self.root).as_posix()
            for path in checker._rust_files(self.root)
        }
        for relative in paths:
            self.assertNotIn(relative, discovered)

    def test_contract_ignores_external_test_and_support_ddl(self):
        self.write("docs/review/anti-patterns.md", "must-not-constraint\n")
        external_paths = (
            "src/storage/structured/tests_a.rs",
            "src/storage/tests.rs",
            "src/storage/test_support.rs",
        )
        for relative in external_paths:
            self.write(
                relative,
                'const SQL: &str = "CREATE TABLE t '
                '(UNIQUE(work_item_id, content_hash))";\n',
            )

        self.write(
            "src/storage/structured/schema.rs",
            'const SQL: &str = "CREATE TABLE production_table '
            '(UNIQUE(work_item_id, content_hash))";\n',
        )

        findings = [
            finding for finding in checker.scan(self.root)
            if finding.id == "AP-CONTRACT-DRIFT/must-not-constraint"
        ]
        self.assertEqual(len(findings), 1)
        self.assertEqual(
            findings[0].file,
            "src/storage/structured/schema.rs",
        )

    def test_contract_ignores_inline_cfg_test_module_ddl(self):
        self.write("docs/review/anti-patterns.md", "must-not-constraint\n")
        self.write(
            "src/storage/sqlite.rs",
            'const PRODUCTION_SQL: &str = "CREATE TABLE production_table '
            '(id INTEGER PRIMARY KEY)";\n'
            "#[cfg(test)]\n"
            "mod tests {\n"
            '    const TEST_SQL: &str = "CREATE TABLE test_table '
            '(UNIQUE(work_item_id, content_hash))";\n'
            "}\n",
        )
        findings = [
            finding for finding in checker.scan(self.root)
            if finding.id == "AP-CONTRACT-DRIFT/must-not-constraint"
        ]
        self.assertEqual(findings, [])

    def test_contract_still_scans_production_ddl_with_inline_test_module(self):
        self.write("docs/review/anti-patterns.md", "must-not-constraint\n")
        self.write(
            "src/storage/sqlite.rs",
            'const PRODUCTION_SQL: &str = "CREATE TABLE production_table '
            '(UNIQUE(work_item_id, content_hash))";\n'
            "#[cfg(test)] mod tests {\n"
            '    const TEST_SQL: &str = "CREATE TABLE test_table '
            '(UNIQUE(work_item_id, content_hash))";\n'
            "}\n",
        )
        findings = [
            finding for finding in checker.scan(self.root)
            if finding.id == "AP-CONTRACT-DRIFT/must-not-constraint"
        ]
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0].file, "src/storage/sqlite.rs")


    def test_cfg_test_declarations_in_string_literals_do_not_exclude_schema(self):
        self.write(
            "src/storage/mod.rs",
            'const REGULAR_DOC: &str = "#[cfg(test)] mod schema;";\n'
            'const RAW_DOC: &str = r#"#[cfg(test)] mod schema;"#;\n',
        )
        self.write(
            "src/storage/schema.rs",
            "pub const UNUSED_SCHEMA_LIMIT: usize = 4;\n"
            'const SQL: &str = "CREATE TABLE production_table '
            '(UNIQUE(work_item_id, content_hash))";\n',
        )
        self.write("docs/review/anti-patterns.md", "must-not-constraint\n")

        discovered = {
            path.relative_to(self.root).as_posix()
            for path in checker._rust_files(self.root)
        }
        self.assertIn("src/storage/schema.rs", discovered)

        findings = checker.scan(self.root)
        dead_constants = [
            finding for finding in findings
            if finding.id == "AP-UNREACHABLE/dead-const"
        ]
        contract_drift = [
            finding for finding in findings
            if finding.id == "AP-CONTRACT-DRIFT/must-not-constraint"
        ]

        self.assertTrue(any(
            finding.file == "src/storage/schema.rs"
            and "UNUSED_SCHEMA_LIMIT" in finding.message
            for finding in dead_constants
        ))
        self.assertTrue(any(
            finding.file == "src/storage/schema.rs"
            for finding in contract_drift
        ))

    def test_external_test_modules_support_reversed_and_intervening_attributes(self):
        self.write(
            "src/lib.rs",
            '#[path = "custom/verification.rs"] #[cfg(test)] mod custom;\n'
            "#[cfg(test)] #[allow(dead_code)] mod helper;\n",
        )
        self.write(
            "src/production.rs",
            "pub const UNUSED_PRODUCTION_LIMIT: usize = 4;\n",
        )
        self.write(
            "src/custom/verification.rs",
            "fn test() { let _ = UNUSED_PRODUCTION_LIMIT; }\n"
            "const CUSTOM_TEST_UNUSED: usize = 1;\n",
        )
        self.write(
            "src/helper.rs",
            "fn test() { let _ = UNUSED_PRODUCTION_LIMIT; }\n"
            "const HELPER_TEST_UNUSED: usize = 1;\n",
        )

        discovered = {
            path.relative_to(self.root).as_posix()
            for path in checker._rust_files(self.root)
        }
        self.assertNotIn("src/custom/verification.rs", discovered)
        self.assertNotIn("src/helper.rs", discovered)

        findings = [
            finding for finding in checker.scan(self.root)
            if finding.id == "AP-UNREACHABLE/dead-const"
        ]
        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0].file, "src/production.rs")
        self.assertIn("UNUSED_PRODUCTION_LIMIT", findings[0].message)

    def test_non_root_external_test_module_uses_its_module_directory(self):
        self.write(
            "src/foo.rs",
            "#[cfg(test)] mod helper;\n",
        )
        self.write(
            "src/foo/helper.rs",
            "const FOO_TEST_UNUSED: usize = 1;\n",
        )
        self.write(
            "src/helper.rs",
            "pub const SIBLING_PRODUCTION_LIMIT: usize = 4;\n",
        )

        external_tests = checker._external_test_files(self.root / "src")
        nested_test = (self.root / "src/foo/helper.rs").resolve()
        sibling_production = (self.root / "src/helper.rs").resolve()

        self.assertIn(nested_test, external_tests)
        self.assertNotIn(sibling_production, external_tests)

        discovered = {
            path.resolve()
            for path in checker._rust_files(self.root)
        }
        self.assertNotIn(nested_test, discovered)
        self.assertIn(sibling_production, discovered)

        findings = [
            finding for finding in checker.scan(self.root)
            if finding.id == "AP-UNREACHABLE/dead-const"
        ]
        self.assertEqual(len(findings), 1)
        self.assertEqual(
            findings[0].file,
            "src/helper.rs",
        )
        self.assertIn("SIBLING_PRODUCTION_LIMIT", findings[0].message)

    def test_nested_block_comment_does_not_exclude_production_schema(self):
        self.write(
            "src/storage/mod.rs",
            "/* outer /* inner */ #[cfg(test)] mod schema; */\n",
        )
        self.write(
            "src/storage/schema.rs",
            "pub const UNUSED_SCHEMA_LIMIT: usize = 4;\n"
            'const SQL: &str = "CREATE TABLE production_table '
            '(UNIQUE(work_item_id, content_hash))";\n',
        )
        self.write("docs/review/anti-patterns.md", "must-not-constraint\n")

        discovered = {
            path.relative_to(self.root).as_posix()
            for path in checker._rust_files(self.root)
        }
        self.assertIn("src/storage/schema.rs", discovered)

        findings = checker.scan(self.root)
        dead_constants = [
            finding for finding in findings
            if finding.id == "AP-UNREACHABLE/dead-const"
        ]
        contract_drift = [
            finding for finding in findings
            if finding.id == "AP-CONTRACT-DRIFT/must-not-constraint"
        ]

        self.assertTrue(any(
            finding.file == "src/storage/schema.rs"
            and "UNUSED_SCHEMA_LIMIT" in finding.message
            for finding in dead_constants
        ))
        self.assertTrue(any(
            finding.file == "src/storage/schema.rs"
            for finding in contract_drift
        ))

    def test_multi_hash_raw_string_does_not_exclude_production_schema(self):
        self.write(
            "src/storage/mod.rs",
            'const DOC: &str = r##" "# #[cfg(test)] mod schema; "##;\n',
        )
        self.write(
            "src/storage/schema.rs",
            "pub const UNUSED_SCHEMA_LIMIT: usize = 4;\n"
            'const SQL: &str = "CREATE TABLE production_table '
            '(UNIQUE(work_item_id, content_hash))";\n',
        )
        self.write("docs/review/anti-patterns.md", "must-not-constraint\n")

        discovered = {
            path.relative_to(self.root).as_posix()
            for path in checker._rust_files(self.root)
        }
        self.assertIn("src/storage/schema.rs", discovered)

        findings = checker.scan(self.root)
        dead_constants = [
            finding for finding in findings
            if finding.id == "AP-UNREACHABLE/dead-const"
        ]
        contract_drift = [
            finding for finding in findings
            if finding.id == "AP-CONTRACT-DRIFT/must-not-constraint"
        ]

        self.assertTrue(any(
            finding.file == "src/storage/schema.rs"
            and "UNUSED_SCHEMA_LIMIT" in finding.message
            for finding in dead_constants
        ))
        self.assertTrue(any(
            finding.file == "src/storage/schema.rs"
            for finding in contract_drift
        ))

    def test_rust_maskers_preserve_exact_offsets_and_newlines(self):
        source = (
            "/* outer\n"
            "   /* inner */ #[cfg(test)] mod schema;\n"
            "*/\n"
            'const DOC: &str = r##" "# #[cfg(test)] mod schema;\n'
            '"##;\n'
            "fn borrow<'a>(value: &'a str) -> &'static str {\n"
            "    value\n"
            "}\n"
        )

        comments_masked = checker._mask_rust_comments_keep_strings(source)
        fully_masked = checker._mask_rust(source)

        expected_newlines = [
            index for index, char in enumerate(source) if char == "\n"
        ]
        for masked in (comments_masked, fully_masked):
            self.assertEqual(len(masked), len(source))
            self.assertEqual(
                [index for index, char in enumerate(masked) if char == "\n"],
                expected_newlines,
            )

        # The comment masker removes the nested comment but retains literals.
        self.assertEqual(
            comments_masked[source.index("r##"):source.index("r##") + 2],
            "r#",
        )
        self.assertIn(
            'r##" "# #[cfg(test)] mod schema;\n"##',
            comments_masked,
        )

        # The full masker removes the entire multi-hash raw string.
        raw_start = source.index('r##"')
        raw_end = source.index('"##', raw_start) + 3
        self.assertTrue(all(
            char == " " for char in fully_masked[raw_start:raw_end]
            if char != "\n"
        ))

        # Lifetimes and Rust code remain visible.
        self.assertIn("fn borrow<'a>", fully_masked)
        self.assertIn("&'a str", fully_masked)
        self.assertIn("&'static str", fully_masked)

    def test_rust_comment_masker_preserves_all_string_and_lifetime_forms(self):
        source = (
            '// line comment /* nested-looking */\n'
            '/* outer /* nested */ still outer */\n'
            'let cooked = "escaped \\" // /* text */";\n'
            'let raw1 = r#"// /* raw string */"#;\n'
            'let raw2 = r###"// /* multi-hash */"###;\n'
            "let escaped_quote = '\\'';\n"
            "let slash = '/';\n"
            "let lifetime_a = &'a str;\n"
            "let lifetime_underscore = &'_ str;\n"
            "let lifetime_static = &'static str;\n"
        )

        masked = checker._mask_rust_comments_keep_strings(source)

        self.assertEqual(len(masked), len(source))
        self.assertEqual(
            [i for i, char in enumerate(source) if char == "\n"],
            [i for i, char in enumerate(masked) if char == "\n"],
        )

        for start, end in (
            (source.index('"escaped'), source.index('";') + 1),
            (source.index('r#"'), source.index('"#;') + 1),
            (source.index('r###"'), source.index('"###;') + 1),
            (source.index("'\\''"), source.index("'\\''") + 4),
            (source.index("'/';"), source.index("'/';") + 3),
        ):
            self.assertEqual(source[start:end], masked[start:end])

        for lifetime in ("'a", "'_", "'static"):
            self.assertIn(lifetime, masked)

        for comment in ("// line comment", "/* outer", "nested-looking"):
            start = source.index(comment)
            end = start + len(comment)
            self.assertEqual(" " * len(comment), masked[start:end])

    def test_rust_comment_masker_handles_unclosed_comments_and_raw_strings(self):
        cases = (
            (
                "code /* unclosed /* nested */",
                "code " + " " * len("/* unclosed /* nested */"),
            ),
            (
                'code r###"unclosed // /* raw',
                'code r###"unclosed // /* raw',
            ),
            (
                "code // unclosed comment",
                "code" + " " * len(" // unclosed comment"),
            ),
        )

        for source, expected in cases:
            with self.subTest(source=source):
                masked = checker._mask_rust_comments_keep_strings(source)
                self.assertEqual(expected, masked)
                self.assertEqual(len(source), len(masked))

if __name__ == "__main__":
    unittest.main()
