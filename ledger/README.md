# Ledger data

This directory maps rows from the [scar ledger](../docs/ledger.md) to
tagged tests. It is the Python equivalent of `cargo xtask ledger`: the
Rust xtask does not exist yet, so `check.py` is the gate CI runs.

## Files

- `rows.toml` is generated. Do not edit it by hand. Regenerate it with
  `python3 ledger/generate.py` after changing `docs/ledger.md` or
  `docs/design/18-sequencing.md`.
- `generate.py` parses the 118 rows, slices and titles from
  `docs/ledger.md` and expands the milestone ranges in section 18 of
  `docs/design/18-sequencing.md` into owning milestones. The first
  milestone that mentions a row owns it; later mentions become
  `rechecked_in`. WA-8 is the only waiver, recorded with decision D27
  (SAML is out of scope for 1.0). Section 18 assigns WA-8 no milestone,
  so it is recorded as M9, where the waiver applies.
- `check.py` checks the generated map against its sources, then scans the
  workspace and reports each row as `tests`, `waiver` or `missing`.
- `source_scan.py` recognizes tagged Rust and TypeScript test declarations
  using only the Python standard library.
- `test_check.py` covers the scanner, the gates and regeneration.

## Current milestone

The current milestone is defined in exactly one place:
`[meta] current_milestone` in `rows.toml`. `check.py` reads it from
there. Regenerating without arguments preserves the current milestone
from the output file. To advance it, run
`python3 ledger/generate.py --current-milestone M1`. Pass the milestone
explicitly when creating a map or replacing a file with no valid milestone.

## Running the check

```sh
python3 -B -m unittest discover -s ledger
python3 -B ledger/check.py --report
python3 -B ledger/check.py
```

Default mode fails when a row owned by the current or an earlier
milestone is missing. `--report` is nonblocking for missing rows only,
until BRA-59; a stale `rows.toml` still fails in both modes. Stale
means the map differs from the generated values, including IDs, titles,
slices, test kinds, owning milestones, rechecks, notes and the exact D27
waiver for WA-8. Both source documents are required.

`--root PATH` checks a different checkout without modifying it, for
example `python3 -B ledger/check.py --root /path/to/main --report`.
The map defaults to `ledger/rows.toml` under that root. `--rows PATH`
overrides its location.

## How a test is recognized

Only `crates/`, `web/`, `spec/`, `scripts/` and `tests/` under the root
are scanned. Hidden directories and build output (`target/`,
`node_modules/`, `dist/`, and similar) are skipped, so other worktrees
are never scanned. Filenames alone never count as tests.

- Rust: a function marked `#[test]` or `#[tokio::test]` and named
  `wa_5_...`, with the lowercase prefix and number. Tests inside
  `proptest!` count; helpers, ignored tests and quoted examples do not.
  A `cfg` gate must be provably true from `test` and the `all`, `any` and
  `not` predicates. Target or feature predicates are unknown, not assumed
  enabled. This also applies to `cfg_attr` that can disable or ignore a
  test and to enclosing inline and conventional file modules.
- TypeScript, including Playwright: a `test` or `it` declaration with a
  literal title starting with `[WA-11]` and an inline arrow or function
  callback. This includes `test.each([...])("[WA-11] rejects %s (%s)", ...)`.
  A callback reference or factory call is not evidence. Suite titles,
  commented or quoted examples, and tests declared with `.skip`, `.todo`
  or `.fixme` or inside a skipped suite do not count.
- TLA+: a dedicated comment line in `spec/`, for example
  `(* [MQ-1] main only fast-forwards *)`.
- LOAD: a standalone line in an actual comment beginning with
  `LOAD: [SC-3]`, for example `// LOAD: [SC-3] empty-push p99 budget`.
  Use Rust, TypeScript, Python or TLA+ comments, including block comments
  where the language supports them. In TSX only file-header comments
  count, so JSX text cannot supply a tag. For a shell-driven check, tag
  its runner in one of the supported languages, not the shell script.

The scanner checks source declarations. It does not execute tests or
resolve Cargo targets, custom module loaders, arbitrary macro expansions,
runner filters or dynamic test registrations. The test suites still
establish what ran and passed.

## AD-9 and build checks

The scanner recognizes AD-9 from the `[AD-9]` comment immediately above
the TLS `check_fixture` call in `scripts/check-lints.py`. The call must
be a direct statement in `main`, wired to the script entry point, and the
TLS lint config and fixture must exist. Strings, standalone tags, unused
functions and the fixture itself are not evidence. `just rust` runs this
check through `scripts/check-lints.sh`; the ledger checks its source
wiring without executing the checkout. `tests/lint-fixtures/` is excluded
from Rust test discovery because those files are inputs to lints.

Rows whose Test column mentions a CI check (for example UP-3, the
upgrade matrix, and RS-7, the SSH audit) carry a `CI` kind and a note
in `rows.toml`. The scanner reports them missing until a tagged test
or build-check evidence appears, which is the intended signal.

## Agent-specific and rechecked rows

M3 owns CI-1 to CI-17 except agent-specific parts; the agent-specific
parts (agent trust tiers) are rechecked in M6, and every CI row carries
that note. MQ rows are re-checked with stack units in M7, RS-3 is
rechecked in M7 for stacked state, SC-5 is rechecked in M9, and WA-5
is also listed in M6. These appear as `rechecked_in` in `rows.toml`.
