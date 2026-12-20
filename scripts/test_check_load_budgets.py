"""Tests for scripts/check_load_budgets.py.

Run from the repository root:
    python3 -B -m unittest discover -s scripts -p test_check_load_budgets.py
"""

import copy
import json
import math
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

CHECKER = Path(__file__).resolve().with_name("check_load_budgets.py")
SHIPPED = Path(__file__).resolve().parent.parent / "tests" / "load" / "budgets.toml"
FIELD_ORDER = ("row", "scenario", "profile", "metric", "unit", "direction", "limit", "reason")


def canonical_entries():
    return [
        {
            "row": "SC-1",
            "scenario": "disjoint_ref_transactions_1000_writers",
            "profile": "reference",
            "metric": "ref_transactions_per_second",
            "unit": "transactions_per_second",
            "direction": "at_least",
            "limit": 1000,
            "reason": "Section 15 SC-1 requires 1,000 sustained transactions per second.",
        },
        {
            "row": "SC-1",
            "scenario": "disjoint_ref_transactions_1000_writers",
            "profile": "reference",
            "metric": "p99_commit_wait",
            "unit": "milliseconds",
            "direction": "at_most",
            "limit": 50,
            "reason": "Section 15 SC-1 caps the p99 commit wait at 50 ms.",
        },
        {
            "row": "D49",
            "scenario": "password_plus_totp_single_flow",
            "profile": "constrained",
            "metric": "p95_sign_in_latency",
            "unit": "milliseconds",
            "direction": "at_most",
            "limit": 1000,
            "reason": "D49 sets the constrained p95 at 1 s.",
        },
        {
            "row": "D49",
            "scenario": "password_plus_totp_single_flow",
            "profile": "reference",
            "metric": "p95_sign_in_latency",
            "unit": "milliseconds",
            "direction": "at_most",
            "limit": 500,
            "reason": "D49 sets the reference p95 at 500 ms.",
        },
        {
            "row": "D49",
            "scenario": "event_delivery_1000_streams",
            "profile": "constrained",
            "metric": "p99_event_delivery_latency",
            "unit": "milliseconds",
            "direction": "at_most",
            "limit": 250,
            "reason": "D49 sets event delivery p99 at 250 ms to 1,000 streams.",
        },
        {
            "row": "D49",
            "scenario": "event_delivery_1000_streams",
            "profile": "reference",
            "metric": "p99_event_delivery_latency",
            "unit": "milliseconds",
            "direction": "at_most",
            "limit": 250,
            "reason": "D49 sets event delivery p99 at 250 ms to 1,000 streams.",
        },
    ]


def _toml_value(value):
    if isinstance(value, str):
        return json.dumps(value)
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, float):
        if math.isnan(value):
            return "nan"
        if math.isinf(value):
            return "inf" if value > 0 else "-inf"
        return repr(value)
    if isinstance(value, int):
        return str(value)
    raise TypeError(f"cannot render {value!r} as TOML")


def render(entries):
    chunks = []
    for entry in entries:
        lines = ["[[budget]]"]
        for field in FIELD_ORDER:
            if field in entry:
                lines.append(f"{field} = {_toml_value(entry[field])}")
        for field, value in entry.items():
            if field not in FIELD_ORDER:
                lines.append(f"{field} = {_toml_value(value)}")
        chunks.append("\n".join(lines))
    return "\n\n".join(chunks) + "\n"


def find_entry(entries, profile, metric):
    for entry in entries:
        if entry["profile"] == profile and entry["metric"] == metric:
            return entry
    raise AssertionError(f"no entry for {profile}/{metric}")


def run_checker(base, current):
    """Run the checker on two entry lists, rendered as TOML files."""
    with tempfile.TemporaryDirectory() as directory:
        base_path = Path(directory) / "base.toml"
        current_path = Path(directory) / "current.toml"
        base_path.write_text(render(base), encoding="utf-8")
        current_path.write_text(render(current), encoding="utf-8")
        return subprocess.run(
            [sys.executable, str(CHECKER), "--base", str(base_path),
             "--current", str(current_path)],
            capture_output=True, text=True,
        )


