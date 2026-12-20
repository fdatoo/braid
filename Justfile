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

[private]
ledger-tests:
    python3 -B -m unittest discover -s ledger

ledger: ledger-tests
    python3 -B ledger/check.py

# BRA-59 switches CI to the strict recipe once all M0 rows are covered.
ledger-report: ledger-tests
    python3 -B ledger/check.py --report

dst: (_pending-suite "DST" "Runtime, credential, database and simulator checks. Sign-in with crashes is pending (BRA-58).")
    python3 -B -m unittest discover -s scripts -p test_dst.py
    python3 scripts/dst.py just dst-seed

replay $seed:
    python3 scripts/dst.py --seed "$seed" just dst-seed

dst-seed:
    cargo test --locked -p rt-sim --test simulation
    cargo test --locked -p braid-api --lib wa_5_
    cargo test --locked -p braid-api --lib identity::workload::dst_
    cargo test --locked -p braid-api --lib identity::shell::tests::dst_
    cargo test --locked -p braid-api --lib identity::passkey::tests::dst_
    cargo test --locked -p braid-api --test http_transport simulated_http
    cargo test --locked -p braid-api --lib op_1_admission_
    cargo test --locked -p braid-api --lib dst_session_wire_
    cargo test --locked -p braid-api --lib ad_6_expiry_between_cookie_verification_and_revoke_returns_401
    cargo test --locked -p braid-api --lib dst_password_http_
    cargo test --locked -p braid-api --lib dst_totp_http_
    cargo test --locked -p braid-api --lib ad_5_enrollment_confirmation_race_returns_one_committed_recovery_set
    cargo test --locked -p braid-api --lib setup::tests::dst_d48_
    cargo test --locked -p braid-api --test live_events dst_live_events_over_simulated_http
    cargo test --locked -p braid-sim --test live_events
    cargo test --locked -p braid-db-mem --test conformance simulated_m0_interleavings
    cargo test --locked -p braid-sim --test outbox crash_replays_commits_and_effects_without_a_checkpoint -- --exact
    cargo test --locked -p braid-db-sqlite --lib worker::tests::crash::
    cargo test --locked -p braid-db-sqlite --test conformance
    cargo xtask sim --seed "$BRAID_SEED"

pbt:
    cargo test --locked -p braid-authz --test matrix
    cargo test --locked -p braid-api --lib wa_6_
    cargo test --locked -p braid-api --lib ad_10_
    cargo test --locked -p braid-api --lib identity::tests::
    cargo test --locked -p braid-api --lib ad_6_disabled_account_never_gets_a_passkey_session
    cargo test --locked -p braid-api --lib identity::limits::
    cargo test --locked -p braid-api --lib token_bucket_matches_credit_model
    cargo test --locked -p braid-api --lib ad_6_disabled_accounts_neither_reuse_nor_gain_cookies
    cargo test --locked -p braid-db-mem --test conformance
    cargo test --locked -p braid-db-sqlite --test conformance
    cargo test --locked -p braid-db-sqlite --lib up_2_

diff: (_pending-suite "DIFF" "SQLite versus memory. Git differential tests start in M1.")
    cargo test --locked -p braid-db-sqlite --test conformance pbt_m0_operations

adv:
    cargo test --locked -p braid-api --lib wa_7_
    cargo test --locked -p braid-api --lib ad_4_
    cargo test --locked -p braid-api --test http_transport
    cargo test --locked -p braid-api --test live_events
    cargo test --locked -p braid-api --lib ad_6_live_browser_routes_reject_forged_csrf_and_lost_authority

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
