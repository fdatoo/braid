use super::*;
use braid_db::Db;
use braid_rt::Clock;
use rt_tokio::{Executor, TokioRuntime};
use std::process::Command;

mod durability;
mod fixtures;

static SCHEMA_ONE: &[Migration] = &[REGISTRY[0]];
static SCHEMA_TWO: &[Migration] = &[REGISTRY[0], REGISTRY[1]];

// These test-only steps exercise ordered upgrades across files.
static TEST_REGISTRY: &[Migration] = &[
    REGISTRY[0],
    Migration {
        version: 2,
        name: "test migration across files",
        apply: |tx| {
            tx.execute_batch(
                "ALTER TABLE main.sample ADD COLUMN version INTEGER NOT NULL DEFAULT 2;
                 UPDATE stream.sample SET value = 'migrated stream';
                 UPDATE search.sample SET value = 'migrated search';",
            )
            .map_err(storage)
        },
    },
    Migration {
        version: 3,
        name: "test migration requiring version 2",
        apply: |tx| {
            tx.execute_batch(
                "UPDATE main.sample SET version = version + 1;
                 ALTER TABLE main.sample RENAME COLUMN version TO head_version;",
            )
            .map_err(storage)
        },
    },
];

fn fixture() -> (Executor, TokioRuntime, tempfile::TempDir) {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    (executor, rt, tempfile::tempdir().unwrap())
}

async fn start(
    rt: &TokioRuntime,
    data: &Path,
    registry: &'static [Migration],
) -> Result<(), DbError> {
    prepare(rt, data, rt.now(), registry, |_| Ok(())).await
}

fn seed(directory: &Path) {
    for schema in FILES {
        let conn = Connection::open(db_path(directory, schema)).unwrap();
        conn.execute_batch("CREATE TABLE sample (value TEXT NOT NULL) STRICT;")
            .unwrap();
        conn.execute("INSERT INTO sample VALUES (?1)", [schema])
            .unwrap();
    }
}

fn assert_contents(directory: &Path, version: u32) {
    for schema in FILES {
        let conn = Connection::open(db_path(directory, schema)).unwrap();
        let value: String = conn
            .query_row("SELECT value FROM sample", [], |r| r.get(0))
            .unwrap();
        let expected = match (version, schema) {
            (2.., "stream") => "migrated stream",
            (2.., "search") => "migrated search",
            _ => schema,
        };
        assert_eq!(value, expected);
        if schema == "main" {
            assert_eq!(schema_version(&conn).unwrap(), version);
            match version {
                1 => assert!(conn.prepare("SELECT version FROM sample").is_err()),
                2 => assert_eq!(version, sample_version(&conn, "version")),
                3 => assert_eq!(version, sample_version(&conn, "head_version")),
                _ => unreachable!(),
            }
        }
        // Prove the serving version can write all three files.
        conn.execute("UPDATE sample SET value = ?1", [&value])
            .unwrap();
    }
}

