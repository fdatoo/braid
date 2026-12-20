#!/usr/bin/env python3
"""Compare two load budget files and reject silent weakening.

Usage:
    python3 scripts/check_load_budgets.py --base PATH --current PATH

Each file holds [[budget]] entries with row, scenario, profile, metric,
unit, direction, limit and reason. An entry is identified by row, scenario,
profile and metric. The current file must contain exactly the same entries
as the base file, with the same unit and direction for each. A limit may
tighten freely. A limit may loosen only when the reason for that metric
also changes to a new nonblank reason. Missing, renamed, duplicated or
malformed entries, and nonfinite or nonpositive limits, fail the check.
"""

import argparse
import math
import sys
import tomllib
from pathlib import Path

FIELDS = ("row", "scenario", "profile", "metric", "unit", "direction", "limit", "reason")
STRING_FIELDS = ("row", "scenario", "profile", "metric", "unit", "direction", "reason")
PROFILES = ("constrained", "reference")
DIRECTIONS = ("at_most", "at_least")


class BudgetError(ValueError):
    """A budget file is unreadable, malformed, or fails validation."""


def _label(key):
    row, scenario, profile, metric = key
    return f"{row}/{scenario}/{profile}/{metric}"


def _validate_string(entry, field, index):
    value = entry[field]
    if not isinstance(value, str):
        raise BudgetError(f"budgets[{index}].{field} must be a string")
    if not value.strip():
        raise BudgetError(f"budgets[{index}].{field} must not be blank")
    if value != value.strip():
        raise BudgetError(f"budgets[{index}].{field} must not have surrounding whitespace")


def _validate_entry(raw, index):
    if not isinstance(raw, dict):
        raise BudgetError(f"budgets[{index}] must be a table")
    if set(raw) != set(FIELDS):
        missing = sorted(set(FIELDS) - set(raw))
        extra = sorted(set(raw) - set(FIELDS))
        detail = []
        if missing:
            detail.append("missing " + ", ".join(missing))
        if extra:
            detail.append("unexpected " + ", ".join(extra))
        raise BudgetError(f"budgets[{index}]: " + "; ".join(detail))
    for field in STRING_FIELDS:
        _validate_string(raw, field, index)
    if raw["profile"] not in PROFILES:
        raise BudgetError(f"budgets[{index}].profile must be one of {', '.join(PROFILES)}")
    if raw["direction"] not in DIRECTIONS:
        raise BudgetError(f"budgets[{index}].direction must be one of {', '.join(DIRECTIONS)}")
    limit = raw["limit"]
    if isinstance(limit, bool) or not isinstance(limit, (int, float)):
        raise BudgetError(f"budgets[{index}].limit must be a number")
    if not math.isfinite(limit):
        raise BudgetError(f"budgets[{index}].limit must be finite")
    if limit <= 0:
        raise BudgetError(f"budgets[{index}].limit must be positive")
    key = (raw["row"], raw["scenario"], raw["profile"], raw["metric"])
    return key, dict(raw)


def load_budgets(path):
    """Load and validate a budget file, keyed by entry identity."""
    try:
        with Path(path).open("rb") as handle:
            data = tomllib.load(handle)
    except OSError as exc:
        raise BudgetError(f"{path}: {exc.strerror or exc}") from exc
    except tomllib.TOMLDecodeError as exc:
        raise BudgetError(f"{path}: invalid TOML: {exc}") from exc
    if not isinstance(data, dict) or set(data) != {"budget"}:
        raise BudgetError(f"{path}: expected exactly one top-level 'budget' array")
    entries = data["budget"]
    if not isinstance(entries, list) or not entries:
        raise BudgetError(f"{path}: 'budget' must be a nonempty array")
    budgets = {}
    for index, raw in enumerate(entries):
        key, entry = _validate_entry(raw, index)
        if key in budgets:
            raise BudgetError(f"{path}: duplicate budget {_label(key)}")
        budgets[key] = entry
    return budgets


def _is_loosened(base, current):
    if base["direction"] == "at_most":
        return current["limit"] > base["limit"]
    return current["limit"] < base["limit"]


def compare(base, current):
    """Return weakening errors between two loaded budget files."""
    if base.keys() != current.keys():
        errors = [
            f"missing budget {_label(key)}" for key in sorted(base.keys() - current.keys())
        ]
        errors.extend(
            f"unexpected budget {_label(key)}" for key in sorted(current.keys() - base.keys())
        )
        return errors
    errors = []
    for key in sorted(base):
        old, new = base[key], current[key]
        if old["unit"] != new["unit"] or old["direction"] != new["direction"]:
            errors.append(
                f"{_label(key)}: unit and direction must not change "
                f"(was {old['unit']}/{old['direction']}, now {new['unit']}/{new['direction']})"
            )
            continue
        if _is_loosened(old, new) and new["reason"] == old["reason"]:
            errors.append(
                f"{_label(key)}: limit loosened from {old['limit']} to {new['limit']} "
                "without a changed reason"
            )
    return errors


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True, help="path to the base budget file")
    parser.add_argument("--current", required=True, help="path to the current budget file")
    args = parser.parse_args(argv)
    if Path(args.base).resolve() == Path(args.current).resolve():
        print(
            "load budget check failed: --base and --current must be different files",
            file=sys.stderr,
        )
        return 1
    try:
        base = load_budgets(args.base)
        current = load_budgets(args.current)
    except BudgetError as exc:
        print(f"load budget check failed: {exc}", file=sys.stderr)
        return 1
    errors = compare(base, current)
    if errors:
        for error in errors:
            print(f"load budget check failed: {error}", file=sys.stderr)
        return 1
    print(f"load budgets: {len(current)} budgets, no unjustified loosening")
    return 0


if __name__ == "__main__":
    sys.exit(main())
