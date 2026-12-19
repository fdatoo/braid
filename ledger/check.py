#!/usr/bin/env python3
"""Check ledger rows against tagged tests in the workspace.

Usage:
    python3 ledger/check.py [--root PATH] [--rows PATH] [--report]

The current milestone is read from [meta] current_milestone in rows.toml,
the single place that defines it. Default mode fails when a row owned by
the current or an earlier milestone has no test and no waiver. --report
is nonblocking for missing rows only (until BRA-59); a stale rows.toml
still fails in both modes.

Evidence rules:
- Rust: an enabled test item named wa_5_..., including proptest.
- TypeScript (Vitest and Playwright): an enabled test/it call whose title
  starts with [WA-11], including test.each([...])("[WA-11] ...", ...).
- TLA+: a dedicated comment line, for example (* [MQ-1] ... *), in spec/.
- LOAD: a dedicated comment line containing LOAD and [SC-3], for
  example // LOAD: [SC-3] empty-push p99 budget.
- AD-9: a tagged test, or the TLS build check in scripts/check-lints.py
  that loads tests/lint-fixtures/src/ad_9_tls.rs. The fixture file alone
  is not a test, and tests/lint-fixtures/ is excluded from the Rust scan.

Only crates/, web/, spec/, scripts/ and tests/ under --root are scanned.
Hidden directories and build output (target/, node_modules/, dist/, ...)
are skipped, so other worktrees are never scanned.
"""

import argparse
import re
import sys
from pathlib import Path

import generate
from source_scan import scan_rust, scan_typescript

SCAN_DIRS = ("crates", "web", "spec", "scripts", "tests")
SKIP_DIRS = {
    ".git", ".opencode", ".venv", "__pycache__", "target", "node_modules",
    "dist", "coverage", ".vite", ".vite-temp", "playwright-report",
    "test-results", "blob-report", ".cache",
}
ID_RE = re.compile(r"\[([A-Z]{2}-\d+)\]")
LOAD_RE = re.compile(r"\bLOAD\b")
SOURCE_SCANNERS = {
    ".rs": ("rust", scan_rust),
    ".ts": ("typescript", scan_typescript),
    ".tsx": ("typescript", scan_typescript),
}


def _is_comment_line(line):
    stripped = line.strip()
    return stripped.startswith(("//", "#", "(*", "*", "<!--"))


def _scan_tla(text, rel, evidence):
    for line_no, line in enumerate(text.splitlines(), 1):
        stripped = line.strip()
        if not (stripped.startswith("(*") or stripped.startswith("//") or stripped.startswith("#")):
            continue
        for match in ID_RE.finditer(line):
            evidence.setdefault(match.group(1), []).append(("tla+", rel, line_no, line.strip()))


def _scan_load_comments(text, rel, evidence):
    for line_no, line in enumerate(text.splitlines(), 1):
        if not _is_comment_line(line) or not LOAD_RE.search(line):
            continue
        for match in ID_RE.finditer(line):
            evidence.setdefault(match.group(1), []).append(("load", rel, line_no, line.strip()))


def _scan_ad9_build_check(root, evidence):
    """Recognize the genuinely executed AD-9 TLS build check.

    scripts/check-lints.py must reference both AD-9 and the fixture it
    loads, and the fixture must exist. A dedicated [AD-9] comment line in
    scripts/ also counts. The fixture file alone never counts.
    """
    fixture = root / "tests" / "lint-fixtures" / "src" / "ad_9_tls.rs"
    scripts_dir = root / "scripts"
    if not scripts_dir.is_dir():
        return
    for path in sorted(scripts_dir.rglob("*")):
        if not path.is_file() or path.suffix not in {".py", ".sh"}:
            continue
        if any(part in SKIP_DIRS or part.startswith(".") for part in path.relative_to(root).parts):
            continue
        text = path.read_text(encoding="utf-8", errors="ignore")
        rel = str(path.relative_to(root))
        if "[AD-9]" in text:
            evidence.setdefault("AD-9", []).append(("build-check", rel, 1, "[AD-9]"))
        elif "AD-9" in text and "ad_9_tls.rs" in text and fixture.is_file():
            evidence.setdefault("AD-9", []).append(
                ("build-check", rel, 1, "AD-9 TLS pass loads tests/lint-fixtures/src/ad_9_tls.rs")
            )