fn sample_version(conn: &Connection, column: &str) -> u32 {
    conn.query_row(&format!("SELECT {column} FROM sample"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn up_3_each_schema_version_goes_directly_to_head() {
    let (executor, rt, _) = fixture();
    executor.block_on(async {
        for version in 0..=head(REGISTRY) {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("data #1?");
            if version > 0 {
                start(&rt, &data, &REGISTRY[..version as usize])
                    .await
                    .unwrap();
            }
            let db = crate::SqliteDb::open(&rt, &data).await.unwrap();
            assert_eq!(db.schema_version().await.unwrap(), head(REGISTRY));
            assert!(!db.is_claimed().await.unwrap());
            assert!(plan(&rt, &data).await.unwrap().is_empty());
        }

        for version in 1..=head(TEST_REGISTRY) {
            let dir = tempfile::tempdir().unwrap();
            start(&rt, dir.path(), SCHEMA_ONE).await.unwrap();
            seed(&dir.path().join("db"));
            start(&rt, dir.path(), &TEST_REGISTRY[..version as usize])
                .await
                .unwrap();
            assert_contents(&dir.path().join("db"), version);
            start(&rt, dir.path(), TEST_REGISTRY).await.unwrap();
            assert_contents(&dir.path().join("db"), 3);
        }
    });
}

#[test]
fn up_1_restart_after_each_durable_boundary() {
    let (executor, rt, _) = fixture();
    executor.block_on(async {
        for (boundary, &stage) in CRASH_BOUNDARIES.iter().enumerate() {
            for try_old_first in [false, true] {
                if try_old_first && stage == Stage::Finished {
                    continue;
                }
                let dir = tempfile::tempdir().unwrap();
                start(&rt, dir.path(), SCHEMA_ONE).await.unwrap();
                let database_dir = dir.path().join("db");
                seed(&database_dir);
                run_child(dir.path(), "crash", boundary, 91);

                if try_old_first {
                    run_child(dir.path(), "old", 0, 0);
                    assert_contents(&database_dir, 1);
                }
                if stage == Stage::Finished {
                    run_child(dir.path(), "old-refuses-completed", 0, 0);
                }
                run_child(dir.path(), "new", 0, 0);
                assert_contents(&database_dir, 3);
            }
        }
    });
}

const CRASH_BOUNDARIES: &[Stage<'static>] = &[
    Stage::SnapshotCopied("main"),
    Stage::SnapshotCopied("stream"),
    Stage::SnapshotCopied("search"),
    Stage::SnapshotReady,
    Stage::Applied(2),
    Stage::Committed(2),
    Stage::Applied(3),
    Stage::Committed(3),
    Stage::Verified,
    Stage::Restored("main"),
    Stage::Restored("stream"),
    Stage::Restored("search"),
    Stage::Finished,
];

#[test]
fn up_1_failure_restores_all_files_and_reports_original_cause() {
    let (executor, rt, dir) = fixture();
    executor.block_on(async {
        start(&rt, dir.path(), SCHEMA_ONE).await.unwrap();
        let database_dir = dir.path().join("db");
        run_child(dir.path(), "seed-old-wal", 0, 91);
        for schema in FILES {
            let wal = sidecar(&db_path(&database_dir, schema), "-wal");
            assert!(rt.file_len(&wal).await.unwrap() > 0);
        }
        let result = prepare(&rt, dir.path(), rt.now(), TEST_REGISTRY, |stage| {
            if stage == Stage::Committed(3) {
                return Err(problem("injected post-commit failure"));
            }
            Ok(())
        })
        .await
        .unwrap_err();
        assert!(result.source().unwrap().to_string().contains("restored"));
        let chain = causes(&result);
        assert!(chain.contains("injected post-commit failure"), "{chain}");
        assert!(
            !exists(&rt, &database_dir.join(SNAPSHOT_DIR).join(PENDING))
                .await
                .unwrap()
        );
        assert_contents(&database_dir, 1);
        start(&rt, dir.path(), TEST_REGISTRY).await.unwrap();
        assert_contents(&database_dir, 3);
    });
}

#[test]
fn up_1_corrupt_search_snapshot_never_authorizes_migration() {
    let (executor, rt, dir) = fixture();
    executor.block_on(async {
        start(&rt, dir.path(), SCHEMA_ONE).await.unwrap();
        let database_dir = dir.path().join("db");
        let meta = database_dir.join("meta.db");
        let contents = file_bytes(&rt, &meta).await;
        let search = database_dir.join("search.db");
        Connection::open(&search)
            .unwrap()
            .execute_batch(
                "CREATE TABLE bad (value INTEGER);
                 CREATE TABLE other (value INTEGER);
                 PRAGMA writable_schema = ON;
                 UPDATE sqlite_schema SET rootpage =
                    (SELECT rootpage FROM sqlite_schema WHERE name = 'other')
                    WHERE name = 'bad';",
            )
            .unwrap();
        assert!(check_integrity(&Connection::open(search).unwrap(), "main").is_err());
        let error = start(&rt, dir.path(), TEST_REGISTRY).await.unwrap_err();
        let chain = causes(&error);
        assert!(
            chain.contains("search.db") && chain.contains("integrity_check"),
            "{chain}"
        );
        assert_eq!(file_bytes(&rt, &meta).await, contents);
        let snapshots = database_dir.join(SNAPSHOT_DIR);
        assert!(!exists(&rt, &snapshots.join(PENDING)).await.unwrap());
        for schema in FILES {
            assert!(!exists(&rt, &db_path(&snapshots, schema)).await.unwrap());
        }
    });
}

#[test]
fn up_1_newer_version_in_wal_is_refused_without_file_changes() {
    let (executor, rt, dir) = fixture();
    executor.block_on(async {
        start(&rt, dir.path(), REGISTRY).await.unwrap();
        run_child(dir.path(), "leave-future-wal", 0, 91);
        let database_dir = dir.path().join("db");
        let base = database_dir.join("meta.db");
        let wal = database_dir.join("meta.db-wal");
        let shm = database_dir.join("meta.db-shm");
        assert!(rt.file_len(&wal).await.unwrap() > 0);
        assert!(rt.file_len(&shm).await.unwrap() > 0);
        let before = file_bytes(&rt, &base).await;
        let wal_before = file_bytes(&rt, &wal).await;
        let shm_before = file_bytes(&rt, &shm).await;
        for error in [
            plan(&rt, dir.path()).await.unwrap_err(),
            start(&rt, dir.path(), REGISTRY).await.unwrap_err(),
        ] {
            let cause = error.source().unwrap().to_string();
            assert!(cause.contains("newer"), "{cause}");
        }
        assert_eq!(file_bytes(&rt, &base).await, before);
        assert_eq!(file_bytes(&rt, &wal).await, wal_before);
        assert_eq!(file_bytes(&rt, &shm).await, shm_before);
        // A power loss can lose the shared-memory sidecar directory entry
        // while retaining the committed WAL.
        rt.remove_file(&shm).await.unwrap();
        let error = start(&rt, dir.path(), REGISTRY).await.unwrap_err();
        let cause = error.source().unwrap().to_string();
        assert!(cause.contains("newer"), "{cause}: {error:?}");
        assert_eq!(file_bytes(&rt, &base).await, before);
        assert_eq!(file_bytes(&rt, &wal).await, wal_before);
        assert!(!exists(&rt, &shm).await.unwrap());
        let snapshots = database_dir.join(SNAPSHOT_DIR);
        assert!(!exists(&rt, &snapshots.join(PENDING)).await.unwrap());
        for schema in FILES {
            assert!(!exists(&rt, &db_path(&snapshots, schema)).await.unwrap());
        }
    });
}

#[test]
fn up_1_bootstrap_recovers_before_and_after_initial_commit() {
    let (executor, rt, _) = fixture();
    executor.block_on(async {
        for boundary in 0..=1 {
            let dir = tempfile::tempdir().unwrap();
            run_child(dir.path(), "crash-bootstrap", boundary, 91);
            run_child(dir.path(), "old", 0, 0);
            assert_eq!(plan(&rt, dir.path()).await.unwrap()[0].version, 2);
            start(&rt, dir.path(), REGISTRY).await.unwrap();
            assert!(plan(&rt, dir.path()).await.unwrap().is_empty());
        }
    });
}

#[test]
fn up_3_rejects_non_contiguous_history_without_mutating_database() {
    let (executor, rt, dir) = fixture();
    executor.block_on(async {
        start(&rt, dir.path(), SCHEMA_ONE).await.unwrap();
        let meta = dir.path().join("db/meta.db");
        Connection::open(&meta)
            .unwrap()
            .execute("INSERT INTO schema_migrations VALUES (3, 0)", [])
            .unwrap();
        let contents = file_bytes(&rt, &meta).await;
        let error = start(&rt, dir.path(), TEST_REGISTRY).await.unwrap_err();
        let chain = causes(&error);
        assert!(chain.contains("contiguous"), "{chain}");
        assert_eq!(file_bytes(&rt, &meta).await, contents);
    });
}

#[test]
fn up_1_unmarked_development_version_one_is_refused_without_writes() {
    let (executor, rt, dir) = fixture();
    executor.block_on(async {
        let directory = dir.path().join("db");
        rt.create_dir_all(&directory).await.unwrap();
        let meta = directory.join("meta.db");
        let conn = Connection::open(&meta).unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations (
                 version INTEGER PRIMARY KEY CHECK (version > 0),
                 applied_at INTEGER NOT NULL
             ) STRICT;
             INSERT INTO schema_migrations VALUES (1, 0);
             CREATE TABLE recovery_codes (
                 user_id BLOB NOT NULL,
                 ordinal INTEGER NOT NULL,
                 digest BLOB NOT NULL,
                 spent_at INTEGER,
                 PRIMARY KEY (user_id, ordinal)
             ) STRICT, WITHOUT ROWID;",
        )
        .unwrap();
        conn.close().unwrap();
        let original = file_bytes(&rt, &meta).await;

        let error = plan(&rt, dir.path()).await.unwrap_err();
        assert!(causes(&error).contains("development databases are unsupported"));
        let Err(error) = crate::SqliteDb::open(&rt, dir.path()).await else {
            panic!("startup accepted an unmarked development database");
        };
        assert!(causes(&error).contains("development databases are unsupported"));
        assert_eq!(file_bytes(&rt, &meta).await, original);
        for name in [
            SNAPSHOT_DIR,
            "stream.db",
            "search.db",
            "meta.db-wal",
            "meta.db-shm",
            "meta.db-journal",
        ] {
            assert!(!exists(&rt, &directory.join(name)).await.unwrap(), "{name}");
        }
    });
}

#[test]
fn up_1_supported_head_reopens_without_pending_migrations() {
    let (executor, rt, dir) = fixture();
    executor.block_on(async {
        start(&rt, dir.path(), REGISTRY).await.unwrap();
        let db = crate::SqliteDb::open(&rt, dir.path()).await.unwrap();
        assert_eq!(db.schema_version().await.unwrap(), head(REGISTRY));
        assert!(plan(&rt, dir.path()).await.unwrap().is_empty());
        assert!(!db.is_claimed().await.unwrap());
    });
}

fn causes(error: &DbError) -> String {
    let mut chain = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        write!(chain, ": {error}").unwrap();
        cause = error.source();
    }
    chain
}

async fn file_bytes(rt: &TokioRuntime, path: &Path) -> Vec<u8> {
    use futures_util::AsyncReadExt;

    let mut bytes = Vec::new();
    rt.open_file(path)
        .await
        .unwrap()
        .read_to_end(&mut bytes)
        .await
        .unwrap();
    bytes
}

fn run_child(data: &Path, action: &str, boundary: usize, exit: i32) {
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "migrations::tests::migration_child", "--ignored"])
        .env("BRAID_MIGRATION_DATA", data)
        .env("BRAID_MIGRATION_ACTION", action)
        .env("BRAID_MIGRATION_BOUNDARY", boundary.to_string())
        .output()
        .unwrap();
    assert_eq!(
        child.status.code(),
        Some(exit),
        "{action} at {boundary}: {}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}

#[test]
#[ignore = "subprocess fixture for the UP-1 tests"]
fn migration_child() {
    let path = std::env::var_os("BRAID_MIGRATION_DATA").unwrap();
    let path = Path::new(&path);
    let action = std::env::var("BRAID_MIGRATION_ACTION").unwrap();
    let (executor, rt, _) = fixture();
    executor.block_on(async {
        match action.as_str() {
            "old" => {
                start(&rt, path, SCHEMA_ONE).await.unwrap();
                let conn = Connection::open(path.join("db/meta.db")).unwrap();
                assert_eq!(schema_version(&conn).unwrap(), 1);
                assert!(!crate::accounts::is_claimed(&conn).unwrap());
            }
            "old-refuses-completed" => {
                let result = start(&rt, path, SCHEMA_ONE).await;
                let Err(error) = result else {
                    panic!("old binary accepted completed newer schema");
                };
                assert!(error.source().unwrap().to_string().contains("newer"));
            }
            "new" => start(&rt, path, TEST_REGISTRY).await.unwrap(),
            "seed-old-wal" => {
                let connections: Vec<_> = FILES
                    .iter()
                    .map(|schema| Connection::open(db_path(&path.join("db"), schema)).unwrap())
                    .collect();
                for (schema, conn) in FILES.into_iter().zip(&connections) {
                    conn.execute_batch(
                        "PRAGMA wal_autocheckpoint = 0;
                         CREATE TABLE sample (value TEXT NOT NULL) STRICT;",
                    )
                    .unwrap();
                    conn.execute("INSERT INTO sample VALUES (?1)", [schema])
                        .unwrap();
                }
                std::process::exit(91);
            }
            "leave-future-wal" => {
                let conn = Connection::open(path.join("db/meta.db")).unwrap();
                conn.execute_batch(
                    "PRAGMA journal_mode = WAL;
                     PRAGMA wal_autocheckpoint = 0;",
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO schema_migrations VALUES (?1, 0)",
                    [head(REGISTRY) + 1],
                )
                .unwrap();
                std::process::exit(91);
            }
            "crash" | "crash-session-metadata" | "crash-passkey-metadata" => {
                let boundary: usize = std::env::var("BRAID_MIGRATION_BOUNDARY")
                    .unwrap()
                    .parse()
                    .unwrap();
                let (target, registry) = match action.as_str() {
                    "crash" => (CRASH_BOUNDARIES[boundary], TEST_REGISTRY),
                    "crash-session-metadata" => {
                        ([Stage::Applied(2), Stage::Committed(2)][boundary], REGISTRY)
                    }
                    "crash-passkey-metadata" => {
                        ([Stage::Applied(3), Stage::Committed(3)][boundary], REGISTRY)
                    }
                    _ => unreachable!(),
                };
                let result = prepare(&rt, path, rt.now(), registry, move |stage| {
                    if matches!(target, Stage::Restored(_)) && stage == Stage::Verified {
                        return Err(problem("force restore before crash"));
                    }
                    if stage == target {
                        std::process::exit(91);
                    }
                    Ok(())
                })
                .await;
                panic!("upgrade did not reach crash boundary: {result:?}");
            }
            "crash-bootstrap" => {
                let target = match std::env::var("BRAID_MIGRATION_BOUNDARY").unwrap().as_str() {
                    "0" => Stage::Applied(1),
                    "1" => Stage::Committed(1),
                    _ => unreachable!(),
                };
                let result = prepare(&rt, path, rt.now(), SCHEMA_ONE, move |stage| {
                    if stage == target {
                        std::process::exit(91);
                    }
                    Ok(())
                })
                .await;
                panic!("bootstrap did not reach crash boundary: {result:?}");
            }
            "crash-recovery" => {
                let result = prepare(&rt, path, rt.now(), SCHEMA_ONE, |stage| {
                    if matches!(stage, Stage::Filesystem(FsEdge::Renamed { .. })) {
                        std::process::exit(91);
                    }
                    Ok(())
                })
                .await;
                panic!("recovery did not reach the first rename: {result:?}");
            }
            _ => panic!("unknown subprocess action"),
        }
    });
}
