//! Exercises upgrade planning through the installed command.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use rt_tokio::{PrivateDir, read_regular_file};
use rusqlite::Connection;
use std::{
    fs::Permissions,
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn workspace() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn braid(workdir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_braid"))
        .current_dir(workdir)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn upgrade_plan_lists_pending_without_creating_data() {
    let temp = workspace();
    let output = braid(temp.path(), &["upgrade", "--plan", "--data", "new data"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        b"1: initialize M0 schema (estimated time: unknown)\n\
          2: record web session metadata (estimated time: unknown)\n\
          3: add passkey metadata (estimated time: unknown)\n\
          4: record password lockout outcomes (estimated time: unknown)\n"
    );
    assert!(output.stderr.is_empty(), "{output:?}");
    assert!(
        !PrivateDir::open(temp.path())
            .unwrap()
            .has_entries()
            .unwrap()
    );
}

#[test]
fn upgrade_plan_reports_no_pending_migrations_at_head() {
    let temp = workspace();
    let db = make_database(temp.path(), 4);
    let before = database_files(&db);
    let output = braid(temp.path(), &["upgrade", "--data", "var", "--plan"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"No pending migrations.\n");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_unchanged(&db, &before);
}

#[test]
fn upgrade_plan_lists_only_pending_migrations_from_each_old_schema() {
    for (version, expected) in [
        (
            1,
            "2: record web session metadata (estimated time: unknown)\n\
             3: add passkey metadata (estimated time: unknown)\n\
             4: record password lockout outcomes (estimated time: unknown)\n",
        ),
        (
            2,
            "3: add passkey metadata (estimated time: unknown)\n\
             4: record password lockout outcomes (estimated time: unknown)\n",
        ),
        (
            3,
            "4: record password lockout outcomes (estimated time: unknown)\n",
        ),
    ] {
        let temp = workspace();
        let db = make_database(temp.path(), version);
        let before = database_files(&db);
        let output = braid(temp.path(), &["upgrade", "--data", "var", "--plan"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected.as_bytes());
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_unchanged(&db, &before);
    }
}

#[test]
fn up_1_upgrade_plan_refuses_newer_schema_without_changing_files() {
    let temp = workspace();
    let db = make_database(temp.path(), 5);
    let before = database_files(&db);
    let output = braid(temp.path(), &["upgrade", "--plan", "--data", "var"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("schema version 5 is newer than this binary supports (4)"),
        "{error}"
    );
    assert_unchanged(&db, &before);
}

#[test]
fn invalid_upgrade_invocations_do_not_touch_data() {
    let temp = workspace();
    for args in [
        &["upgrade"][..],
        &["upgrade", "--plan"][..],
        &["upgrade", "--data", "var"][..],
        &["upgrade", "--plan", "--data"][..],
        &["upgrade", "--data", "--plan"][..],
        &["upgrade", "--plan", "--data", "var", "--data", "other"][..],
        &["upgrade", "--plan", "--data", "var", "--plan"][..],
        &["upgrade", "--plan", "--data", "var", "--config", "other"][..],
    ] {
        let output = braid(temp.path(), args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains("braid upgrade --plan --data PATH"),
            "{error}"
        );
        assert!(
            !PrivateDir::open(temp.path())
                .unwrap()
                .has_entries()
                .unwrap()
        );
    }
}

fn make_database(root: &Path, version: u32) -> PathBuf {
    let data = PrivateDir::open(root).unwrap().ensure_dir("var").unwrap();
    let db = root.join("var/db");
    let files = data.ensure_dir("db").unwrap();
    let conn = Connection::open(db.join("meta.db")).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE schema_migrations (
             version INTEGER PRIMARY KEY CHECK (version > 0),
             applied_at INTEGER NOT NULL
         ) STRICT;",
    )
    .unwrap();
    for number in 1..=version {
        conn.execute("INSERT INTO schema_migrations VALUES (?1, 0)", [number])
            .unwrap();
    }
    // A newer version takes precedence even without a lineage marker.
    if version <= 4 {
        conn.pragma_update(None, "application_id", 0x4252_4149_i32)
            .unwrap();
    }
    conn.close().unwrap();
    // An upgrade plan does not need to open either auxiliary file.
    files.publish("stream.db", b"stream fixture").unwrap();
    files.publish("search.db", b"search fixture").unwrap();
    db
}

fn database_files(db: &Path) -> [Vec<u8>; 3] {
    ["meta.db", "stream.db", "search.db"]
        .map(|name| read_regular_file(&db.join(name), 1024 * 1024).unwrap())
}

fn assert_unchanged(db: &Path, before: &[Vec<u8>; 3]) {
    assert_eq!(&database_files(db), before);
    assert_eq!(
        PrivateDir::open(&db.join(".upgrade")).err().unwrap().kind(),
        io::ErrorKind::NotFound
    );
    for schema in ["meta", "stream", "search"] {
        for suffix in ["-wal", "-shm", "-journal"] {
            assert_eq!(
                read_regular_file(&db.join(format!("{schema}.db{suffix}")), 1024)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::NotFound
            );
        }
    }
}