def run_checker_text(base_text, current_text):
    with tempfile.TemporaryDirectory() as directory:
        base_path = Path(directory) / "base.toml"
        current_path = Path(directory) / "current.toml"
        base_path.write_text(base_text, encoding="utf-8")
        current_path.write_text(current_text, encoding="utf-8")
        return subprocess.run(
            [sys.executable, str(CHECKER), "--base", str(base_path),
             "--current", str(current_path)],
            capture_output=True, text=True,
        )


class BudgetComparisonTests(unittest.TestCase):
    def test_identical_files_pass(self):
        result = run_checker(canonical_entries(), canonical_entries())
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_tightening_at_most_passes_without_reason_change(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["limit"] = 40
        result = run_checker(canonical_entries(), current)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_tightening_at_least_passes_without_reason_change(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "ref_transactions_per_second")["limit"] = 1100
        result = run_checker(canonical_entries(), current)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_loosening_at_most_with_changed_reason_passes(self):
        current = copy.deepcopy(canonical_entries())
        entry = find_entry(current, "reference", "p99_commit_wait")
        entry["limit"] = 60
        entry["reason"] = "Measured headroom on the reference profile allows 60 ms."
        result = run_checker(canonical_entries(), current)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_loosening_at_least_with_changed_reason_passes(self):
        current = copy.deepcopy(canonical_entries())
        entry = find_entry(current, "reference", "ref_transactions_per_second")
        entry["limit"] = 900
        entry["reason"] = "Revised after measuring the writer path on the reference profile."
        result = run_checker(canonical_entries(), current)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_loosening_at_most_without_changed_reason_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["limit"] = 60
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("p99_commit_wait", result.stderr)

    def test_loosening_at_least_without_changed_reason_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "ref_transactions_per_second")["limit"] = 900
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("ref_transactions_per_second", result.stderr)

    def test_loosening_with_blank_reason_fails(self):
        current = copy.deepcopy(canonical_entries())
        entry = find_entry(current, "reference", "p99_commit_wait")
        entry["limit"] = 60
        entry["reason"] = ""
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_deleted_budget_fails(self):
        current = canonical_entries()[:-1]
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing budget", result.stderr)

    def test_new_metric_passes_without_dropping_old_ones(self):
        current = canonical_entries()
        extra = copy.deepcopy(current[0])
        extra["profile"] = "constrained"
        current.append(extra)
        result = run_checker(canonical_entries(), current)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_renamed_metric_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["metric"] = "p99_commit_latency"
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing budget", result.stderr)

    def test_direction_flip_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["direction"] = "at_least"
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("direction", result.stderr)

    def test_unit_change_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["unit"] = "seconds"
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unit", result.stderr)

    def test_duplicate_identity_fails(self):
        current = canonical_entries()
        current.append(copy.deepcopy(current[0]))
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicate", result.stderr)

    def test_unknown_profile_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["profile"] = "laptop"
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_unknown_direction_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["direction"] = "max"
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_missing_field_fails(self):
        current = copy.deepcopy(canonical_entries())
        del find_entry(current, "reference", "p99_commit_wait")["reason"]
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_extra_field_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["note"] = "extra"
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_string_limit_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["limit"] = "50"
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_bool_limit_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["limit"] = True
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_zero_limit_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["limit"] = 0
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_nonfinite_limit_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["limit"] = math.inf
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_nan_limit_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["limit"] = math.nan
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)

    def test_malformed_current_fails(self):
        result = run_checker_text(render(canonical_entries()), "[[budget]\nrow = ")
        self.assertNotEqual(result.returncode, 0)

    def test_malformed_base_fails(self):
        result = run_checker_text("not = [valid", render(canonical_entries()))
        self.assertNotEqual(result.returncode, 0)

    def test_same_file_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "budgets.toml"
            path.write_text(render(canonical_entries()), encoding="utf-8")
            result = subprocess.run(
                [sys.executable, str(CHECKER), "--base", str(path), "--current", str(path)],
                capture_output=True, text=True,
            )
        self.assertNotEqual(result.returncode, 0)

    def test_missing_file_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            current = Path(directory) / "current.toml"
            current.write_text(render(canonical_entries()), encoding="utf-8")
            result = subprocess.run(
                [sys.executable, str(CHECKER),
                 "--base", str(Path(directory) / "absent.toml"),
                 "--current", str(current)],
                capture_output=True, text=True,
            )
        self.assertNotEqual(result.returncode, 0)


