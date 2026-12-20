//! UP-2 uses checked-in SQLite images as the source of old constraints.

use super::*;
use futures_util::AsyncWriteExt;
use proptest::{prelude::*, test_runner::TestRunner};
use rusqlite::{params_from_iter, types::Value};
use std::{collections::BTreeMap, sync::Mutex};

mod v1;
mod v2;
mod v3;

const REGENERATE: &str = "scripts/schema-fixture.sh";
const EPOCH: Timestamp = Timestamp::from_unix_micros(0);

// Index zero describes migration 2. Migration 1 bootstraps an empty database.
// Each hook maps the pre-migration rows to their expected post-migration form.
// An intentional no-op hook asserts all rows are unchanged.
type Expectation = fn(&mut Payload);
const EXPECTATIONS: &[Expectation] = &[
    v2::expect_unknown_metadata,
    v3::expect_legacy_and_fences,
    expect_lockout_metadata,
];

fn expect_lockout_metadata(before: &mut Payload) {
    let audit = before.get_mut("main.audit").unwrap();
    audit.columns.push("locked_out".into());
    for row in &mut audit.rows {
        row.push(Value::Integer(0));
    }
    // Payload is ordered by column, starting with the (login, source) key.
    let buckets = before.get_mut("main.password_throttles").unwrap();
    buckets.columns.push("audit_id".into());
    for (index, row) in buckets.rows.iter_mut().enumerate() {
        row.push(Value::Integer(i64::try_from(index).unwrap() + 1));
    }
}

fn read_fixture(version: u32) -> [Vec<u8>; FILES.len()] {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/schema")
        .join(format!("v{version}"));
    FILES.map(|schema| {
        let source = db_path(&directory, schema);
        rt_tokio::read_regular_file(&source, 1024 * 1024).unwrap_or_else(|error| {
            panic!("{}: {error}; run {REGENERATE} {version}", source.display())
        })
    })
}

async fn copy_fixture(
    rt: &TokioRuntime,
    data: &Path,
    files: &[Vec<u8>; FILES.len()],
) -> Result<(), DbError> {
    let dir = data.join("db");
    rt.create_dir_all(&dir).await.map_err(storage)?;
    for (schema, bytes) in FILES.into_iter().zip(files) {
        let mut target = rt
            .create_file(&db_path(&dir, schema))
            .await
            .map_err(storage)?;
        target.write_all(bytes).await.map_err(storage)?;
        target.flush().await.map_err(storage)?;
    }
    Ok(())
}

// Use the bundled SQLite and the actual startup registry, not a SQL extractor
// or a second implementation of the bootstrap.
#[test]
#[ignore = "invoked by scripts/schema-fixture.sh"]
fn generate_schema_fixture() {
    let version: usize = std::env::var("BRAID_SCHEMA_FIXTURE_VERSION")
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=REGISTRY.len()).contains(&version));
    let data = PathBuf::from(std::env::var_os("BRAID_SCHEMA_FIXTURE_DATA").unwrap());
    let executor = Executor::new().unwrap();
    executor
        .block_on(prepare(
            &executor.handle(),
            &data,
            EPOCH,
            &REGISTRY[..version],
            |_| Ok(()),
        ))
        .unwrap_or_else(|error| panic!("{}", causes(&error)));
}

#[test]
fn up_2_fixture_exists_and_matches_each_migration_prefix() {
    let (executor, rt, _) = fixture();
    executor.block_on(async {
        for version in 1..=head(REGISTRY) {
            let old = tempfile::tempdir().unwrap();
            copy_fixture(&rt, old.path(), &read_fixture(version))
                .await
                .unwrap();
            let reference = tempfile::tempdir().unwrap();
            prepare(
                &rt,
                reference.path(),
                EPOCH,
                &REGISTRY[..version as usize],
                |_| Ok(()),
            )
            .await
            .unwrap_or_else(|error| panic!("{}", causes(&error)));

            let old = open_files(&old.path().join("db")).unwrap();
            let reference = open_files(&reference.path().join("db")).unwrap();
            let hint = format!("v{version} differs from its migration prefix; see {REGENERATE}");
            assert_eq!(schema_version(&old).unwrap(), version, "{hint}");
            assert_eq!(
                old.pragma_query_value(None, "application_id", |row| row.get::<_, i32>(0))
                    .unwrap(),
                SCHEMA_LINEAGE,
                "{hint}"
            );
            for schema in FILES {
                check_integrity(&old, schema).unwrap();
                assert_eq!(
                    ddl(&old, schema).unwrap(),
                    ddl(&reference, schema).unwrap(),
                    "{hint}"
                );
            }
            assert_eq!(rows(&old).unwrap(), rows(&reference).unwrap(), "{hint}");
        }
    });
}

