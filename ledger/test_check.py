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

    def test_rust_cfg_must_be_proven_enabled_in_tests(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lib = root / "crates/demo/src"
            write(lib / "lib.rs", '''
#[test]
#[cfg(target_os = "none")]
fn wa_3_absent_target() {}
#[cfg(all(test, unix))]
mod conditional {
    #[test]
    fn wa_4_inline_module() {}
    mod extra;
}
#[cfg(not(feature = "optional"))]
mod optional;
#[cfg_attr(feature = "optional", cfg(any()))]
mod conditional_attribute;
#[cfg(test)]
mod enabled;
#[cfg(any(test, target_os = "none"))]
#[cfg_attr(not(test), ignore)]
#[test]
fn wa_8_proven_enabled() {}
''')
            for path, name in [
                ("conditional/extra.rs", "wa_5_inline_child"),
                ("optional.rs", "wa_6_unknown_negation"),
                ("conditional_attribute.rs", "wa_7_may_be_disabled"),
                ("enabled.rs", "wa_9_enabled_module"),
                ("optional/child.rs", "wa_10_disabled_ancestor"),
                ("file_cfg.rs", "wa_11_disabled_file"),
                ("arbitrary.rs", "wa_12_custom_path"),
            ]:
                write(lib / path, f"#[test]\nfn {name}() {{}}\n")
            with (lib / "optional.rs").open("a") as handle:
                handle.write("mod child;\n")
            (lib / "file_cfg.rs").write_text('#![cfg(target_os = "none")]\n'
                                             '#[test]\nfn wa_11_disabled_file() {}\n')
            with (lib / "lib.rs").open("a") as handle:
                handle.write('#[cfg(target_os = "none")]\n#[path = "arbitrary.rs"]\nmod renamed;\n')
            self.assertEqual(set(check.scan_root(root)), {"WA-8", "WA-9"})

    def test_rust_shared_file_via_enabled_and_disabled_path_modules(self):
        # The same file declared through a cfg(test) and a cfg(not(test))
        # #[path] module is enabled in a test build. A disabled-only module
        # and its descendants stay excluded.
        for order in (
            ("#[cfg(test)]", "#[cfg(not(test))]"),
            ("#[cfg(not(test))]", "#[cfg(test)]"),
        ):
            with self.subTest(order=order), tempfile.TemporaryDirectory() as tmp:
                lib = Path(tmp) / "crates/demo/src"
                write(lib / "lib.rs", f'''
{order[0]}
#[path = "shared.rs"]
mod shared_test;

{order[1]}
#[path = "shared.rs"]
mod shared_prod;

#[cfg(not(test))]
mod only_disabled;
''')
                write(lib / "shared.rs", "#[test]\nfn wa_5_shared() {}\n")
                write(lib / "only_disabled.rs", "mod child;\n#[test]\nfn wa_6_disabled_only() {}\n")
                write(lib / "only_disabled" / "child.rs", "#[test]\nfn wa_7_disabled_descendant() {}\n")
                self.assertEqual(set(check.scan_root(Path(tmp))), {"WA-5"})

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
test.describe(makeTitle(), function () {
    test.skip(true, "not ready");
    test("[OP-5] skipped with suite", () => {});
});
''')
            self.assertEqual(check.scan_root(root), {})

    def test_typescript_requires_an_inline_callback_argument(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root / "web/demo.spec.ts", '''
test("[WA-3] undefined", undefined);
test("[WA-4] string", "() => {}");
test("[WA-5] details only", { tag: "@smoke" });
it("[WA-6] null", null);
test.each([1])("[WA-7] call result", makeCallback());
test("[WA-8] callback in wrong argument", undefined, () => {});
test("[WA-9] options and placeholder", {}, false);
test("[WA-10] not a callback", unresolvedName);
test("[WA-11] immediately invoked", (() => {})());
test("[WA-12] arrow", async x => x);
test("[WA-13] function expression", function real() {});
test("[WA-14] Playwright details", { tag: "@smoke" }, async ({ page }) => {});
test.each([1])("[WA-15] table", (n: number) => check(n));
''')
            self.assertEqual(set(check.scan_root(root)), {"WA-12", "WA-13", "WA-14", "WA-15"})

    def test_tla_and_load_comment_lines(self):
        with tempfile.TemporaryDirectory() as tmp:
            evidence = check.scan_root(make_root(tmp))
        self.assertIn("MQ-1", evidence)
        self.assertEqual(len(evidence["SC-3"]), 1)
        self.assertEqual(evidence["SC-3"][0][0], "load")

    def test_load_markers_must_be_dedicated_actual_comment_lines(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root / "web/example.ts", r'''
const template = `
    // LOAD: [SC-1] fake
    /* LOAD: [SC-2] fake */
    ${`// LOAD: [SC-3] nested fake`}
`;
// Example: "// LOAD: [SC-4] quoted"
/*
 * LOAD: [SC-5] actual block comment
 */
const regex = /[/][/] LOAD: [SC-6]/;
// LOAD: [SC-7] actual line comment
''')
            write(root / "web/example.tsx", '''
// LOAD: [AD-1] actual file header
const example = <div>
    // LOAD: [AD-2] JSX text
</div>;
''')
            write(root / "crates/demo/src/lib.rs", r'''
const EXAMPLE: &str = r#"
// LOAD: [RP-1] raw string
/* LOAD: [RP-2] raw string */
"#;
let_not_code! { /* LOAD: [RP-3] actual block comment */ }
/* A nested comment /* nested */
    LOAD: [RP-4] actual multiline comment
*/
''')
            write(root / "scripts/load.py", '''
"""Example
# LOAD: [UP-1] docstring
"""
# LOAD: [UP-2] actual Python comment
''')
            write(root / "scripts/example.sh", '''
cat <<'EXAMPLE'
# LOAD: [UP-3] here document
EXAMPLE
''')
            write(root / "spec/Queue.tla", r'''
(* A real block comment
 * LOAD: [MQ-1] budget
 *)
\* LOAD: [MQ-2] budget
example == "(* [MQ-3] quoted example *)"
''')
            evidence = check.scan_root(root)
            self.assertNotIn("MQ-3", evidence)
            loads = {row: [hit[2] for hit in hits if hit[0] == "load"] for row, hits in evidence.items()}
            self.assertEqual({row: lines for row, lines in loads.items() if lines},
                             {"AD-1": [2], "SC-5": [9], "SC-7": [12], "RP-4": [8],
                              "UP-2": [5], "MQ-1": [3], "MQ-2": [5]})

    def test_hidden_and_build_output_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            write(root / "crates" / "demo" / "target" / "x.rs", "#[test]\nfn wa_6_hidden() {}\n")
            write(root / ".opencode" / "worktrees" / "other" / "crates" / "x.rs", "#[test]\nfn wa_6_hidden() {}\n")
            evidence = check.scan_root(root)
        self.assertNotIn("WA-6", evidence)

    def test_ad9_inert_mentions_do_not_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            write(root / "tests" / "lint-fixtures" / "src" / "ad_9_tls.rs", "pub fn ad_9_tls() {}\n")
            self.assertNotIn("AD-9", check.scan_root(root))
            write(
                root / "scripts/other.py",
                '"""[AD-9] TLS pass."""\nFIXTURE = "tests/lint-fixtures/src/ad_9_tls.rs"\n',
            )
            checker = root / "scripts/check-lints.py"
            write(root / "scripts/tls-lints/clippy.toml", "")
            prefix = '''"""AD-9 TLS pass: tests/lint-fixtures/src/ad_9_tls.rs."""
from pathlib import Path
FIXTURES = Path("tests/lint-fixtures")
TLS_CONFIG = Path("scripts/tls-lints")
def check_fixture(*args):
    pass
'''
            for body in [
                '    example = """\\n    # [AD-9]\\n'
                '    check_fixture(TLS_CONFIG, FIXTURES / "src/ad_9_tls.rs")\\n    """\n',
                '    # [AD-9]\n    print("tests/lint-fixtures/src/ad_9_tls.rs")\n',
                '    if False:\n        # [AD-9]\n'
                '        check_fixture(TLS_CONFIG, FIXTURES / "src/ad_9_tls.rs")\n',
                '    return\n    # [AD-9]\n'
                '    check_fixture(TLS_CONFIG, FIXTURES / "src/ad_9_tls.rs")\n',
            ]:
                with self.subTest(body=body):
                    write(checker, prefix + 'def main():\n' + body + '\nif __name__ == "__main__":\n    main()\n')
                    self.assertNotIn("AD-9", check.scan_root(root))

    def test_ad9_inert_check_fixture_does_not_count(self):
        # A marked call to a check_fixture that does not validate the fixture
        # is not evidence, whether it is a pass stub or only runs Clippy
        # without checking its diagnostics.
        bodies = [
            "    pass\n",
            '    clippy(TLS_CONFIG, "--lib")\n    print("checked")\n',
            "    result, messages = clippy(TLS_CONFIG, \"--lib\")\n    print(result)\n",
        ]
        for body in bodies:
            with self.subTest(body=body), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                write(root / "scripts/tls-lints/clippy.toml", "")
                write(root / "tests/lint-fixtures/src/ad_9_tls.rs", "pub fn ad_9_tls() {}\n")
                write(
                    root / "scripts/check-lints.py",
                    'from pathlib import Path\n'
                    'FIXTURES = Path("tests/lint-fixtures")\n'
                    'TLS_CONFIG = Path("scripts/tls-lints")\n'
                    "def check_fixture(*args, **kwargs):\n" + body +
                    "def main():\n"
                    "    # [AD-9]\n"
                    '    check_fixture(TLS_CONFIG, FIXTURES / "src/ad_9_tls.rs",\n'
                    '                  "--features", "tls", lints=("x",), level="warning")\n'
                    '\nif __name__ == "__main__":\n    main()\n',
                )
                self.assertNotIn("AD-9", check.scan_root(root))

    def test_ad9_requires_the_real_tagged_check_and_entry_point(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            checker = root / "scripts/check-lints.py"
            source = (LEDGER_DIR.parent / "scripts/check-lints.py").read_text()
            fixture = root / "tests/lint-fixtures/src/ad_9_tls.rs"
            write(root / "scripts/tls-lints/clippy.toml", "")
            write(checker, source)
            self.assertNotIn("AD-9", check.scan_root(root))
            write(fixture, "pub fn ad_9_tls() {}\n")
            hit, = check.scan_root(root)["AD-9"]
            self.assertEqual(hit[:2], ("build-check", "scripts/check-lints.py"))
            self.assertEqual(source.splitlines()[hit[2] - 1].strip(), "check_fixture(")
            for label, changed in {
                "unused main": source.replace("    main()", "    pass"),
                "different fixture": source.replace('"src/ad_9_tls.rs"', '"src/ambient.rs"'),
                "missing marker": source.replace('    # [AD-9]', '    # Example'),
                "dead statement": source.replace('    # [AD-9]', '    return\n    # [AD-9]'),
            }.items():
                with self.subTest(label=label):
                    self.assertNotEqual(changed, source)
                    write(checker, changed)
                    self.assertNotIn("AD-9", check.scan_root(root))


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
        self.assertIn("missing due rows: WA-6", report.stdout)

    def test_future_missing_does_not_fail(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            rows_path = make_map(root)
            write(rows_path, rows_path.read_text().replace('current_milestone = "M1"', 'current_milestone = "M0"'))
            result = run_cli("check.py", "--root", root, "--rows", rows_path)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("WA-6 missing (due M1)", result.stdout)
        self.assertNotIn("missing due rows:", result.stdout + result.stderr)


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