def scan_root(root):
    root = Path(root)
    evidence = {}
    for top in SCAN_DIRS:
        base = root / top
        if not base.is_dir():
            continue
        for path in sorted(base.rglob("*")):
            if not path.is_file():
                continue
            rel_parts = path.relative_to(root).parts
            if any(part in SKIP_DIRS or part.startswith(".") for part in rel_parts):
                continue
            if rel_parts[:2] == ("tests", "lint-fixtures"):
                continue
            suffix = path.suffix
            if suffix not in SOURCE_SCANNERS and suffix not in {".tla", ".py", ".sh"}:
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
            rel = str(path.relative_to(root))
            if suffix in SOURCE_SCANNERS:
                kind, scan = SOURCE_SCANNERS[suffix]
                for row_id, offset, detail in scan(text):
                    line_no = text.count("\n", 0, offset) + 1
                    evidence.setdefault(row_id, []).append((kind, rel, line_no, detail))
            elif suffix == ".tla":
                _scan_tla(text, rel, evidence)
            _scan_load_comments(text, rel, evidence)
    _scan_ad9_build_check(root, evidence)
    return evidence


def _same_value(actual, expected):
    # Treat TOML integers, floats, and booleans as distinct, unlike Python ==.
    if type(actual) is not type(expected):
        return False
    if isinstance(expected, dict):
        return actual.keys() == expected.keys() and all(
            _same_value(actual[key], value) for key, value in expected.items()
        )
    if isinstance(expected, list):
        return len(actual) == len(expected) and all(
            _same_value(left, right) for left, right in zip(actual, expected)
        )
    return actual == expected


def _field_errors(label, actual, expected):
    for key in sorted(actual.keys() | expected.keys()):
        if key not in actual:
            yield f"{label}: {key} is missing (expected {expected[key]!r})"
        elif key not in expected:
            yield f"{label}: unexpected {key} = {actual[key]!r}"
        elif not _same_value(actual[key], expected[key]):
            yield f"{label}: {key} = {actual[key]!r} (expected {expected[key]!r})"


def verify_map(root, data, current):
    """Compare generated values, independent of TOML formatting."""
    expected_rows = generate.expected_rows(*(root / path for path in generate.SOURCES.values()))
    yield from _field_errors("[meta]", data["meta"], {**generate.SOURCES, "current_milestone": current})
    for key in sorted(data.keys() - {"meta", "row"}):
        yield f"unexpected top-level field {key!r}"
    rows = data.get("row")
    if not isinstance(rows, list) or not all(isinstance(row, dict) for row in rows):
        yield "expected [[row]] entries"
        return
    expected_ids = [row["id"] for row in expected_rows]
    actual_ids = [row.get("id") for row in rows]
    if actual_ids != expected_ids:
        yield "ordered row IDs do not match docs/ledger.md"
        return
    for actual, expected in zip(rows, expected_rows):
        yield from _field_errors(expected["id"], actual, expected)


def evaluate(rows, evidence, current_milestone):
    order = generate.MILESTONE_ORDER
    current = order.index(current_milestone)
    results = []
    for row in rows:
        hits = evidence.get(row["id"], [])
        if hits:
            status = "tests"
        elif "waiver" in row:
            status = "waiver"
        else:
            status = "missing"
        due = order.index(row["milestone"]) <= current
        results.append({"row": row, "status": status, "evidence": hits, "due": due})
    return results


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default=None, help="repository root (default: parent of ledger/)")
    parser.add_argument("--rows", default=None, help="path to rows.toml (default: ledger/rows.toml)")
    parser.add_argument("--report", action="store_true", help="nonblocking for missing rows only")
    args = parser.parse_args(argv)

    script_dir = Path(__file__).resolve().parent
    root = Path(args.root).resolve() if args.root else script_dir.parent
    rows_path = Path(args.rows) if args.rows else root / "ledger" / "rows.toml"
    try:
        data = generate.read_map(rows_path)
        current = generate.current_milestone(data)
        stale = list(verify_map(root, data, current))
        if stale:
            for error in stale:
                print(f"stale map: {error}", file=sys.stderr)
            return 1
        evidence = scan_root(root)
        results = evaluate(data["row"], evidence, current)
    except (OSError, ValueError) as exc:
        print(f"ledger check failed: {exc}", file=sys.stderr)
        return 2

    for result in results:
        row = result["row"]
        if result["status"] == "tests":
            kind, rel, line_no, _detail = result["evidence"][0]
            print(f"{row['id']} tests {rel}:{line_no} ({kind})")
        elif result["status"] == "waiver":
            waiver = row["waiver"]
            print(f"{row['id']} waiver {waiver.get('decision', '')} {waiver.get('reason', '')}".rstrip())
        else:
            print(f"{row['id']} missing")

    counts = {status: sum(1 for r in results if r["status"] == status) for status in ("tests", "waiver", "missing")}
    due_missing = [r["row"]["id"] for r in results if r["status"] == "missing" and r["due"]]
    print(
        f"{counts['tests']} tests, {counts['waiver']} waiver, {counts['missing']} missing "
        f"({len(due_missing)} due missing, current milestone {current})"
    )
    if due_missing and not args.report:
        print(f"missing due rows: {', '.join(due_missing)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