#[test]
fn up_2_old_schema_rows_survive_to_head() {
    let (executor, rt, _) = fixture();
    for version in 1..=head(REGISTRY) {
        let files = read_fixture(version);
        let mut runner = TestRunner::new(ProptestConfig {
            cases: 32,
            failure_persistence: None,
            ..ProptestConfig::default()
        });
        let run = |populate: &dyn Fn(&Transaction<'_>) -> Result<(), DbError>| {
            let data = tempfile::tempdir().unwrap();
            executor
                .block_on(async {
                    copy_fixture(&rt, data.path(), &files).await?;
                    {
                        let mut db = open_files(&data.path().join("db"))?;
                        let tx = db.transaction().map_err(storage)?;
                        populate(&tx)?;
                        tx.commit().map_err(storage)?;
                    }
                    verify_upgrade(&rt, data.path(), version, REGISTRY, EXPECTATIONS).await
                })
                .map_err(|error| TestCaseError::fail(causes(&error)))
        };
        match version {
            1 => runner
                .run(&v1::cases(), |input| run(&|tx| v1::populate(tx, &input)))
                .map_err(|error| error.to_string()),
            2 => runner
                .run(&v2::cases(), |(input, historical_activity, device)| {
                    run(&|tx| v2::populate(tx, &input, historical_activity, device))
                })
                .map_err(|error| error.to_string()),
            3 | 4 => runner
                .run(
                    &(v2::cases(), any::<(bool, bool, i64, [u8; 32])>()),
                    |(input, passkeys)| run(&|tx| v3::populate(tx, &input, passkeys)),
                )
                .map_err(|error| error.to_string()),
            _ => panic!("v{version} needs an old-schema row generator"),
        }
        .unwrap_or_else(|error| panic!("v{version} to head: {error}"));
    }
}

async fn verify_upgrade(
    rt: &TokioRuntime,
    data: &Path,
    version: u32,
    registry: &'static [Migration],
    expectations: &'static [Expectation],
) -> Result<(), DbError> {
    let latest = head(registry);
    if expectations.len() + 1 != registry.len() {
        return Err(problem(
            "each migration after bootstrap needs a UP-2 row expectation",
        ));
    }
    let directory = data.join("db");
    let expected = payload(&open_files(&directory)?, version)?;

    let state = Arc::new(Mutex::new((version, expected)));
    let observed = Arc::clone(&state);
    let during = directory.clone();
    prepare(rt, data, EPOCH, registry, move |stage| {
        let Stage::Committed(step) = stage else {
            return Ok(());
        };
        let mut state = observed.lock().unwrap();
        if step != state.0 + 1 {
            return Err(problem(format!(
                "expected migration {}, observed {step}",
                state.0 + 1
            )));
        }
        expectations[(step - 2) as usize](&mut state.1);
        compare_payload(&payload(&open_files(&during)?, step)?, &state.1)?;
        state.0 = step;
        Ok(())
    })
    .await?;

    let state = state.lock().unwrap();
    if state.0 != latest {
        return Err(problem(format!(
            "verified migrations only through {}, expected {latest}",
            state.0
        )));
    }
    compare_payload(&payload(&open_files(&directory)?, latest)?, &state.1)
}

