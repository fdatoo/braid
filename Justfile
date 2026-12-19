default:
    @just --list

rust:
    cargo fmt --all --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    @if [ -f scripts/check-lints.sh ]; then bash scripts/check-lints.sh; else echo "Runtime lint fixtures not present yet (BRA-7)."; fi
    cargo test --locked --workspace

build:
    cargo build --locked --workspace

deny:
    cargo deny --locked check

dst: (_pending-suite "DST" "No simulator workload is wired (BRA-31, BRA-58). This job exercises only the seed harness.")
    python3 -B -m unittest discover -s scripts -p test_dst.py
    python3 scripts/dst.py just dst-seed

replay $seed:
    python3 scripts/dst.py --seed "$seed" just dst-seed

dst-seed:
    @echo "DST workload not present yet (seed $BRAID_SEED)."

pbt: (_pending-suite "PBT" "No property test suite is wired (BRA-17, BRA-26).")

diff: (_pending-suite "DIFF" "No Git differential suite is wired (Git M1).")

adv: (_pending-suite "ADV" "No adversarial fixture suite is wired (BRA-29).")

load-constrained: (_pending-suite "LOAD-constrained" "No constrained load suite is wired (BRA-52, BRA-59).")

[private]
_pending-suite $SUITE $DETAIL:
    #!/bin/sh
    set -eu
    if [ "${GITHUB_ACTIONS:-}" = true ]; then
        printf '::warning title=%s pending::%s\n' "$SUITE" "$DETAIL"
    else
        printf '%s pending: %s\n' "$SUITE" "$DETAIL"
    fi
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
        printf '### %s pending\n\n%s\n\n' "$SUITE" "$DETAIL" >> "$GITHUB_STEP_SUMMARY"
    fi

web:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ ! -f web/package.json ]]; then
        echo "Web checks skipped: scaffold not present yet (BRA-9)."
        exit 0
    fi
    cd web
    pnpm install --frozen-lockfile
    pnpm run --if-present lint
    pnpm run typecheck
    pnpm run test
    pnpm run build
    if [[ ${CI:-} == true && $(uname -s) == Linux ]]; then
        pnpm exec playwright install --with-deps chromium
    else
        pnpm exec playwright install chromium
    fi
    pnpm run test:e2e
