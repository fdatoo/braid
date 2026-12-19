//! Adapter-only SC-1 measurement. Run with:
//! `cargo test --release --locked -p braid-db-sqlite sc_1_disjoint_writer_budget -- --ignored --nocapture`

use super::*;
use braid_rt::Runtime;
use rt_tokio::{Executor, TokioRuntime};

const TRIAL_MICROS: u64 = 5_000_000;

#[test]
#[ignore = "wall-clock microbenchmark; run in release mode on an idle machine"]
fn sc_1_disjoint_writer_budget() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        for writers in [1_u32, 64, 1_000] {
            trial(&rt, writers).await;
        }
    });
}

async fn trial(rt: &TokioRuntime, writers: u32) {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(
        FileDb::open(rt.clone(), dir.path(), "meta", 1, move |conn| {
            write_transaction(conn, |tx| {
                tx.execute_batch(
                    "CREATE TABLE refs (name INTEGER PRIMARY KEY, oid BLOB NOT NULL);
                     CREATE TABLE ref_log (
                        seq INTEGER PRIMARY KEY, name INTEGER NOT NULL,
                        old_oid BLOB NOT NULL, new_oid BLOB NOT NULL
                     );
                     CREATE TABLE outbox (seq INTEGER PRIMARY KEY, name INTEGER NOT NULL);",
                )
                .map_err(storage)?;
                let mut insert = tx
                    .prepare("INSERT INTO refs VALUES (?1, ?2)")
                    .map_err(storage)?;
                for name in 0..writers {
                    insert.execute((name, oid(0))).map_err(storage)?;
                }
                Ok(())
            })
        })
        .await
        .unwrap(),
    );
    let start = rt.monotonic_micros();
    let mut tasks = Vec::with_capacity(writers as usize);
    for name in 0..writers {
        let db = Arc::clone(&db);
        let rt = rt.clone();
        tasks.push(rt.clone().spawn(async move {
            let mut waits = Vec::new();
            let mut revision = 0;
            loop {
                let submitted = rt.monotonic_micros();
                if submitted - start >= TRIAL_MICROS {
                    return waits;
                }
                db.write(move |tx| move_ref(tx, name, revision))
                    .await
                    .unwrap();
                waits.push(rt.monotonic_micros() - submitted);
                revision += 1;
            }
        }));
    }
    let mut waits = Vec::new();
    for task in tasks {
        waits.extend(task.join().await.unwrap());
    }
    let elapsed = rt.monotonic_micros() - start;
    waits.sort_unstable();
    let commits = waits.len();
    let p99 = waits[(commits * 99).div_ceil(100) - 1];
    let persisted: (i64, i64) = db
        .read(|tx| {
            tx.query_row(
                "SELECT (SELECT count(*) FROM ref_log), (SELECT count(*) FROM outbox)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(storage)
        })
        .await
        .unwrap();
    let persisted_commits = i64::try_from(commits).unwrap();
    assert_eq!(persisted, (persisted_commits, persisted_commits));
    println!(
        "{writers:>4} writers: {commits:>6} ref commits in {:.3} s, {:.0} commits/s, p99 wait {:.3} ms",
        elapsed as f64 / 1_000_000.0,
        commits as f64 * 1_000_000.0 / elapsed as f64,
        p99 as f64 / 1_000.0,
    );
}

fn move_ref(tx: &Transaction<'_>, name: u32, revision: u64) -> Result<(), DbError> {
    let old = oid(revision);
    let new = oid(revision + 1);
    let changed = tx
        .execute(
            "UPDATE refs SET oid = ?1 WHERE name = ?2 AND oid = ?3",
            (new, name, old),
        )
        .map_err(storage)?;
    if changed != 1 {
        return Err(DbError::Conflict);
    }
    tx.execute(
        "INSERT INTO ref_log (name, old_oid, new_oid) VALUES (?1, ?2, ?3)",
        (name, old, new),
    )
    .map_err(storage)?;
    tx.execute("INSERT INTO outbox (name) VALUES (?1)", [name])
        .map_err(storage)?;
    Ok(())
}

fn oid(revision: u64) -> [u8; 32] {
    let mut oid = [0; 32];
    oid[..8].copy_from_slice(&revision.to_le_bytes());
    oid
}
