import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

LEDGER_DIR = Path(__file__).resolve().parent


def load_module(name):
    spec = importlib.util.spec_from_file_location(name, LEDGER_DIR / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


check = load_module("check")
generate = load_module("generate")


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


ROWS_TOML = """[meta]
current_milestone = "M0"

[[row]]
id = "WA-5"
slice = 5
slice_title = "web app, auth and tokens"
title = "revoked token"
milestone = "M0"
rechecked_in = []
kinds = []
notes = []

[[row]]
id = "WA-6"
slice = 5
slice_title = "web app, auth and tokens"
title = "token purpose"
milestone = "M0"
rechecked_in = []
kinds = []
notes = []

[[row]]
id = "WA-11"
slice = 5
slice_title = "web app, auth and tokens"
title = "raw html sinks"
milestone = "M0"
rechecked_in = []
kinds = []
notes = []

[[row]]
id = "MQ-1"
slice = 1
slice_title = "merge queues"
title = "fast forward"
milestone = "M4"
rechecked_in = []
kinds = []
notes = []

[[row]]
id = "SC-3"
slice = 4
slice_title = "scalability"
title = "push latency"
milestone = "M1"
rechecked_in = []
kinds = []
notes = []

[[row]]
id = "WA-8"
slice = 5
slice_title = "web app, auth and tokens"
title = "saml"
milestone = "M9"
rechecked_in = []
kinds = []
notes = []
[row.waiver]
decision = "D27"
reason = "SAML is out of scope for 1.0 (D27)."
"""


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

    def test_tla_and_load_comment_lines(self):
        with tempfile.TemporaryDirectory() as tmp:
            evidence = check.scan_root(make_root(tmp))
        self.assertIn("MQ-1", evidence)
        self.assertEqual(len(evidence["SC-3"]), 1)
        self.assertEqual(evidence["SC-3"][0][0], "load")

    def test_hidden_and_build_output_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            write(root / "crates" / "demo" / "target" / "x.rs", "fn wa_6_hidden() {}\n")
            write(root / ".opencode" / "worktrees" / "other" / "crates" / "x.rs", "fn wa_6_hidden() {}\n")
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
    def run_check(self, root, rows_path, *extra):
        return subprocess.run(
            [sys.executable, "-B", str(LEDGER_DIR / "check.py"), "--root", str(root), "--rows", str(rows_path), *extra],
            capture_output=True, text=True,
        )

    def test_default_fails_on_due_missing_and_report_does_not(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            rows_path = root / "rows.toml"
            write(rows_path, ROWS_TOML)
            default = self.run_check(root, rows_path)
            report = self.run_check(root, rows_path, "--report")
        self.assertEqual(default.returncode, 1)
        self.assertIn("WA-6 missing", default.stdout)
        self.assertIn("WA-8 waiver", default.stdout)
        self.assertEqual(report.returncode, 0)

    def test_future_missing_does_not_fail(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_root(tmp)
            rows_path = root / "rows.toml"
            write(rows_path, ROWS_TOML.replace('\nmilestone = "M0"', '\nmilestone = "M9"'))
            result = self.run_check(root, rows_path)
        self.assertEqual(result.returncode, 0)


class StaleMapTests(unittest.TestCase):
    def test_stale_rows_fail_even_in_report_mode(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write(root / "docs" / "ledger.md", "## Slice 1: merge queues\n\n| # | Scar | Source | Invariant | Test | Personal forge? |\n| --- | --- | --- | --- | --- | --- |\n| MQ-1 | Scar one. | x | Invariant. | PBT: check. | Yes |\n")
            write(root / "docs" / "design" / "18-sequencing.md", "| **M4 Queue** | x | x | MQ-1 | x |\n")
            rows_path = root / "rows.toml"
            write(rows_path, ROWS_TOML.replace('id = "WA-5"', 'id = "MQ-1"').replace('id = "WA-6"', 'id = "MQ-2"'))
            result = subprocess.run(
                [sys.executable, "-B", str(LEDGER_DIR / "check.py"), "--root", str(root), "--rows", str(rows_path), "--report"],
                capture_output=True, text=True,
            )
        self.assertEqual(result.returncode, 1)
        self.assertIn("stale map", result.stderr)


class GenerateTests(unittest.TestCase):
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
