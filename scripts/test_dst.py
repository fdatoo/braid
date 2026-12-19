import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


class SeedTests(unittest.TestCase):
    def run_dst(self, *options, fail="", fresh="2"):
        with tempfile.TemporaryDirectory() as directory:
            summary = Path(directory) / "summary"
            result = subprocess.run(
                [
                    sys.executable, "scripts/dst.py", *options, "sh", "-c",
                    'echo "$BRAID_SEED"; test "$BRAID_SEED" != "$FAIL"',
                ],
                env=dict(os.environ, FAIL=fail, BRAID_FRESH_SEEDS=fresh,
                         GITHUB_STEP_SUMMARY=str(summary)),
                capture_output=True, text=True,
            )
            return result, summary.read_text() if summary.exists() else ""

    def test_fixed_and_fresh(self):
        result, summary = self.run_dst()
        self.assertEqual(result.returncode, 0, result.stderr)
        seeds = list(map(int, result.stdout.splitlines()))
        self.assertEqual(seeds[:3], [0, 1, 42])
        self.assertEqual(len(seeds), 5)
        self.assertEqual(len(set(seeds)), 5)
        self.assertTrue(all(0 <= seed < 2**64 for seed in seeds))
        self.assertEqual(summary, "")

    def test_failure_reports_replay_and_stops(self):
        result, summary = self.run_dst(fail="1")
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(result.stdout.splitlines(), ["0", "1"])
        self.assertIn("just replay 1", summary)
        self.assertIn("just replay 1", result.stderr)

    def test_replay_runs_only_the_reported_seed(self):
        result, summary = self.run_dst("--seed", str(2**64 - 1))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [str(2**64 - 1)])
        self.assertEqual(summary, "")

    def test_invalid_fresh_count_does_not_run_any_seed(self):
        result, summary = self.run_dst(fresh="-1")
        self.assertEqual(result.returncode, 2)
        self.assertIn("BRAID_FRESH_SEEDS", result.stderr)
        self.assertEqual(result.stdout, "")
        self.assertEqual(summary, "")
