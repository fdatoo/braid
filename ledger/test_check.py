import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import check
import generate

LEDGER_DIR = Path(__file__).resolve().parent


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def make_root(tmp):
    root = Path(tmp)
    write(root / "crates" / "demo" / "tests" / "demo.rs", "#[test]\nfn wa_5_revoked_token_fails() {}\n")
    write(root / "crates" / "demo" / "tests" / "wa_6.rs", "pub fn helper() {}\n")
    write(root / "web" / "app.spec.ts", 'test("[WA-11] blocks raw html", async () => {});\n')
    write(
        root / "web" / "lint.test.ts",
        'test.each([\n  ["a.ts", "innerHTML"],\n])("[WA-11] rejects %s (%s)", (f, s) => {});\n',
    )
    write(root / "spec" / "Queue.tla", "(* [MQ-1] main only fast-forwards *)\n")
    write(root / "crates" / "demo" / "src" / "load.rs", "// LOAD: [SC-3] empty-push p99 budget\n")
    write(root / "crates" / "demo" / "src" / "plain.rs", "// [SC-3] mentioned in prose only\n")
    return root


def run_cli(script, *args):
    return subprocess.run(
        [sys.executable, "-B", str(LEDGER_DIR / script), *map(str, args)],
        capture_output=True, text=True,
    )


def make_map(root):
    write(root / "docs" / "ledger.md", """## Slice 1: Web and auth

| WA-5 | Revoked token. | x | Invariant. | DST: check. | Yes |
| WA-6 | Token purpose. | x | Invariant. | PBT: check. | Yes |
| WA-8 | SAML. | x | Invariant. | ADV: check. | No |
""")
    write(root / "docs" / "design" / "18-sequencing.md", """| **M0 Foundations** | x | x | WA-5 | x |
| **M1 Git** | x | x | WA-6 | x |
| **M6 Agents** | x | x | WA-5 | x |
""")
    rows_path = root / "ledger" / "rows.toml"
    rows_path.parent.mkdir()
    result = run_cli("generate.py", "--root", root, "--output", rows_path, "--current-milestone", "M1")
    if result.returncode != 0:
        raise AssertionError(result.stderr)
    return rows_path