INITIAL = SHIPPED.with_name("initial-budgets.toml")


class ShippedBudgetTests(unittest.TestCase):
    def test_initial_budgets_fixture_has_expected_entries(self):
        with INITIAL.open("rb") as handle:
            data = tomllib.load(handle)
        entries = data["budget"]
        self.assertEqual(len(entries), 6)
        actual = {
            (e["row"], e["scenario"], e["profile"], e["metric"], e["unit"],
             e["direction"], e["limit"]) for e in entries
        }
        self.assertEqual(actual, {
            ("SC-1", "disjoint_ref_transactions_1000_writers", "reference",
             "ref_transactions_per_second", "transactions_per_second", "at_least", 1000),
            ("SC-1", "disjoint_ref_transactions_1000_writers", "reference",
             "p99_commit_wait", "milliseconds", "at_most", 50),
            ("D49", "password_plus_totp_single_flow", "constrained",
             "p95_sign_in_latency", "milliseconds", "at_most", 1000),
            ("D49", "password_plus_totp_single_flow", "reference",
             "p95_sign_in_latency", "milliseconds", "at_most", 500),
            ("D49", "event_delivery_1000_streams", "constrained",
             "p99_event_delivery_latency", "milliseconds", "at_most", 250),
            ("D49", "event_delivery_1000_streams", "reference",
             "p99_event_delivery_latency", "milliseconds", "at_most", 250),
        })
        for entry in entries:
            self.assertTrue(entry["reason"].strip())

    def test_live_budgets_file_has_valid_shape(self):
        # The live file may tighten a limit, loosen one with a changed
        # reason, or add metrics, so this test checks only the shape:
        # fields, types, profiles, directions, finite positive limits,
        # nonblank strings, and unique entry identities.
        with SHIPPED.open("rb") as handle:
            data = tomllib.load(handle)
        self.assertEqual(set(data), {"budget"})
        entries = data["budget"]
        self.assertIsInstance(entries, list)
        self.assertTrue(entries)
        seen = set()
        for entry in entries:
            self.assertIsInstance(entry, dict)
            self.assertEqual(set(entry), set(FIELD_ORDER))
            for field in ("row", "scenario", "profile", "metric", "unit", "direction", "reason"):
                self.assertIsInstance(entry[field], str)
                self.assertTrue(entry[field].strip())
            self.assertIn(entry["profile"], ("constrained", "reference"))
            self.assertIn(entry["direction"], ("at_most", "at_least"))
            limit = entry["limit"]
            self.assertNotIsInstance(limit, bool)
            self.assertIsInstance(limit, (int, float))
            self.assertTrue(math.isfinite(limit))
            self.assertGreater(limit, 0)
            key = (entry["row"], entry["scenario"], entry["profile"], entry["metric"])
            self.assertNotIn(key, seen)
            seen.add(key)


def _git(repo, *arguments, check=True):
    return subprocess.run(
        ["git", *arguments], cwd=str(repo), capture_output=True, text=True, check=check
    )


def _init_repo(directory):
    repo = Path(directory) / "repo"
    repo.mkdir()
    _git(repo, "init", "-b", "main")
    _git(repo, "config", "user.name", "Load Budget Tests")
    _git(repo, "config", "user.email", "load-budgets@example.invalid")
    return repo


def _write_budgets(repo, entries):
    budget_path = Path(repo) / "tests" / "load" / "budgets.toml"
    budget_path.parent.mkdir(parents=True, exist_ok=True)
    budget_path.write_text(render(entries), encoding="utf-8")