fn seed_historical_sessions(
    conn: &Connection,
) -> (braid_types::UserId, [braid_types::WebSessionId; 3]) {
    use braid_types::{UserId, WebSessionId};

    let owner = UserId::from_timestamp(EPOCH, [1; 10]).unwrap();
    conn.execute(
        "INSERT INTO users (id, username, admin) VALUES (?1, 'historical', 1)",
        [owner.as_bytes()],
    )
    .unwrap();
    let ids = [1, 2, 3].map(|n| WebSessionId::from_timestamp(EPOCH, [n; 10]).unwrap());
    for (id, expiry, revoked) in [
        (ids[0], i64::MAX, None),
        (ids[1], i64::MAX, Some(0)),
        (ids[2], 1, None),
    ] {
        conn.execute(
            "INSERT INTO web_sessions (id, user_id, digest, display_hint, created_at, expires_at, revoked_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6)",
            (id.as_bytes(), owner.as_bytes(), [7_u8; 32], [1_u8; 4], expiry, revoked),
        )
        .unwrap();
    }
    (owner, ids)
}

#[test]
fn up_1_session_metadata_upgrade_recovers_schema_one_on_either_side_of_commit() {
    let (executor, rt, _) = fixture();
    executor.block_on(async {
        for boundary in 0..=1 {
            let dir = tempfile::tempdir().unwrap();
            copy_fixture(&rt, dir.path(), &read_fixture(1))
                .await
                .unwrap();
            let db_dir = dir.path().join("db");
            let before = {
                let old = open_files(&db_dir).unwrap();
                seed_historical_sessions(&old);
                payload(&old, 1).unwrap()
            };
            run_child(dir.path(), "crash-session-metadata", boundary, 91);
            start(&rt, dir.path(), SCHEMA_ONE).await.unwrap();
            let restored = open_files(&db_dir).unwrap();
            assert_eq!(payload(&restored, 1).unwrap(), before);
            assert!(
                restored
                    .prepare("SELECT last_used_at FROM web_sessions")
                    .is_err()
            );
            drop(restored);
            verify_upgrade(&rt, dir.path(), 1, REGISTRY, EXPECTATIONS)
                .await
                .unwrap();
        }
    });
}

