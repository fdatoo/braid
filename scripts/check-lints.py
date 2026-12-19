"""Check the D2 and AD-9 Rust boundaries and their negative fixtures."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib


ROOT = Path(__file__).resolve().parent.parent
TLS_CONFIG = ROOT / "scripts/tls-lints"
FIXTURES = ROOT / "tests/lint-fixtures"
D2_CRATES = {
    "braid-net": "crates/braid-net",
    "braid-rt": "crates/braid-rt",
    "rt-sim": "crates/braid-rt/rt-sim",
    "rt-tokio": "crates/braid-rt/rt-tokio",
}
D2_ALLOW = "#![allow(clippy::disallowed_methods, clippy::disallowed_types)]"
D2_LINT = re.compile(r"\bdisallowed_(?:methods?|types?)\b")
METHODS = "clippy::disallowed_methods"
TYPES = "clippy::disallowed_types"
D2_MANIFESTS = {str(ROOT / path / "Cargo.toml") for path in D2_CRATES.values()}


def check_d2_boundary():
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version=1", "--no-deps"]
    )
    exemptions = {ROOT / path / "src/lib.rs" for path in D2_CRATES.values()}
    sources = set()
    for package in json.loads(metadata)["packages"]:
        crate = Path(package["manifest_path"]).parent
        exempt = D2_CRATES.get(package["name"])
        if (exempt is None or ROOT / exempt != crate) and any(
            dep["name"] == "tokio" for dep in package["dependencies"]
        ):
            raise SystemExit(f"{crate.relative_to(ROOT)}: use braid-rt instead of depending on Tokio (D2)")
        sources.update(
            path for path in crate.rglob("*.rs")
            if "target" not in path.relative_to(crate).parts
        )
        sources.update(Path(target["src_path"]) for target in package["targets"])

    for path in sorted(sources):
        lines = path.read_text().splitlines()
        matches = [(i, line.strip()) for i, line in enumerate(lines, 1) if D2_LINT.search(line)]
        if path in exemptions and [line for _, line in matches] == [D2_ALLOW]:
            continue
        if matches or path in exemptions:
            line = matches[0][0] if matches else 1
            raise SystemExit(f"{path.relative_to(ROOT)}:{line}: unexpected D2 lint exemption")


def clippy(config, *args, lints=()):
    env = {**os.environ, "CLIPPY_CONF_DIR": str(config)}
    result = subprocess.run(
        ["cargo", "clippy", "--quiet", "--locked", "--message-format=json", *args, "--", *lints],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    diagnostics = [
        (record["manifest_path"], record["message"])
        for line in result.stdout.splitlines()
        if (record := json.loads(line))["reason"] == "compiler-message"
    ]
    return result, diagnostics


def show(diagnostics):
    for diagnostic in diagnostics:
        print(diagnostic["rendered"] or diagnostic["message"], file=sys.stderr, end="\n")


def lint_code(diagnostic):
    return (diagnostic["code"] or {}).get("code")


def check_workspace(config, *lints, exempt=frozenset()):
    result, diagnostics = clippy(
        config, "--workspace", "--all-targets", "--all-features", lints=("-D", "warnings", *lints)
    )
    violations = [
        d for manifest, d in diagnostics
        if manifest not in exempt and lint_code(d) in (METHODS, TYPES)
    ]
    if result.returncode or violations:
        if result.returncode:
            print(result.stderr, file=sys.stderr, end="")
            show(d for _, d in diagnostics)
        else:
            show(violations)
        raise SystemExit(f"workspace lint failed with {config.relative_to(ROOT) / 'clippy.toml'}")


def check_fixture(config, fixture, *features, lints, level):
    result, messages = clippy(
        config,
        "--manifest-path", str(FIXTURES / "Cargo.toml"),
        "--target-dir", str(ROOT / "target/lint-fixtures"),
        *features,
        lints=lints,
    )
    diagnostics = [d for _, d in messages]
    # A dependency, parse, or type error must never count as a passing fixture.
    unexpected = [
        d for d in diagnostics
        if d["level"] == "error" and lint_code(d) not in (METHODS, TYPES)
    ]
    if result.returncode != (101 if level == "error" else 0) or unexpected:
        print(result.stderr, file=sys.stderr, end="")
        show(diagnostics)
        raise SystemExit(f"{fixture.stem}: unexpected Clippy exit status {result.returncode} or diagnostic")

    text = fixture.read_text().splitlines()
    expected = {
        (i, f"clippy::disallowed_{m[1]}")
        for i, line in enumerate(text, 1)
        if (m := re.search(r"// (methods|types)$", line))
    }
    seen = set()
    for diagnostic in diagnostics:
        code = lint_code(diagnostic)
        if code not in (METHODS, TYPES) or diagnostic["level"] != level:
            continue
        for span in diagnostic["spans"]:
            if span["is_primary"] and (FIXTURES / span["file_name"]) == fixture:
                seen.add((span["line_start"], code))

    # Each configured path must produce a diagnostic, even if a future edit
    # forgets to add a marked fixture line for it.
    with (config / "clippy.toml").open("rb") as file:
        rules = tomllib.load(file)
    configured = {path for paths in rules.values() for path in paths}
    reported = {
        match[1]
        for d in diagnostics
        if lint_code(d) in (METHODS, TYPES) and d["level"] == level
        if (match := re.search(r"`([^`]+)`", d["message"]))
    }
    if not expected or expected - seen or configured != reported:
        for line, code in sorted(expected - seen):
            print(f"{fixture.relative_to(ROOT)}:{line}: expected {code}", file=sys.stderr)
        for path in sorted(configured - reported):
            print(f"{fixture.stem}: no Clippy diagnostic for {path}", file=sys.stderr)
        for path in sorted(reported - configured):
            print(f"{fixture.stem}: unexpected Clippy diagnostic for {path}", file=sys.stderr)
        raise SystemExit(f"{fixture.stem}: fixture check failed")

    print(f"{fixture.stem}: {len(expected)} marked violations checked", flush=True)


def main():
    check_d2_boundary()
    # Force-warn keeps lint groups and source attributes from silencing the
    # gate. The TLS pass loads only AD-9 rules and has no exemptions.
    tls_lints = ("--force-warn", METHODS)
    check_workspace(ROOT, *tls_lints, "--force-warn", TYPES, exempt=D2_MANIFESTS)
    check_workspace(TLS_CONFIG, *tls_lints)
    check_fixture(
        ROOT, FIXTURES / "src/ambient.rs",
        lints=("-D", METHODS, "-D", TYPES), level="error",
    )
    check_fixture(
        TLS_CONFIG, FIXTURES / "src/ad_9_tls.rs", "--features", "tls",
        lints=tls_lints, level="warning",
    )


if __name__ == "__main__":
    main()
