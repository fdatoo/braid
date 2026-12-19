default:
    @just --list

rust:
    cargo fmt --all --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    bash scripts/check-lints.sh
    cargo test --locked --workspace

build:
    cargo build --locked --workspace

macos: build rust

deny:
    cargo deny --locked check

dst: (_pending-suite "DST" "Runtime replay, credential revocation and database interleavings. Whole-system workloads are pending (BRA-31, BRA-58).")
    python3 -B -m unittest discover -s scripts -p test_dst.py
    python3 scripts/dst.py just dst-seed

replay $seed:
    python3 scripts/dst.py --seed "$seed" just dst-seed

dst-seed:
    cargo test --locked -p rt-sim --test simulation replay_hash_and_output_are_seeded -- --exact
    cargo test --locked -p braid-api --lib wa_5_
    cargo test --locked -p braid-api --lib identity::workload::dst_
    cargo test --locked -p braid-db-mem --test conformance simulated_m0_interleavings

pbt: (_pending-suite "PBT" "Authorization, credentials and memory database checks. SQLite comparisons are pending (BRA-21).")
    cargo test --locked -p braid-authz --test matrix
    cargo test --locked -p braid-api --lib wa_6_
    cargo test --locked -p braid-api --lib identity::tests::
    cargo test --locked -p braid-api --lib identity::limits::
    cargo test --locked -p braid-db-mem --test conformance

diff: (_pending-suite "DIFF" "No Git differential suite is wired (Git M1).")

adv: (_pending-suite "ADV" "Password input only. HTTP edge fixtures are pending (BRA-29).")
    cargo test --locked -p braid-api --lib wa_7_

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
    pnpm run lint
    pnpm run typecheck
    pnpm run test
    pnpm run build
    if [[ ${CI:-} == true && $(uname -s) == Linux ]]; then
        pnpm exec playwright install --with-deps chromium
    else
        pnpm exec playwright install chromium
    fi
    pnpm run test:e2e
