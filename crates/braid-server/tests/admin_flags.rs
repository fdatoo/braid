//! Runs the local flag commands against a stopped instance.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use braid_db::{AuditAction, Db, Flag, OutboxKind, PageLimit, PageRequest, Versioned};
use braid_db_sqlite::SqliteDb;
use braid_types::{Actor, BraidComponent};
use rt_tokio::{Executor, PrivateDir};
use rusqlite::Connection;
use std::{
    fs::Permissions,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

fn data_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn flags(path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_braid"))
        .args(["admin", "flags"])
        .args(args)
        .arg("--data")
        .arg(path)
        .output()
        .unwrap()
}

fn success(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn rejected(output: Output, reason: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "{output:?}"
    );
}

fn initialize(path: &Path) {
    PrivateDir::open(path).unwrap().ensure_dir("db").unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        SqliteDb::open(&rt, path)
            .await
            .unwrap()
            .close()
            .await
            .unwrap();
    });
}

#[test]
fn flags_persist_and_only_committed_sets_are_logged() {
    let dir = data_dir();
    let path = dir.path();
    initialize(path);
    assert_eq!(
        success(flags(path, &["list"])),
        "queue off default=off owner=queue removal=M4 version=default\n"
    );
    assert_eq!(
        success(flags(path, &["set", "queue", "on"])),
        "queue on version=1\n"
    );
    assert_eq!(
        success(flags(path, &["list"])),
        "queue on default=off owner=queue removal=M4 version=1\n"
    );
    rejected(
        flags(path, &["set", "unknown", "off"]),
        "unknown feature flag",
    );
    assert_eq!(
        success(flags(path, &["set", "queue", "off"])),
        "queue off version=2\n"
    );

    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let db = SqliteDb::open(&rt, path).await.unwrap();
        let snapshot = db.flag_snapshot().await.unwrap();
        assert_eq!(
            snapshot.override_for(Flag::Queue),
            Some(Versioned {
                version: 2,
                value: false
            })
        );
        let page = PageRequest {
            after: None,
            limit: PageLimit::new(10).unwrap(),
        };
        let audit = db.list_audit(page.clone()).await.unwrap().items;
        let outbox = db.read_outbox(page).await.unwrap().items;
        assert_eq!(audit.len(), 2);
        assert_eq!(outbox.len(), 2);
        assert_ne!(audit[0].request.id, audit[1].request.id);
        for ((entry, event), (enabled, version)) in
            audit.into_iter().zip(outbox).zip([(true, 1), (false, 2)])
        {
            let action = AuditAction::FeatureFlagChanged {
                name: "queue".into(),
                enabled,
                version,
            };
            assert_eq!(
                entry.actor,
                Actor::Braid {
                    component: BraidComponent::Settings
                }
            );
            assert_eq!(entry.action, action);
            assert_eq!(entry.seq, event.seq);
            assert_eq!(event.kind, OutboxKind::Change(action));
        }
        db.close().await.unwrap();
    });
}

#[test]
fn flags_validate_before_io_and_cannot_open_a_locked_instance() {
    let dir = data_dir();
    let path = dir.path();
    rejected(
        flags(path, &["set", "unregistered", "on"]),
        "unknown feature flag",
    );
    rejected(flags(path, &["set", "queue", "true"]), "on or off");
    rejected(flags(path, &["list"]), "No such file");
    assert!(!PrivateDir::open(path).unwrap().has_entries().unwrap());

    initialize(path);
    let lock = PrivateDir::open(path)
        .unwrap()
        .try_lock_exclusive()
        .unwrap();
    rejected(flags(path, &["list"]), "already in use");
    rejected(flags(path, &["set", "queue", "on"]), "already in use");
    drop(lock);
    assert!(success(flags(path, &["list"])).contains("version=default"));
}

#[test]
fn flags_refuse_pending_migrations_without_applying_them() {
    let dir = data_dir();
    let path = dir.path();
    initialize(path);
    let meta = path.join("db/meta.db");
    let conn = Connection::open(&meta).unwrap();
    let version: u32 = conn
        .query_row("SELECT max(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    conn.execute(
        "DELETE FROM schema_migrations WHERE version = ?1",
        [version],
    )
    .unwrap();
    conn.close().unwrap();
    rejected(flags(path, &["list"]), "start braid serve");
    rejected(flags(path, &["set", "queue", "on"]), "start braid serve");
    let conn = Connection::open(meta).unwrap();
    let after: u32 = conn
        .query_row("SELECT max(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(after, version - 1);
}
