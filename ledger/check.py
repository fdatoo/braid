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
- LOAD: a dedicated comment line starting with LOAD: [SC-3], for
  example // LOAD: [SC-3] empty-push p99 budget.
- AD-9: a tagged test, or the TLS build check in scripts/check-lints.py
  that loads tests/lint-fixtures/src/ad_9_tls.rs. The fixture file alone
  is not a test, and tests/lint-fixtures/ is excluded from the Rust scan.

Only crates/, web/, spec/, scripts/ and tests/ under --root are scanned.
Hidden directories and build output (target/, node_modules/, dist/, ...)
are skipped, so other worktrees are never scanned.
"""

import argparse
import ast
import io
import re
import sys
import tokenize
from pathlib import Path

import generate
from source_scan import scan_rust, scan_typescript, tla_comments

SCAN_DIRS = ("crates", "web", "spec", "scripts", "tests")
SKIP_DIRS = {
    ".git", ".opencode", ".venv", "__pycache__", "target", "node_modules",
    "dist", "coverage", ".vite", ".vite-temp", "playwright-report",
    "test-results", "blob-report", ".cache",
}
ID_RE = re.compile(r"\[([A-Z]{2}-\d+)\]")
LOAD_RE = re.compile(r"LOAD:\s*" + ID_RE.pattern)
AD9_TAG = re.compile(r"\[AD-9\](?:\s|:|$)")


def _comment_lines(text, spans):
    line_no, previous = 1, 0
    for start, end in spans:
        line_no += text.count("\n", previous, start)
        previous = start
        first = text.rfind("\n", 0, start) + 1
        delimiter = text[start:start + 2]
        closer = {"/*": "*/", "(*": "*)"}.get(delimiter)
        body = text[start + 2:end]
        if closer:
            body = body.removesuffix(closer)
        for i, line in enumerate(body.split("\n")):
            if i == 0 and text[first:start].strip():
                continue
            line = line.strip()
            if closer:
                line = line.removeprefix("*").lstrip()
            yield line_no + i, line


def _python_comment_lines(text):
    try:
        tokens = list(tokenize.generate_tokens(io.StringIO(text).readline))
    except (tokenize.TokenError, SyntaxError):
        return
    for tok in tokens:
        if tok.type == tokenize.COMMENT and not tok.line[:tok.start[1]].strip():
            yield tok.start[0], tok.string[1:].strip()


def _scan_comment_tags(lines, suffix, rel, evidence):
    for line_no, line in lines:
        if match := LOAD_RE.match(line):
            evidence.setdefault(match[1], []).append(("load", rel, line_no, line))
        elif suffix == ".tla" and (match := ID_RE.match(line)):
            evidence.setdefault(match[1], []).append(("tla+", rel, line_no, line))


def _fixture_check_validates(func):
    """Require a real fixture validation path, not an inert definition.

    The body must run Clippy on the fixture, read the fixture, and fail on a
    diagnostic mismatch. A definition that merely exists, or one that calls
    Clippy without checking its diagnostics, is not evidence.
    """
    nodes = list(ast.walk(func))
    if not any(
        isinstance(node, ast.Call) and isinstance(node.func, ast.Name)
        and node.func.id == "clippy"
        for node in nodes
    ):
        return False
    if not any(isinstance(node, ast.Raise) for node in nodes):
        return False
    if not any(
        isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
        and node.func.attr == "read_text"
        for node in nodes
    ):
        return False
    return any(
        (isinstance(node, ast.BinOp) and isinstance(node.op, ast.Sub))
        or isinstance(node, ast.Compare)
        for node in nodes
    )


def _scan_ad9_build_check(root, evidence):
    """Match the dedicated TLS fixture call, without executing checkout code."""
    rel = "scripts/check-lints.py"
    if not all((root / path).is_file() for path in (
        rel, "tests/lint-fixtures/src/ad_9_tls.rs", "scripts/tls-lints/clippy.toml",
    )):
        return
    text = (root / rel).read_text(encoding="utf-8")
    try:
        tree = ast.parse(text)
    except SyntaxError:
        return
    marked = {line + 1 for line, body in _python_comment_lines(text) if AD9_TAG.match(body)}
    main = None
    fixture_check = None
    calls_main = False
    for stmt in tree.body:
        match stmt:
            case ast.FunctionDef(name="check_fixture"):
                fixture_check = stmt
            case ast.FunctionDef(name="main", body=body, decorator_list=[]):
                main = body
            case ast.If(
                test=ast.Compare(left=ast.Name(id="__name__"), ops=[ast.Eq()],
                                 comparators=[ast.Constant(value="__main__")]),
                body=[ast.Expr(value=ast.Call(func=ast.Name(id="main"), args=[], keywords=[]))],
            ):
                calls_main = True
    if main is None or fixture_check is None or not calls_main:
        return
    if not _fixture_check_validates(fixture_check):
        return
    for stmt in main:
        if not isinstance(stmt, (ast.Expr, ast.Assign)):
            # This check must be a straight-line statement in main.
            break
        if stmt.lineno not in marked:
            continue
        match stmt:
            case ast.Expr(value=ast.Call(func=ast.Name(id="check_fixture"), args=[
                ast.Name(id="TLS_CONFIG"),
                ast.BinOp(left=ast.Name(id="FIXTURES"), op=ast.Div(),
                          right=ast.Constant(value="src/ad_9_tls.rs")),
                ast.Constant(value="--features"), ast.Constant(value="tls"),
            ], keywords=keywords)) if any(
                keyword.arg == "level" and isinstance(keyword.value, ast.Constant)
                and keyword.value.value == "warning" for keyword in keywords
            ):
                evidence.setdefault("AD-9", []).append(
                    ("build-check", rel, stmt.lineno, "TLS negative fixture check")
                )
                return


def _disabled_rust_files(modules):
    """Return file modules not reachable from an entry root via enabled edges.

    Entry roots are files no module declaration targets. Reachability follows
    only enabled edges, so a file declared by both an enabled and a disabled
    module still counts, while descendants of a disabled-only module stay
    unreachable.
    """
    targeted = {child for edges, _ in modules.values() for child, _ in edges}
    reachable = set()
    pending = [path for path in modules if path not in targeted]
    while pending:
        path = pending.pop()
        if path in reachable or path not in modules:
            continue
        reachable.add(path)
        pending.extend(child for child, active in modules[path][0] if active)
    return {rel for path, (_, rel) in modules.items() if path not in reachable}


def scan_root(root):
    root = Path(root)
    evidence = {}
    modules = {}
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
            if suffix not in {".rs", ".ts", ".tsx", ".tla", ".py"}:
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
            rel = str(path.relative_to(root))
            if suffix == ".py":
                _scan_comment_tags(_python_comment_lines(text), suffix, rel, evidence)
                continue
            if suffix == ".tla":
                _scan_comment_tags(_comment_lines(text, tla_comments(text)), suffix, rel, evidence)
                continue
            comments = []
            if suffix == ".rs":
                edges = []
                modules[path.resolve()] = (edges, rel)
                kind, hits = "rust", scan_rust(text, path, comments, edges)
            else:
                kind, hits = "typescript", scan_typescript(text, comments, jsx=suffix == ".tsx")
            for row_id, offset, detail in hits:
                line_no = text.count("\n", 0, offset) + 1
                evidence.setdefault(row_id, []).append((kind, rel, line_no, detail))
            _scan_comment_tags(_comment_lines(text, comments), suffix, rel, evidence)
    disabled = _disabled_rust_files(modules)
    for row_id, hits in list(evidence.items()):
        kept = [hit for hit in hits if hit[0] != "rust" or hit[1] not in disabled]
        if kept:
            evidence[row_id] = kept
        else:
            del evidence[row_id]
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
            print(f"{row['id']} missing (due {row['milestone']})")

    counts = {status: sum(1 for r in results if r["status"] == status) for status in ("tests", "waiver", "missing")}
    due_missing = [r["row"]["id"] for r in results if r["status"] == "missing" and r["due"]]
    print(
        f"{counts['tests']} tests, {counts['waiver']} waiver, {counts['missing']} missing "
        f"({len(due_missing)} due missing, current milestone {current})"
    )
    if due_missing:
        print(f"missing due rows: {', '.join(due_missing)}", file=sys.stdout if args.report else sys.stderr)
        if not args.report:
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