class ScanTests(unittest.TestCase):
    def test_rust_fn_and_filename_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            evidence = check.scan_root(make_root(tmp))
        self.assertIn("WA-5", evidence)
        self.assertNotIn("WA-6", evidence)

    def test_typescript_and_test_each(self):
        with tempfile.TemporaryDirectory() as tmp:
            evidence = check.scan_root(make_root(tmp))
        self.assertIn("WA-11", evidence)
        self.assertEqual(len(evidence["WA-11"]), 2)

    def test_rust_enabled_test_items(self):
        source = r'''
#[cfg(test)]
mod tests {
    #[test] /* adjacent attribute */
    #[allow(unused)]
    fn wa_3_test() {}

    proptest::proptest! {
        #![proptest_config(config())]
        #[test]
        fn wa_4_property(x in 0..10) {}
        #[ignore]
        #[test]
        fn wa_5_ignored_property(x in 0..10) {}
    }

    #[tokio::test]
    async fn wa_6_async_test() {}
}
'''
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root / "crates/demo/src/lib.rs", source)
            evidence = check.scan_root(root)
        self.assertEqual(set(evidence), {"WA-3", "WA-4", "WA-6"})
        for hits in evidence.values():
            self.assertTrue(source.splitlines()[hits[0][2] - 1].strip().startswith(("fn ", "async fn ")))

    def test_rust_non_tests_ignored_items_and_literals_do_not_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root / "crates/demo/tests/demo.rs", r'''
pub async fn wa_3_helper() {}
#[test]
#[ignore = "manual"]
fn wa_4_ignored() {}
#[ignore]
#[test]
fn wa_5_ignored() {}
#[test]
#[cfg_attr(feature = "slow", ignore)]
fn wa_6_possibly_ignored() {}
#[test]
fn untagged() {
    #[test]
    fn wa_7_nested() {}
}
#[cfg(any())]
mod inactive {
    #[test]
    fn wa_9_disabled() {}
}
#[cfg(not(test))]
#[test]
fn up_1_not_built_by_test_harness() {}
// #[test] fn wa_10_line_comment() {}
/* nested /* comment */
#[test]
fn wa_11_block_comment() {}
*/
const DOC: &str = r##"
#[test]
fn wa_12_raw_string() {}
"##;
const ESCAPED: &str = "literal \"
#[test]
fn wa_13_string() {}
";
macro_rules! example {
    () => { #[test] fn wa_14_macro_body() {} };
}
quote! { #[test] fn wa_15_quoted() {} }
''')
            self.assertEqual(check.scan_root(root), {})

    def test_typescript_enabled_test_items(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root / "web/demo.spec.ts", '''
describe("suite", () => {
    test /* note */ ("[WA-3] direct", () => {});
    it.each(table)('[WA-4] named table', () => {});
    test.each([["])", "]"], [nested()]] )(`[WA-5] literal`, () => {});
});
test.describe("Playwright suite", () => {
    test("[WA-6] direct", async ({ page }) => {});
});
''')
            evidence = check.scan_root(root)
        self.assertEqual({row: hits[0][2] for row, hits in evidence.items()},
                         {"WA-3": 3, "WA-4": 4, "WA-5": 5, "WA-6": 8})

    def test_typescript_comments_literals_skips_and_suites_do_not_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root / "web/demo.spec.ts", r'''
// test("[WA-3] commented", () => {});
/* test("[WA-4] commented", () => {}); */
const a = 'test("[WA-5] quoted", () => {})';
const b = `example
    ${`nested test("[WA-6] quoted", () => {})`}
    test("[WA-7] quoted", () => {})
`;
const c = /test("[WA-8] regex", ab)/;
test.skip("[WA-9] skipped", () => {});
it.todo("[WA-10] todo", () => {});
test.fixme("[WA-11] fixme", () => {});
test.skip.each([1])("[WA-12] skipped table", () => {});
describe.skip("outer suite", () => {
    describe("nested suite", () => { test("[WA-13] skipped", () => {}); });
});
test.describe.fixme("Playwright suite", () => {
    test("[WA-14] skipped", () => {});
});
describe("[WA-15] empty suite", () => {});
other.test("[UP-1] not the test runner", () => {});
test("[UP-2] missing callback");
test.each([])("[UP-3] empty table", () => {});
test.skipIf(true)("[UP-4] skipped conditionally", () => {});
describe.skipIf(true)("conditional suite", () => {
    test("[UP-5] skipped with suite", () => {});
});
test("[UP-6] skipped by callback", () => { test.skip(); });
test.describe("Playwright suite skipped by callback", () => {
    test.fixme(true, "not ready");
    test("[OP-6] skipped with suite", () => {});
});
''')
            self.assertEqual(check.scan_root(root), {})

    def test_tla_and_load_comment_lines(self):
        with tempfile.TemporaryDirectory() as tmp:
            evidence = check.scan_root(make_root(tmp))
        self.assertIn("MQ-1", evidence)
        self.assertEqual(len(evidence["SC-3"]), 1)
        self.assertEqual(evidence["SC-3"][0][0], "load")

    def test_hidden_and_build_output_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            write(root / "crates" / "demo" / "target" / "x.rs", "#[test]\nfn wa_6_hidden() {}\n")
            write(root / ".opencode" / "worktrees" / "other" / "crates" / "x.rs", "#[test]\nfn wa_6_hidden() {}\n")
            evidence = check.scan_root(root)
        self.assertNotIn("WA-6", evidence)

    def test_ad9_build_check_requires_checker(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            write(root / "tests" / "lint-fixtures" / "src" / "ad_9_tls.rs", "pub fn ad_9_tls() {}\n")
            self.assertNotIn("AD-9", check.scan_root(root))
            write(
                root / "scripts" / "check-lints.py",
                '"""AD-9 TLS pass."""\nFIXTURE = "tests/lint-fixtures/src/ad_9_tls.rs"\n',
            )
            self.assertIn("AD-9", check.scan_root(root))


class GateTests(unittest.TestCase):
    def test_default_fails_on_due_missing_and_report_does_not(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            rows_path = make_map(root)
            default = run_cli("check.py", "--root", root, "--rows", rows_path)
            report = run_cli("check.py", "--root", root, "--rows", rows_path, "--report")
        self.assertEqual(default.returncode, 1)
        self.assertIn("WA-6 missing", default.stdout)
        self.assertIn("WA-8 waiver", default.stdout)
        self.assertIn("missing due rows: WA-6", default.stderr)
        self.assertEqual(report.returncode, 0)

    def test_future_missing_does_not_fail(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            rows_path = make_map(root)
            write(rows_path, rows_path.read_text().replace('current_milestone = "M1"', 'current_milestone = "M0"'))
            result = run_cli("check.py", "--root", root, "--rows", rows_path)
        self.assertEqual(result.returncode, 0, result.stderr)


class StaleMapTests(unittest.TestCase):
    def test_every_generated_field_is_checked_in_both_modes(self):
        mutations = [
            ('id = "WA-5"', 'id = "WA-4"', "IDs"),
            ('title = "Revoked token"', 'title = "Changed title"', "WA-5: title"),
            ('slice = 1', 'slice = 1.0', "WA-5: slice"),
            ('slice_title = "Web and auth"', 'slice_title = "Another slice"', "WA-5: slice_title"),
            ('kinds = ["DST"]', 'kinds = []', "WA-5: kinds"),
            ('milestone = "M0"', 'milestone = "M9"', "WA-5: milestone"),
            ('rechecked_in = ["M6"]', 'rechecked_in = []', "WA-5: rechecked_in"),
            ('notes = ["Also listed in M6 in section 18."]', 'notes = []', "WA-5: notes"),
            ('[row.waiver]', '[row.waiver]\nextra = "anything"', "WA-8: waiver"),
            ('decision = "D27"', 'decision = "D99"', "WA-8: waiver"),
            ('reason = "SAML', 'reason = "Wrong: SAML', "WA-8: waiver"),
            ('[row.waiver]\n', '[row.other]\n', "WA-8: waiver"),
            ('[[row]]\nid = "WA-8"', '[row.waiver]\ndecision = "D27"\n'
             'reason = "SAML is out of scope for 1.0; Braid does not ship SAML (D27)."\n\n'
             '[[row]]\nid = "WA-8"', "WA-6: unexpected waiver"),
            ('milestone = "M9"', 'milestone = "M1"', "WA-8: milestone"),
            ('source_ledger = "docs/ledger.md"', 'source_ledger = "other.md"', "source_ledger"),
            ('source_sequencing = "docs/design/18-sequencing.md"', "", "source_sequencing"),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            write(root / "crates/demo/tests/purpose.rs", "#[test]\nfn wa_6_purpose() {}\n")
            rows_path = make_map(root)
            canonical = rows_path.read_text()
            for mode in [(), ("--report",)]:
                result = run_cli("check.py", "--root", root, "--rows", rows_path, *mode)
                self.assertEqual(result.returncode, 0, result.stderr)
            for old, new, diagnostic in mutations:
                self.assertIn(old, canonical)
                write(rows_path, canonical.replace(old, new, 1))
                for mode in [(), ("--report",)]:
                    with self.subTest(field=old, mode=mode):
                        result = run_cli("check.py", "--root", root, "--rows", rows_path, *mode)
                        self.assertEqual(result.returncode, 1, result.stderr)
                        self.assertIn("stale map", result.stderr)
                        self.assertIn(diagnostic, result.stderr)

    def test_check_cannot_skip_validation_without_source_docs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rows_path = make_map(root)
            (root / "docs/ledger.md").unlink()
            for mode in [(), ("--report",)]:
                result = run_cli("check.py", "--root", root, "--rows", rows_path, *mode)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("docs/ledger.md", result.stderr)


class GenerateTests(unittest.TestCase):
    def test_plain_regeneration_preserves_the_advanced_milestone(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            rows_path = make_map(root)
            canonical = rows_path.read_bytes()
            result = run_cli("generate.py", "--root", root)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(rows_path.read_bytes(), canonical)
            result = run_cli("check.py", "--root", root)
        self.assertEqual(result.returncode, 1)
        self.assertIn("missing due rows: WA-6", result.stderr)
        self.assertIn("current milestone M1", result.stdout)

    def test_regeneration_without_a_valid_milestone_requires_explicit_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rows_path = make_map(root)
            rows_path.unlink()
            result = run_cli("generate.py", "--root", root, "--output", rows_path)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("--current-milestone", result.stderr)
            self.assertFalse(rows_path.exists())
            write(rows_path, '[meta]\ncurrent_milestone = "M01"\n')
            result = run_cli("generate.py", "--root", root, "--output", rows_path)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("M01", rows_path.read_text())

    def test_parse_ledger_counts_and_tla_kind(self):
        rows = generate.parse_ledger(LEDGER_DIR.parent / "docs" / "ledger.md")
        self.assertEqual(len(rows), 118)
        self.assertEqual(rows[1]["kinds"], ["TLA+"])

    def test_milestone_expansion(self):
        ledger_rows = generate.parse_ledger(LEDGER_DIR.parent / "docs" / "ledger.md")
        assignments = generate.parse_milestones(
            LEDGER_DIR.parent / "docs" / "design" / "18-sequencing.md",
            [row["id"] for row in ledger_rows],
        )
        self.assertEqual(assignments["WA-3"], ("M0", []))
        self.assertEqual(assignments["CI-1"], ("M3", ["M6"]))
        self.assertEqual(assignments["RS-3"], ("M2", ["M7"]))
        self.assertEqual(assignments["SC-5"], ("M1", ["M9"]))
        self.assertNotIn("WA-8", assignments)


if __name__ == "__main__":
    unittest.main()
