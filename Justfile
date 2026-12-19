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

dst:
    python3 -B -m unittest discover -s scripts -p test_dst.py
    python3 scripts/dst.py just dst-seed

replay $seed:
    python3 scripts/dst.py --seed "$seed" just dst-seed

dst-seed:
    @echo "DST workload not present yet (seed $BRAID_SEED)."

pbt:
    @echo "PBT harness not present yet."

diff:
    @echo "DIFF harness not present yet."

adv:
    @echo "ADV harness not present yet."

load-constrained:
    @echo "Constrained LOAD harness not present yet (BRA-52)."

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
