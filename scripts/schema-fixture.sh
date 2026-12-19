#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || ! $1 =~ ^[1-9][0-9]*$ ]]; then
    echo "Usage: $0 <schema version>" >&2
    exit 2
fi

cd "$(dirname "$0")/.."
scratch=$(mktemp -d "${TMPDIR:-/tmp}/braid-schema.XXXXXXXX")
trap 'rm -rf "$scratch"' EXIT
BRAID_SCHEMA_FIXTURE_VERSION=$1 BRAID_SCHEMA_FIXTURE_DATA=$scratch \
    cargo test --locked -p braid-db-sqlite --lib \
    migrations::tests::fixtures::generate_schema_fixture -- --ignored --exact

destination="tests/fixtures/schema/v$1"
mkdir -p "$destination"
for name in meta stream search; do
    cp "$scratch/db/$name.db" "$destination/$name.db"
done
printf 'Wrote schema %s to %s\n' "$1" "$destination"
