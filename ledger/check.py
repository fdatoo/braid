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
- Rust: a test function named wa_5_... (prefix, underscore, number).
  Filenames alone never count.
- TypeScript (Vitest and Playwright): a test/it/describe title that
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
import tomllib
from pathlib import Path

SCAN_DIRS = ("crates", "web", "spec", "scripts", "tests")
SKIP_DIRS = {
    ".git", ".opencode", ".venv", "__pycache__", "target", "node_modules",
    "dist", "coverage", ".vite", ".vite-temp", "playwright-report",
    "test-results", "blob-report", ".cache",
}
RUST_FN_RE = re.compile(
    r"^\s*(?:pub\s+(?:\([^)]*\)\s+)?)?(?:async\s+)?fn\s+([a-z]{2})_(\d+)(?:_|\(|\s|$)",
    re.MULTILINE,
)
ID_RE = re.compile(r"\[([A-Z]{2}-\d+)\]")
LOAD_RE = re.compile(r"\bLOAD\b")
TEST_KEYWORD_RE = re.compile(r"\b(?:test|it|describe)\b")


def load_rows(path):
    with open(path, "rb") as handle:
        data = tomllib.load(handle)
    meta = data.get("meta", {})
    current = meta.get("current_milestone")
    if not current:
        raise ValueError(f"{path}: [meta] current_milestone is required")
    rows = data.get("row", [])
    if not rows:
        raise ValueError(f"{path}: no [[row]] entries found")
    return current, rows


def milestone_number(milestone):
    match = re.fullmatch(r"M(\d+)", str(milestone))
    if not match:
        raise ValueError(f"invalid milestone {milestone!r}")
    return int(match.group(1))


def _is_comment_line(line):
    stripped = line.strip()
    return stripped.startswith(("//", "#", "(*", "*", "<!--"))


def _scan_rust(text, rel, evidence):
    for match in RUST_FN_RE.finditer(text):
        row_id = f"{match.group(1).upper()}-{match.group(2)}"
        line_no = text.count("\n", 0, match.start()) + 1
        evidence.setdefault(row_id, []).append(("rust", rel, line_no, match.group(0).strip()))


def _parse_ts_test_call(text, start):
    """Return the [ID] a test/it/describe call starts with, or None.

    Handles test("..."), test.only("..."), and
    test.each([...])("[ID] ...", ...).
    """
    pos = TEST_KEYWORD_RE.match(text, start).end()
    while True:
        while pos < len(text) and text[pos].isspace():
            pos += 1
        if pos < len(text) and text[pos] == ".":
            pos += 1
            while pos < len(text) and (text[pos].isalnum() or text[pos] in "_$"):
                pos += 1
            continue
        break
    while pos < len(text) and text[pos].isspace():
        pos += 1
    if pos < len(text) and text[pos] == "(":
        pos += 1
        while pos < len(text) and text[pos].isspace():
            pos += 1
    if pos < len(text) and text[pos] == "[":
        depth = 0
        while pos < len(text):
            if text[pos] == "[":
                depth += 1
            elif text[pos] == "]":
                depth -= 1
                if depth == 0:
                    pos += 1
                    break
            pos += 1
        while pos < len(text) and text[pos].isspace():
            pos += 1
        if pos < len(text) and text[pos] == ")":
            pos += 1
            while pos < len(text) and text[pos].isspace():
                pos += 1
        if pos < len(text) and text[pos] == "(":
            pos += 1
            while pos < len(text) and text[pos].isspace():
                pos += 1
    if pos < len(text) and text[pos] in "\"'`":
        match = ID_RE.match(text, pos + 1)
        if match:
            return match.group(1)
    return None


def _scan_typescript(text, rel, evidence):
    for match in TEST_KEYWORD_RE.finditer(text):
        row_id = _parse_ts_test_call(text, match.start())
        if row_id:
            line_no = text.count("\n", 0, match.start()) + 1
            evidence.setdefault(row_id, []).append(("typescript", rel, line_no, row_id))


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
            text = path.read_text(encoding="utf-8", errors="ignore")
            rel = str(path.relative_to(root))
            if path.suffix == ".rs":
                _scan_rust(text, rel, evidence)
                _scan_load_comments(text, rel, evidence)
            elif path.suffix in {".ts", ".tsx"}:
                _scan_typescript(text, rel, evidence)
                _scan_load_comments(text, rel, evidence)
            elif path.suffix == ".tla":
                _scan_tla(text, rel, evidence)
                _scan_load_comments(text, rel, evidence)
            elif path.suffix in {".py", ".sh"}:
                _scan_load_comments(text, rel, evidence)
    _scan_ad9_build_check(root, evidence)
    return evidence


def verify_map(root, rows):
    """Return stale-map errors; empty when docs/ is absent (scanner-only root)."""
    ledger_path = Path(root) / "docs" / "ledger.md"
    sequencing_path = Path(root) / "docs" / "design" / "18-sequencing.md"
    if not ledger_path.is_file() or not sequencing_path.is_file():
        return []
    try:
        import generate
    except ImportError:
        generate = None
    if generate is None:
        return []
    errors = []
    expected_rows = generate.parse_ledger(ledger_path)
    expected_ids = [row["id"] for row in expected_rows]
    actual_ids = [row["id"] for row in rows]
    if actual_ids != expected_ids:
        errors.append(
            f"rows.toml IDs do not match docs/ledger.md: "
            f"missing={sorted(set(expected_ids) - set(actual_ids))} "
            f"extra={sorted(set(actual_ids) - set(expected_ids))}"
        )
    assignments = generate.parse_milestones(sequencing_path, expected_ids)
    for row in rows:
        if "waiver" in row or row["id"] not in assignments:
            continue
        milestone, rechecked = assignments[row["id"]]
        if row.get("milestone") != milestone:
            errors.append(
                f"{row['id']}: milestone {row.get('milestone')!r} != section 18 {milestone!r}"
            )
        if list(row.get("rechecked_in", [])) != rechecked:
            errors.append(
                f"{row['id']}: rechecked_in {row.get('rechecked_in')} != section 18 {rechecked}"
            )
    return errors


def evaluate(rows, evidence, current_milestone):
    current = milestone_number(current_milestone)
    results = []
    for row in rows:
        hits = evidence.get(row["id"], [])
        if hits:
            status = "tests"
        elif "waiver" in row:
            status = "waiver"
        else:
            status = "missing"
        due = milestone_number(row["milestone"]) <= current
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
    rows_path = Path(args.rows) if args.rows else script_dir / "rows.toml"
    try:
        current, rows = load_rows(rows_path)
        evidence = scan_root(root)
        results = evaluate(rows, evidence, current)
        stale = verify_map(root, rows)
    except (OSError, ValueError, tomllib.TOMLDecodeError) as exc:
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
    if stale:
        for error in stale:
            print(f"stale map: {error}", file=sys.stderr)
        return 1
    if due_missing and not args.report:
        print(f"missing due rows: {', '.join(due_missing)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
