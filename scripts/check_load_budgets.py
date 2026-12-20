#!/usr/bin/env python3
"""Compare load budget files and reject silent weakening.

Usage:
    python3 scripts/check_load_budgets.py --base PATH --current PATH
    python3 scripts/check_load_budgets.py --current PATH --repo PATH \
        --event-ref REF --event-before SHA --head SHA

Each file holds [[budget]] entries with row, scenario, profile, metric,
unit, direction, limit and reason. An entry is identified by row, scenario,
profile and metric. The current file must retain every base entry, with the
same unit and direction for each, and may add new entries. A limit may
tighten freely. A limit may loosen only when the reason for that metric
also changes to a new nonblank reason. Missing, renamed, duplicated or
malformed entries, and nonfinite or nonpositive limits, fail the check.

In git mode the base file is read from history: pushes to main compare
against the previous commit (event.before), and other branches compare
against the tip of origin/main. A merge base is not used, so a branch
branched before main tightened a budget, or before the budgets were
introduced, is still compared with the current main budgets. When the
base revision has no budget file, the push introduces the budgets and
the current file is validated on its own. An unavailable base revision
fails the check.
"""

import argparse
import math
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

FIELDS = ("row", "scenario", "profile", "metric", "unit", "direction", "limit", "reason")
STRING_FIELDS = ("row", "scenario", "profile", "metric", "unit", "direction", "reason")
PROFILES = ("constrained", "reference")
DIRECTIONS = ("at_most", "at_least")
BUDGET_PATH = "tests/load/budgets.toml"
MAIN_REF = "refs/heads/main"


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


def compare(base, current, fork=None):
    """Return weakening errors between two loaded budget files.

    Every base entry must survive in the current file. New entries are
    allowed, so a rename shows up as a missing base entry and still fails.
    """
    errors = [
        f"missing budget {_label(key)}" for key in sorted(base.keys() - current.keys())
    ]
    for key in sorted(base.keys() & current.keys()):
        old, new = base[key], current[key]
        if old["unit"] != new["unit"] or old["direction"] != new["direction"]:
            errors.append(
                f"{_label(key)}: unit and direction must not change "
                f"(was {old['unit']}/{old['direction']}, now {new['unit']}/{new['direction']})"
            )
            continue
        inherited = fork and key in fork and new["reason"] == fork[key]["reason"]
        if _is_loosened(old, new) and (new["reason"] == old["reason"] or inherited):
            errors.append(
                f"{_label(key)}: limit loosened from {old['limit']} to {new['limit']} "
                "without a changed reason"
            )
    return errors


def _run_git(repo, arguments):
    return subprocess.run(
        ["git", *arguments], cwd=str(repo), capture_output=True, text=True
    )


def _extract_base(repo, base_sha):
    """Load the budget file at a base revision, or None if it has none."""
    tree = _run_git(repo, ["ls-tree", "-r", "--name-only", base_sha, "--", BUDGET_PATH])
    if tree.returncode:
        raise BudgetError(f"base revision {base_sha} is not available")
    if not tree.stdout:
        return None
    shown = _run_git(repo, ["show", f"{base_sha}:{BUDGET_PATH}"])
    if shown.returncode != 0:
        raise BudgetError(
            f"could not read {BUDGET_PATH} at {base_sha}: {shown.stderr.strip()}"
        )
    with tempfile.TemporaryDirectory() as directory:
        base_path = Path(directory) / "base.toml"
        base_path.write_text(shown.stdout, encoding="utf-8")
        return load_budgets(base_path)


def check_git(repo, event_ref, event_before, head, current_path):
    """Compare the working tree budget file with its base in git history."""
    checked_out = _run_git(repo, ["rev-parse", "--verify", "HEAD"])
    if checked_out.returncode or checked_out.stdout.strip() != head:
        raise BudgetError("checkout does not match the pushed revision")
    current = load_budgets(current_path)
    if event_ref == MAIN_REF:
        if not event_before:
            raise BudgetError("missing previous main revision")
        if event_before == "0" * 40:
            print("load budgets: first introduction, current file validated")
            return 0
        base_sha = event_before
    else:
        if _run_git(repo, ["rev-parse", "--verify", "--quiet", "origin/main"]).returncode != 0:
            _run_git(
                repo,
                ["fetch", "--no-tags", "origin", "+refs/heads/main:refs/remotes/origin/main"],
            )
        resolved = _run_git(repo, ["rev-parse", "--verify", "--quiet", "origin/main"])
        if resolved.returncode != 0 or not resolved.stdout.strip():
            raise BudgetError("could not resolve origin/main for the base revision")
        base_sha = resolved.stdout.strip()
    base = _extract_base(repo, base_sha)
    if base is None:
        print("load budgets: first introduction, current file validated")
        return 0
    # A stale branch may carry an older reason than main without editing it.
    fork = None
    if event_ref != MAIN_REF:
        common = _run_git(repo, ["merge-base", base_sha, head])
        if common.returncode:
            raise BudgetError("cannot determine where the branch diverged from main")
        if common.stdout.strip() != base_sha:
            fork = _extract_base(repo, common.stdout.strip())
    errors = compare(base, current, fork)
    if errors:
        for error in errors:
            print(f"load budget check failed: {error}", file=sys.stderr)
        return 1
    print(f"load budgets: {len(current)} budgets, no unjustified loosening")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--current", required=True, help="path to the current budget file")
    parser.add_argument("--base", help="path to the base budget file (file mode)")
    parser.add_argument("--repo", default=".", help="git repository for git mode")
    parser.add_argument("--event-ref", dest="event_ref",
                        help="pushed ref, for example refs/heads/main")
    parser.add_argument("--event-before", dest="event_before", default="",
                        help="previous commit on the pushed ref")
    parser.add_argument("--head", help="commit being checked")
    args = parser.parse_args(argv)
    if args.base is not None and (args.event_ref or args.head):
        parser.error("--base and git mode options are mutually exclusive")
    if args.base is None and not args.event_ref:
        parser.error("either --base or --event-ref is required")
    if args.base is None and not args.head:
        parser.error("--head is required with --event-ref")
    if args.base is not None:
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
    try:
        return check_git(args.repo, args.event_ref, args.event_before, args.head, args.current)
    except BudgetError as exc:
        print(f"load budget check failed: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
