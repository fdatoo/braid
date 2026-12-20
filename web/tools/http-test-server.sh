#!/usr/bin/env bash
set -euo pipefail

data=$(mktemp -d "${TMPDIR:-/tmp}/braid-http-test.XXXXXXXX")
trap 'rm -rf -- "$data"' EXIT
printf 'http_port = %s\n' "$BRAID_HTTP_TEST_PORT" > "$data/braid.toml"

set --
if [[ ${BRAID_HTTP_TEST_DEV:-} != 1 ]]; then
    set -- --release
fi
# Operator stdout contains the one-time setup credential. Only stderr may
# reach the Playwright process log.
cargo run --locked "$@" -p braid-server --bin braid -- serve --data "$data" >/dev/null &
server=$!
trap 'kill -TERM "$server" 2>/dev/null || true; wait "$server" || true; exit 0' TERM INT
wait "$server"