def _commit_budgets(repo, entries, message):
    _write_budgets(repo, entries)
    _git(repo, "add", ".")
    _git(repo, "commit", "-m", message)
    return _git(repo, "rev-parse", "HEAD").stdout.strip()


def _run_checker_git(repo, event_ref, event_before, head):
    return subprocess.run(
        [sys.executable, str(CHECKER),
         "--current", str(Path(repo) / "tests" / "load" / "budgets.toml"),
         "--repo", str(repo), "--event-ref", event_ref,
         "--event-before", event_before, "--head", head],
        capture_output=True, text=True,
    )


class GitHistoryTests(unittest.TestCase):
    def _repo_with_base(self, directory):
        repo = _init_repo(directory)
        base_sha = _commit_budgets(repo, canonical_entries(), "Add load budgets")
        return repo, base_sha

    def _feature_with(self, repo, base_sha, entries):
        _git(repo, "checkout", "-b", "feature")
        feature_sha = _commit_budgets(repo, entries, "Change load budgets")
        _git(repo, "update-ref", "refs/remotes/origin/main", base_sha)
        return feature_sha

    def test_branch_tightening_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            repo, base_sha = self._repo_with_base(directory)
            current = copy.deepcopy(canonical_entries())
            find_entry(current, "reference", "p99_commit_wait")["limit"] = 40
            feature_sha = self._feature_with(repo, base_sha, current)
            result = _run_checker_git(repo, "refs/heads/feature", "", feature_sha)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_branch_loosening_without_changed_reason_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            repo, base_sha = self._repo_with_base(directory)
            current = copy.deepcopy(canonical_entries())
            find_entry(current, "reference", "p99_commit_wait")["limit"] = 60
            feature_sha = self._feature_with(repo, base_sha, current)
            result = _run_checker_git(repo, "refs/heads/feature", "", feature_sha)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("p99_commit_wait", result.stderr)

    def test_branch_loosening_with_changed_reason_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            repo, base_sha = self._repo_with_base(directory)
            current = copy.deepcopy(canonical_entries())
            entry = find_entry(current, "reference", "p99_commit_wait")
            entry["limit"] = 60
            entry["reason"] = "Measured headroom on the reference profile allows 60 ms."
            feature_sha = self._feature_with(repo, base_sha, current)
            result = _run_checker_git(repo, "refs/heads/feature", "", feature_sha)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_branch_new_metric_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            repo, base_sha = self._repo_with_base(directory)
            current = canonical_entries()
            extra = copy.deepcopy(current[0])
            extra["profile"] = "constrained"
            current.append(extra)
            feature_sha = self._feature_with(repo, base_sha, current)
            result = _run_checker_git(repo, "refs/heads/feature", "", feature_sha)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_branch_deletion_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            repo, base_sha = self._repo_with_base(directory)
            feature_sha = self._feature_with(repo, base_sha, canonical_entries()[:-1])
            result = _run_checker_git(repo, "refs/heads/feature", "", feature_sha)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("missing budget", result.stderr)

    def test_branch_stale_before_main_tightening_fails(self):
        # The branch keeps the base limit while main tightens it. Against
        # the origin/main tip this is a loosening without a changed reason.
        with tempfile.TemporaryDirectory() as directory:
            repo, base_sha = self._repo_with_base(directory)
            _git(repo, "checkout", "-b", "feature")
            feature_entries = copy.deepcopy(canonical_entries())
            find_entry(feature_entries, "reference", "ref_transactions_per_second")["limit"] = 1100
            feature_sha = _commit_budgets(repo, feature_entries, "Tighten throughput only")
            _git(repo, "checkout", "main")
            main_entries = copy.deepcopy(canonical_entries())
            find_entry(main_entries, "reference", "p99_commit_wait")["limit"] = 40
            main_sha = _commit_budgets(repo, main_entries, "Tighten on main")
            _git(repo, "checkout", "feature")
            _git(repo, "update-ref", "refs/remotes/origin/main", main_sha)
            result = _run_checker_git(repo, "refs/heads/feature", "", feature_sha)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("p99_commit_wait", result.stderr)

    def test_branch_stale_before_introduction_fails(self):
        # The branch is cut before main introduces the budgets, then
        # introduces them looser than main. Against the origin/main tip
        # this is a loosening without a changed reason.
        with tempfile.TemporaryDirectory() as directory:
            repo = _init_repo(directory)
            (repo / "README.md").write_text("Braid\n", encoding="utf-8")
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "Initial commit")
            pre_sha = _git(repo, "rev-parse", "HEAD").stdout.strip()
            _git(repo, "checkout", "-b", "feature", pre_sha)
            loosened = copy.deepcopy(canonical_entries())
            find_entry(loosened, "reference", "p99_commit_wait")["limit"] = 60
            feature_sha = _commit_budgets(repo, loosened, "Introduce budgets loosened")
            _git(repo, "checkout", "main")
            main_sha = _commit_budgets(repo, canonical_entries(), "Introduce load budgets")
            _git(repo, "checkout", "feature")
            _git(repo, "update-ref", "refs/remotes/origin/main", main_sha)
            result = _run_checker_git(repo, "refs/heads/feature", "", feature_sha)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("p99_commit_wait", result.stderr)

    def test_branch_introduction_against_main_tip_with_changed_reason_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = _init_repo(directory)
            (repo / "README.md").write_text("Braid\n", encoding="utf-8")
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "Initial commit")
            pre_sha = _git(repo, "rev-parse", "HEAD").stdout.strip()
            _git(repo, "checkout", "-b", "feature", pre_sha)
            loosened = copy.deepcopy(canonical_entries())
            entry = find_entry(loosened, "reference", "p99_commit_wait")
            entry["limit"] = 60
            entry["reason"] = "Measured headroom on the reference profile allows 60 ms."
            feature_sha = _commit_budgets(repo, loosened, "Introduce budgets loosened")
            _git(repo, "checkout", "main")
            main_sha = _commit_budgets(repo, canonical_entries(), "Introduce load budgets")
            _git(repo, "checkout", "feature")
            _git(repo, "update-ref", "refs/remotes/origin/main", main_sha)
            result = _run_checker_git(repo, "refs/heads/feature", "", feature_sha)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_branch_first_introduction_when_main_has_no_budgets_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = _init_repo(directory)
            (repo / "README.md").write_text("Braid\n", encoding="utf-8")
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "Initial commit")
            main_sha = _git(repo, "rev-parse", "HEAD").stdout.strip()
            _git(repo, "checkout", "-b", "feature")
            feature_sha = _commit_budgets(repo, canonical_entries(), "Introduce load budgets")
            _git(repo, "update-ref", "refs/remotes/origin/main", main_sha)
            result = _run_checker_git(repo, "refs/heads/feature", "", feature_sha)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_main_push_compares_against_event_before(self):
        with tempfile.TemporaryDirectory() as directory:
            repo, base_sha = self._repo_with_base(directory)
            current = copy.deepcopy(canonical_entries())
            find_entry(current, "reference", "p99_commit_wait")["limit"] = 60
            head_sha = _commit_budgets(repo, current, "Loosen on main")
            result = _run_checker_git(repo, "refs/heads/main", base_sha, head_sha)
            self.assertNotEqual(result.returncode, 0)

    def test_main_push_loosening_with_changed_reason_passes(self):
        with tempfile.TemporaryDirectory() as directory:
            repo, base_sha = self._repo_with_base(directory)
            current = copy.deepcopy(canonical_entries())
            entry = find_entry(current, "reference", "p99_commit_wait")
            entry["limit"] = 60
            entry["reason"] = "Measured headroom on the reference profile allows 60 ms."
            head_sha = _commit_budgets(repo, current, "Loosen on main")
            result = _run_checker_git(repo, "refs/heads/main", base_sha, head_sha)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_first_introduction_validates_current_file(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = _init_repo(directory)
            (repo / "README.md").write_text("Braid\n", encoding="utf-8")
            _git(repo, "add", ".")
            _git(repo, "commit", "-m", "Initial commit")
            base_sha = _git(repo, "rev-parse", "HEAD").stdout.strip()
            head_sha = _commit_budgets(repo, canonical_entries(), "Add load budgets")
            result = _run_checker_git(repo, "refs/heads/main", base_sha, head_sha)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_first_introduction_with_zero_before_validates_current_file(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = _init_repo(directory)
            head_sha = _commit_budgets(repo, canonical_entries(), "Add load budgets")
            result = _run_checker_git(repo, "refs/heads/main", "0" * 40, head_sha)
            self.assertEqual(result.returncode, 0, result.stderr)

    def test_unavailable_base_revision_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            repo, _base_sha = self._repo_with_base(directory)
            head_sha = _git(repo, "rev-parse", "HEAD").stdout.strip()
            result = _run_checker_git(repo, "refs/heads/main", "1" * 40, head_sha)
            self.assertNotEqual(result.returncode, 0)

    def test_deleted_current_file_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            repo, base_sha = self._repo_with_base(directory)
            current = copy.deepcopy(canonical_entries())
            find_entry(current, "reference", "p99_commit_wait")["limit"] = 40
            head_sha = _commit_budgets(repo, current, "Tighten on main")
            (Path(repo) / "tests" / "load" / "budgets.toml").unlink()
            result = _run_checker_git(repo, "refs/heads/main", base_sha, head_sha)
            self.assertNotEqual(result.returncode, 0)


WORKFLOW = Path(__file__).resolve().parent.parent / ".github" / "workflows" / "ci.yml"
JUSTFILE = Path(__file__).resolve().parent.parent / "Justfile"


def _step_block(text, name):
    start = text.index(f"- name: {name}")
    following = text.find("\n      - ", start + 1)
    return text[start:] if following == -1 else text[start:following]


def _run_blocks(text):
    lines = text.splitlines()
    blocks = []
    index = 0
    while index < len(lines):
        if lines[index].strip() == "run: |":
            indent = len(lines[index]) - len(lines[index].lstrip())
            block = []
            index += 1
            while index < len(lines) and (
                not lines[index].strip()
                or len(lines[index]) - len(lines[index].lstrip()) > indent
            ):
                block.append(lines[index])
                index += 1
            blocks.append(block)
        else:
            index += 1
    return blocks


class WorkflowTests(unittest.TestCase):
    def test_suites_matrix_has_load_constrained(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn("- suite: LOAD-constrained", workflow)
        self.assertIn("recipe: load-constrained", workflow)

    def test_just_step_and_pending_warning_preserved(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn('run: just "$RECIPE"', workflow)
        justfile = JUSTFILE.read_text(encoding="utf-8")
        self.assertIn(
            '_pending-suite "LOAD-constrained" "No constrained load suite is wired (BRA-52, BRA-59)."',
            justfile,
        )

    def test_comparison_step_guarded_and_env_based(self):
        block = _step_block(WORKFLOW.read_text(encoding="utf-8"), "Compare load budgets")
        self.assertIn("if: matrix.suite == 'LOAD-constrained'", block)
        self.assertIn("EVENT_BEFORE: ${{ github.event.before }}", block)
        self.assertIn("EVENT_REF: ${{ github.ref }}", block)
        self.assertIn("HEAD_SHA: ${{ github.sha }}", block)
        self.assertIn("--event-ref \"$EVENT_REF\"", block)
        self.assertIn("--event-before \"$EVENT_BEFORE\"", block)
        self.assertIn("--head \"$HEAD_SHA\"", block)

    def test_full_history_checkout_only_for_load_constrained(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        self.assertEqual(workflow.count("fetch-depth: 0"), 1)
        block = _step_block(
            workflow, "Checkout full history for load budget comparison"
        )
        self.assertIn("if: matrix.suite == 'LOAD-constrained'", block)
        self.assertIn("fetch-depth: 0", block)

    def test_run_blocks_do_not_interpolate_untrusted_refs(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        for block in _run_blocks(workflow):
            for line in block:
                self.assertNotIn("${{", line)
        for line in workflow.splitlines():
            if line.strip().startswith("run:") and not line.strip().startswith("run: |"):
                self.assertNotIn("${{", line)


if __name__ == "__main__":
    unittest.main()
