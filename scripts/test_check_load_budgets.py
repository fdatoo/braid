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

    def test_added_budget_fails(self):
        current = canonical_entries()
        extra = copy.deepcopy(current[0])
        extra["profile"] = "constrained"
        current.append(extra)
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unexpected budget", result.stderr)

    def test_renamed_metric_fails(self):
        current = copy.deepcopy(canonical_entries())
        find_entry(current, "reference", "p99_commit_wait")["metric"] = "p99_commit_latency"
        result = run_checker(canonical_entries(), current)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing budget", result.stderr)
        self.assertIn("unexpected budget", result.stderr)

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


class ShippedBudgetTests(unittest.TestCase):
    def test_shipped_budgets_have_expected_entries(self):
        with SHIPPED.open("rb") as handle:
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
        # No constrained SC-1 threshold is recorded: Section 15 states the
        # 1,000 writer budget on the reference profile only.
        self.assertFalse(any(
            e["row"] == "SC-1" and e["profile"] == "constrained" for e in entries
        ))
        for entry in entries:
            self.assertTrue(entry["reason"].strip())


if __name__ == "__main__":
    unittest.main()
