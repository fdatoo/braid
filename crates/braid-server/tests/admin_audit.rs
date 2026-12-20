//! Exercises the operator command against a real SQLite audit trail.

use braid_db::{Db, IssuedCredential, OutboxSeq, PageLimit, PageRequest, Request, SetupTokenHash};
use braid_db_sqlite::{AuditReader, SqliteDb};
use braid_rt::Clock;
use serde_json::{Value, json};
use std::process::Command;

#[test]
fn admin_audit_prints_committed_rows_in_sequence_across_pages() {
    let data = tempfile::tempdir().unwrap();
    let executor = rt_tokio::Executor::new().unwrap();
    let rt = executor.handle();
    let (db, request) = executor.block_on(async {
        let db = SqliteDb::open(&rt, data.path()).await.unwrap();
        let request = Request {
            id: "0194504a-0000-7000-8000-000000000001".parse().unwrap(),
        };
        db.rotate_setup_token(
            request,
            IssuedCredential {
                hash: SetupTokenHash::from_bytes([43; 32]),
                display_hint: [43; 4],
            },
        )
        .await
        .unwrap();
        for _ in 0..PageLimit::MAX {
            db.record_password_denial(request).await.unwrap();
        }
        (db, request)
    });
    let output = Command::new(env!("CARGO_BIN_EXE_braid"))
        .args(["admin", "audit", "--data"])
        .arg(data.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = str::from_utf8(&output.stdout).unwrap();
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), usize::from(PageLimit::MAX) + 1);
    assert_eq!(
        rows[0]["actor"],
        json!({"kind": "braid", "component": "settings"})
    );
    assert_eq!(rows[0]["resource"], json!({"kind": "instance"}));
    assert_eq!(rows[0]["result"], "applied");
    assert_eq!(rows[0]["principal"], Value::Null);
    assert_eq!(rows.last().unwrap()["action"], "sign_in_denied");
    assert_eq!(rows.last().unwrap()["result"], "denied");
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["sequence"], (i + 1).to_string());
        assert_eq!(row["request_id"], request.id.to_string());
        let recorded_at = row["recorded_at"].as_str().unwrap().parse::<i64>().unwrap();
        assert!(recorded_at > 0 && recorded_at <= rt.now().as_unix_micros());
    }
    let tail = PageRequest {
        after: OutboxSeq::new(i64::from(PageLimit::MAX) + 1),
        limit: PageLimit::new(1).unwrap(),
    };
    assert!(
        executor
            .block_on(db.list_audit(tail.clone()))
            .unwrap()
            .items
            .is_empty(),
        "audit reads must not append rows",
    );

    let reader = AuditReader::open(data.path()).unwrap();
    let latest = executor
        .block_on(db.record_password_denial(request))
        .unwrap();
    assert!(reader.read(tail.clone()).unwrap().items.is_empty());
    let reopened = AuditReader::open(data.path()).unwrap();
    assert_eq!(reopened.read(tail).unwrap().items[0].seq, latest.seq);
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn admin_audit_refuses_invalid_arguments_and_does_not_bootstrap() {
    let root = tempfile::tempdir().unwrap();
    for args in [
        &["admin"][..],
        &["admin", "audit"][..],
        &["admin", "audit", "--data", "-"][..],
        &["admin", "audit", "--data", "absent", "--data", "absent"][..],
        &["admin", "audit", "--data", "absent"][..],
        &["admin", "audit", "--data", "."][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_braid"))
            .args(args)
            .current_dir(root.path())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        for path in ["absent", "db", "keys"] {
            let error = rt_tokio::PrivateDir::open(&root.path().join(path))
                .err()
                .unwrap();
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        }
    }
}
