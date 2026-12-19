# SQLite upgrade fixtures

Each `v<N>/` contains the three database files produced by starting an empty
instance with the production migration registry through version `N`. These
are schema versions, not release tags. Version 1 starts the supported lineage.
The files contain migration history and bootstrap rows, not user data.

To generate or refresh a fixture, run this from the repository root:

```sh
scripts/schema-fixture.sh 1
```

The script uses the bundled SQLite and a fixed timestamp. It runs startup in a
scratch directory and copies only the closed databases, without WAL files,
rollback journals or upgrade snapshots. Review and commit the three files.
An unreleased baseline can be regenerated if it changes. Once a schema has
shipped, keep its fixture and generator and make changes in a new migration.

When adding migration `N`:

1. Keep the existing fixtures and generate `v<N>/` with the script. The
   workspace suite requires a fixture for every migration version and checks
   its schema and bootstrap rows against that version's migration prefix.
2. Register a row generator for the new version in
   `crates/braid-db-sqlite/src/migrations/tests/fixtures.rs`. Reuse recipes where
   the old constraints still match. Read column types and nullability from
   the fixture. Supply values for coupled checks and foreign keys, then let
   SQLite enforce the fixture's original constraints. Generated rows that
   violate those constraints fail the test instead of being discarded. Do not
   use current domain constructors to populate an old database.
3. Add a hook to `EXPECTATIONS` for migration `N`. Derive expected rows from
   the before image, including how old `NULL` values, keys, and relationships
   should carry over. The hook can leave the image unchanged for a migration
   that does not change rows. Hooks run after each commit on the direct path
   from each fixture to head. Include new or removed tables in the expected
   image and use the snapshot's column order and binary sort order.

Run `cargo test --locked -p braid-db-sqlite --lib up_2_` for the fixture matrix
and row properties. To replay a property run with a known seed, set
`PROPTEST_RNG_SEED` to that seed. Failures identify the source version and print
the smallest generated case found.