fn seed_legacy_passkeys(conn: &Connection, owner: braid_types::UserId) {
    conn.execute(
        "INSERT INTO users (id, username, admin) VALUES (?1, 'legacy', 0)",
        [owner.as_bytes()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO passkeys (id, user_id, version, state) VALUES
         (x'', ?1, 2, x'88'), (x'01', NULL, 7, NULL), (x'02', ?1, 4, x'99')",
        [owner.as_bytes()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO spent_passkey_challenges VALUES (zeroblob(32))",
        [],
    )
    .unwrap();
}

#[test]
fn up_1_passkey_metadata_upgrade_recovers_schema_two_on_either_side_of_commit() {
    let (executor, rt, _) = fixture();
    executor.block_on(async {
        for boundary in 0..=1 {
            let dir = tempfile::tempdir().unwrap();
            copy_fixture(&rt, dir.path(), &read_fixture(2))
                .await
                .unwrap();
            let db_dir = dir.path().join("db");
            let before = {
                let old = open_files(&db_dir).unwrap();
                seed_legacy_passkeys(
                    &old,
                    braid_types::UserId::from_timestamp(EPOCH, [1; 10]).unwrap(),
                );
                payload(&old, 2).unwrap()
            };
            run_child(dir.path(), "crash-passkey-metadata", boundary, 91);
            start(&rt, dir.path(), SCHEMA_TWO).await.unwrap();
            assert_eq!(payload(&open_files(&db_dir).unwrap(), 2).unwrap(), before);
            verify_upgrade(&rt, dir.path(), 2, REGISTRY, EXPECTATIONS)
                .await
                .unwrap();
        }
    });
}

#[test]
fn up_3_lockout_migration_preserves_existing_throttle_and_denials() {
    use braid_db::{
        AuditAction, AuditResult, LoginKey, PageLimit, PageRequest, PasswordAttempt,
        PasswordStatus, Request,
    };

    let (executor, rt, dir) = fixture();
    executor.block_on(async {
        copy_fixture(&rt, dir.path(), &read_fixture(3)).await.unwrap();
        let request = Request { id: "0194504a-0000-7000-8000-000000000001".parse().unwrap() };
        let address = std::net::Ipv4Addr::new(192, 0, 2, 1);
        {
            let conn = open_files(&dir.path().join("db")).unwrap();
            let actor = rmp_serde::to_vec("anonymous").unwrap();
            let action = rmp_serde::to_vec("password_failure").unwrap();
            for seq in 1..=4 {
                conn.execute("INSERT INTO outbox VALUES (?1, ?2, ?3)", (seq, &actor, &action)).unwrap();
                conn.execute(
                    "INSERT INTO audit VALUES (?1, ?2, 0, ?3, ?4, 1)",
                    (seq, request.id.as_bytes(), &actor, &action),
                ).unwrap();
            }
            conn.execute(
                "INSERT INTO password_throttles VALUES ('account', ?1, 1, NULL)",
                [address.to_ipv6_mapped().octets()],
            ).unwrap();
        }
        let page = PageRequest { after: None, limit: PageLimit::new(10).unwrap() };
        let before = crate::AuditReader::open(dir.path()).unwrap().read(page.clone()).unwrap().items;
        assert_eq!(before.len(), 4);
        assert!(before.iter().all(|row| row.result == AuditResult::Denied));
        let db = crate::SqliteDb::open(&rt, dir.path()).await.unwrap();
        let pair = PasswordAttempt::new(LoginKey::new("account").unwrap(), address.into());
        assert_eq!(db.password_status(&pair).await.unwrap(), PasswordStatus::Ready { remaining: 1 });
        let attempt = db.record_password_failure(request, pair).await.unwrap();
        let PasswordStatus::Paused { until } = attempt.value else { panic!("fifth failure did not pause") };
        let after = db.list_audit(page).await.unwrap().items;
        assert_eq!(&after[..4], before.as_slice());
        let last = &after[4];
        assert_eq!(last.result, AuditResult::LockedOut);
        assert!(matches!(last.action, AuditAction::PasswordLockout(id, deadline) if id.position().get() == 1 && deadline == until));
    });
}

#[test]
fn up_2_passkey_metadata_preserves_legacy_rows_without_activating_them() {
    use braid_db::{PageLimit, PageRequest, PasskeyId};
    use rusqlite::types::Value::{Blob, Integer, Null};

    let (executor, rt, _) = fixture();
    executor.block_on(async {
        let owner = braid_types::UserId::from_timestamp(EPOCH, [1; 10]).unwrap();
        for version in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            copy_fixture(&rt, dir.path(), &read_fixture(version))
                .await
                .unwrap();
            let db_dir = dir.path().join("db");
            seed_legacy_passkeys(&open_files(&db_dir).unwrap(), owner);
            let pending = plan(&rt, dir.path()).await.unwrap();
            assert_eq!(pending.len(), REGISTRY.len() - version as usize);
            assert_eq!(
                pending.iter().find(|step| step.version == 3),
                Some(&PlannedMigration {
                    version: 3,
                    name: "add passkey metadata",
                })
            );
            let db = crate::SqliteDb::open(&rt, dir.path()).await.unwrap();
            assert_eq!(db.schema_version().await.unwrap(), head(REGISTRY));
            assert!(plan(&rt, dir.path()).await.unwrap().is_empty());
            assert!(db.is_claimed().await.unwrap());
            let tables = rows(&open_files(&db_dir).unwrap()).unwrap();
            let owner_bytes = Blob(owner.as_bytes().to_vec());
            assert_eq!(
                tables["main.legacy_passkeys"].rows,
                [
                    vec![
                        Blob(vec![]),
                        owner_bytes.clone(),
                        Integer(2),
                        Blob(vec![0x88])
                    ],
                    vec![Blob(vec![1]), Null, Integer(7), Null],
                    vec![Blob(vec![2]), owner_bytes, Integer(4), Blob(vec![0x99])],
                ]
            );
            assert_eq!(
                tables["main.passkeys"].rows,
                [
                    vec![Blob(vec![]), Null, Integer(2), Null, Null, Null, Null],
                    vec![Blob(vec![1]), Null, Integer(7), Null, Null, Null, Null],
                    vec![Blob(vec![2]), Null, Integer(4), Null, Null, Null, Null],
                ]
            );
            assert_eq!(
                tables["main.spent_passkey_challenges"].rows,
                [vec![Blob(vec![0; 32]), Null]]
            );
            for key in [vec![], vec![1], vec![2]] {
                assert!(
                    db.get_passkey(owner, &PasskeyId::from_bytes(key))
                        .await
                        .unwrap()
                        .is_none()
                );
            }
            assert!(
                db.list_passkeys(
                    owner,
                    PageRequest {
                        after: None,
                        limit: PageLimit::new(10).unwrap()
                    }
                )
                .await
                .unwrap()
                .items
                .is_empty()
            );
        }
    });
}

#[test]
fn up_3_historical_sessions_keep_their_authority_and_report_unknown_metadata() {
    use braid_db::{PageLimit, PageRequest, WebSessionHash};

    let (executor, rt, dir) = fixture();
    executor.block_on(async {
        copy_fixture(&rt, dir.path(), &read_fixture(1))
            .await
            .unwrap();
        let (owner, [active, revoked, expired]) =
            seed_historical_sessions(&open_files(&dir.path().join("db")).unwrap());
        let db = crate::SqliteDb::open(&rt, dir.path()).await.unwrap();
        let list = async || {
            db.list_web_sessions(
                owner,
                PageRequest {
                    after: None,
                    limit: PageLimit::new(10).unwrap(),
                },
            )
            .await
            .unwrap()
            .items
        };
        let rows = list().await;
        assert_eq!(rows.len(), 1);
        let session = &rows[0];
        assert_eq!(session.id, active);
        assert_eq!(session.display_hint, [1; 4]);
        assert_eq!(session.created_at, EPOCH);
        assert_eq!(session.expires_at.as_unix_micros(), i64::MAX);
        assert_eq!(session.client, None);
        assert_eq!(session.last_used_at, None);
        let hash = WebSessionHash::from_bytes([7; 32]);
        for id in [revoked, expired] {
            assert!(db.lookup_web_session(id, &hash).await.unwrap().is_none());
        }
        let bad_hash = WebSessionHash::from_bytes([9; 32]);
        assert!(
            db.lookup_web_session(active, &bad_hash)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(list().await, rows);
        assert_eq!(
            db.lookup_web_session(active, &hash)
                .await
                .unwrap()
                .unwrap()
                .id,
            owner
        );
        let updated = &list().await[0];
        assert!(
            updated
                .last_used_at
                .is_some_and(|observed| observed > EPOCH)
        );
        assert_eq!(updated.client, None);
        assert_eq!(updated.expires_at, session.expires_at);
    });
}

fn open_files(db: &Path) -> Result<Connection, DbError> {
    let conn = connect(
        &uri(&db_path(db, "main"), "")?,
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    for schema in ["stream", "search"] {
        conn.execute(
            &format!("ATTACH DATABASE ?1 AS {schema}"),
            [uri(&db_path(db, schema), "mode=rw")?],
        )
        .map_err(storage)?;
    }
    Ok(conn)
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn tables(conn: &Connection, schema: &str) -> rusqlite::Result<Vec<String>> {
    conn.prepare(&format!(
        "SELECT name FROM {schema}.sqlite_schema WHERE type = 'table' ORDER BY name"
    ))?
    .query_map([], |row| row.get(0))?
    .collect()
}

fn user_tables(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut names = Vec::new();
    for schema in FILES {
        names.extend(tables(conn, schema)?.into_iter().filter_map(|name| {
            (!(schema == "main" && name == "schema_migrations") && !name.starts_with("sqlite_"))
                .then(|| format!("{schema}.{name}"))
        }));
    }
    names.sort();
    Ok(names)
}

type Ddl = Vec<(String, String, Option<String>)>;

fn ddl(conn: &Connection, schema: &str) -> rusqlite::Result<Ddl> {
    conn.prepare(&format!(
        "SELECT type, name, sql FROM {schema}.sqlite_schema ORDER BY type, name"
    ))?
    .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
    .collect()
}

type Payload = BTreeMap<String, Table>;

#[derive(Debug, PartialEq)]
struct Table {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

fn rows(conn: &Connection) -> rusqlite::Result<Payload> {
    let mut payload = BTreeMap::new();
    for schema in FILES {
        for name in tables(conn, schema)? {
            let select = format!("SELECT * FROM {schema}.{}", quoted(&name));
            let query = conn.prepare(&select)?;
            let columns = query.column_names().map(str::to_owned).collect();
            // Compare values in a stable order regardless of the query plan,
            // rowids, or the declared collations.
            let order = (1..=query.column_count())
                .map(|i| format!("{i} COLLATE BINARY"))
                .collect::<Vec<_>>()
                .join(", ");
            let table_rows = conn
                .prepare(&format!("{select} ORDER BY {order}"))?
                .query_map([], |row| {
                    (0..row.as_ref().column_count())
                        .map(|i| row.get(i))
                        .collect()
                })?
                .collect::<rusqlite::Result<_>>()?;
            payload.insert(
                format!("{schema}.{name}"),
                Table {
                    columns,
                    rows: table_rows,
                },
            );
        }
    }
    Ok(payload)
}

fn payload(conn: &Connection, version: u32) -> Result<Payload, DbError> {
    let actual = schema_version(conn)?;
    if actual != version {
        return Err(problem(format!(
            "expected schema version {version}, got {actual}"
        )));
    }
    for schema in FILES {
        let mut query = conn
            .prepare(&format!("PRAGMA {schema}.foreign_key_check"))
            .map_err(storage)?;
        if query.exists([]).map_err(storage)? {
            return Err(problem(format!("{schema} contains a broken foreign key")));
        }
    }
    let mut payload = rows(conn).map_err(storage)?;
    payload.remove("main.schema_migrations");
    Ok(payload)
}

fn compare_payload(actual: &Payload, expected: &Payload) -> Result<(), DbError> {
    for (name, table) in expected {
        if actual.get(name) != Some(table) {
            return Err(problem(format!(
                "{name} changed unexpectedly: expected {table:?}, got {:?}",
                actual.get(name)
            )));
        }
    }
    if let Some(name) = actual.keys().find(|name| !expected.contains_key(*name)) {
        return Err(problem(format!("unexpected table {name}")));
    }
    Ok(())
}

struct Column {
    name: String,
    kind: String,
    nullable: bool,
}

fn write_row(
    tx: &Transaction<'_>,
    schema: &str,
    table: &str,
    singleton: bool,
    value: impl Fn(&Column) -> Value,
) -> Result<(), DbError> {
    let mut info = tx
        .prepare(r#"SELECT name, type, NOT "notnull" FROM pragma_table_xinfo(?1, ?2) WHERE hidden = 0 ORDER BY cid"#)
        .map_err(storage)?;
    let columns = info
        .query_map([table, schema], |row| {
            Ok(Column {
                name: row.get(0)?,
                kind: row.get(1)?,
                nullable: row.get(2)?,
            })
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    let names = columns.iter().map(|column| quoted(&column.name));
    let table = format!("{}.{}", quoted(schema), quoted(table));
    let sql = if singleton {
        let assignments = names.map(|name| format!("{name} = ?"));
        format!(
            "UPDATE {table} SET {}",
            assignments.collect::<Vec<_>>().join(", ")
        )
    } else {
        format!(
            "INSERT INTO {table} ({}) VALUES ({})",
            names.collect::<Vec<_>>().join(", "),
            vec!["?"; columns.len()].join(", ")
        )
    };
    // SQLite evaluates the original CHECK expressions, including their NULL
    // semantics, and enforces STRICT, UNIQUE and foreign keys. An invalid
    // generated row is a test failure, never a discarded proptest input.
    let affected = tx
        .execute(&sql, params_from_iter(columns.iter().map(value)))
        .map_err(|error| context(format!("populate {table}"), storage(error)))?;
    if affected != 1 {
        return Err(problem(format!(
            "expected to write one row to {table}, wrote {affected}"
        )));
    }
    Ok(())
}
