use super::*;
use braid_types::Timestamp;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
mod crash;

fn run_test_writes(conn: &mut Connection, queue: &mut mpsc::Receiver<WriteJob>, clock: &dyn Clock) {
    run_writes(conn, queue, clock, &WalCheckpoint::default());
}

#[derive(Default)]
struct BatchClock(AtomicU64);

impl Clock for BatchClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_micros(0)
    }

    fn monotonic_micros(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

fn enqueue<T: Send + 'static>(
    queue: &mpsc::Sender<WriteJob>,
    op: impl FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
) -> oneshot::Receiver<Result<T, DbError>> {
    let (reply, result) = oneshot::channel();
    assert!(queue.try_send(write_job(op, reply)).is_ok());
    result
}

fn result<T>(mut reply: oneshot::Receiver<Result<T, DbError>>) -> Result<T, DbError> {
    reply.try_recv().unwrap().unwrap()
}

fn execute(tx: &Connection, sql: &str) -> Result<(), DbError> {
    tx.execute_batch(sql).map_err(storage)
}

fn conflict_with_first_write(tx: &Transaction<'_>) -> Result<(), DbError> {
    let error = tx.execute("INSERT INTO writes VALUES (1)", []).unwrap_err();
    assert_eq!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::ConstraintViolation)
    );
    Err(DbError::Conflict)
}

fn rows(conn: &Connection) -> Vec<u32> {
    let mut stmt = conn.prepare("SELECT id FROM writes ORDER BY id").unwrap();
    stmt.query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn fixture() -> (tempfile::TempDir, PathBuf, Connection) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("meta.db");
    let conn = open_connection(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         CREATE TABLE writes (id INTEGER PRIMARY KEY);",
    )
    .unwrap();
    (directory, path, conn)
}

fn reopen(path: &Path) -> Connection {
    open_connection(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

#[test]
fn close_waits_for_an_accepted_write_even_after_its_caller_cancels() {
    use std::{future::poll_fn, pin::pin, sync::mpsc as blocking, task::Poll};

    let directory = tempfile::tempdir().unwrap();
    let executor = rt_tokio::Executor::new().unwrap();
    executor.block_on(async {
        let db = FileDb::open(executor.handle(), directory.path(), "meta", 1, |conn| {
            execute(conn, "CREATE TABLE writes (id INTEGER PRIMARY KEY)")
        })
        .await
        .unwrap();
        let (entered, started) = oneshot::channel();
        let (release, proceed) = blocking::channel();
        drop(enqueue(&db.writer, move |tx| {
            entered.send(()).unwrap();
            proceed.recv_timeout(Duration::from_secs(5)).unwrap();
            execute(tx, "INSERT INTO writes VALUES (7)")
        }));
        started.await.unwrap();
        let mut closing = pin!(db.close());
        assert!(poll_fn(|cx| Poll::Ready(closing.as_mut().poll(cx).is_pending())).await);
        release.send(()).unwrap();
        closing.await.unwrap();
        assert_eq!(rows(&reopen(&directory.path().join("meta.db"))), [7]);
    });
}

#[test]
fn close_waits_for_readers_after_a_fatal_writer_error() {
    use std::{future::poll_fn, pin::pin, sync::mpsc as blocking, task::Poll};

    let directory = tempfile::tempdir().unwrap();
    let executor = rt_tokio::Executor::new().unwrap();
    executor.block_on(async {
        let db = FileDb::open(executor.handle(), directory.path(), "meta", 1, |conn| {
            execute(conn, "CREATE TABLE writes (id INTEGER PRIMARY KEY)")
        })
        .await
        .unwrap();
        let (entered, started) = oneshot::channel();
        let (release, proceed) = blocking::channel();
        let (finished, read_done) = oneshot::channel();
        db.readers
            .send(Box::new(move |conn| {
                assert!(
                    conn.db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE)
                        .unwrap()
                );
                entered.send(()).unwrap();
                proceed.recv_timeout(Duration::from_secs(5)).unwrap();
                finished.send(rows(conn)).unwrap();
            }))
            .await
            .unwrap();
        started.await.unwrap();

        let failed = db
            .write(|tx| {
                execute(tx, "INSERT INTO writes VALUES (7)")?;
                Err::<(), _>(storage(rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR_FSYNC),
                    None,
                )))
            })
            .await;
        assert!(matches!(failed, Err(DbError::Storage(_))));
        let later = db
            .write(|_| -> Result<(), DbError> {
                panic!("writer processed another transaction after the I/O error");
            })
            .await;
        assert!(matches!(later, Err(DbError::Storage(_))));

        let mut closing = pin!(db.close());
        assert!(poll_fn(|cx| Poll::Ready(closing.as_mut().poll(cx).is_pending())).await);
        release.send(()).unwrap();
        closing.await.unwrap();
        assert!(read_done.await.unwrap().is_empty());
        assert!(rows(&reopen(&directory.path().join("meta.db"))).is_empty());
    });
}

#[test]
fn begin_immediate_rejects_a_write_before_running_it_if_the_file_is_locked() {
    let (_dir, path, mut conn) = fixture();
    let mut other = open_connection(&path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
    let lock = other
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    conn.busy_timeout(Duration::ZERO).unwrap();
    let (send, mut queue) = mpsc::channel(WRITE_QUEUE_CAPACITY);
    let rejected = enqueue(&send, |_| -> Result<(), DbError> {
        panic!("operation ran without acquiring the write lock");
    });
    drop(send);
    run_test_writes(&mut conn, &mut queue, &BatchClock::default());
    assert!(matches!(
        result(rejected),
        Err(DbError::Storage(error))
            if error.downcast_ref::<rusqlite::Error>().unwrap().sqlite_error_code()
                == Some(rusqlite::ErrorCode::DatabaseBusy)
    ));

    lock.commit().unwrap();
    let (send, mut queue) = mpsc::channel(WRITE_QUEUE_CAPACITY);
    let next = enqueue(&send, |tx| execute(tx, "INSERT INTO writes VALUES (1)"));
    drop(send);
    run_test_writes(&mut conn, &mut queue, &BatchClock::default());
    result(next).unwrap();
    assert_eq!(rows(&reopen(&path)), [1]);
}

#[test]
fn sc_1_failed_operation_rolls_back_alone_and_shutdown_drains_the_batch() {
    let (_dir, path, mut conn) = fixture();
    let (send, mut queue) = mpsc::channel(WRITE_QUEUE_CAPACITY);
    let mut first = enqueue(&send, |tx| execute(tx, "INSERT INTO writes VALUES (1)"));
    let mut failed = enqueue(&send, |tx| {
        execute(tx, "INSERT INTO writes VALUES (2)")?;
        Err::<(), _>(DbError::Conflict)
    });
    let reader = reopen(&path);
    let last = enqueue(&send, move |tx| {
        assert!(first.try_recv().unwrap().is_none());
        assert!(failed.try_recv().unwrap().is_none());
        assert!(rows(&reader).is_empty());
        assert_eq!(rows(tx), [1]);
        execute(tx, "INSERT INTO writes VALUES (3)")?;
        Ok((first, failed))
    });
    let canceled = enqueue(&send, |tx| execute(tx, "INSERT INTO writes VALUES (4)"));
    drop(canceled);
    drop(send);
    run_test_writes(&mut conn, &mut queue, &BatchClock::default());

    let (first, failed) = result(last).unwrap();
    result(first).unwrap();
    assert!(matches!(result(failed), Err(DbError::Conflict)));
    drop(conn);
    assert_eq!(rows(&reopen(&path)), [1, 3, 4]);
}

#[test]
fn failed_outer_commit_overrides_sibling_success_and_conflict() {
    let (_dir, path, mut conn) = fixture();
    conn.execute_batch(
        "CREATE TABLE deferred (
            id INTEGER REFERENCES writes(id) DEFERRABLE INITIALLY DEFERRED
         );",
    )
    .unwrap();
    let (send, mut queue) = mpsc::channel(WRITE_QUEUE_CAPACITY);
    let clock = Arc::new(BatchClock::default());
    let first = enqueue(&send, |tx| execute(tx, "INSERT INTO writes VALUES (1)"));
    let reject = enqueue(&send, conflict_with_first_write);
    let second = enqueue(&send, {
        let clock = Arc::clone(&clock);
        move |tx| {
            execute(tx, "INSERT INTO deferred VALUES (99)")?;
            clock.0.store(2_000, Ordering::Relaxed);
            Ok(())
        }
    });
    let next = enqueue(&send, |tx| {
        assert!(rows(tx).is_empty());
        execute(tx, "INSERT INTO writes VALUES (3)")
    });
    drop(send);
    run_test_writes(&mut conn, &mut queue, clock.as_ref());

    for reply in [first, reject, second] {
        assert!(matches!(result(reply), Err(DbError::CommitUnknown(_))));
    }
    result(next).unwrap();
    drop(conn);
    let reopened = reopen(&path);
    assert_eq!(rows(&reopened), [3]);
    assert_eq!(
        reopened
            .query_row("SELECT count(*) FROM deferred", [], |row| row
                .get::<_, u32>(0))
            .unwrap(),
        0
    );
}

#[test]
fn sqlite_automatic_rollback_aborts_batch_without_running_next_job_outside_a_transaction() {
    let (_dir, path, mut conn) = fixture();
    let (send, mut queue) = mpsc::channel(WRITE_QUEUE_CAPACITY);
    let first = enqueue(&send, |tx| execute(tx, "INSERT INTO writes VALUES (1)"));
    let reject = enqueue(&send, conflict_with_first_write);
    let abort = enqueue(&send, |tx| {
        execute(tx, "INSERT OR ROLLBACK INTO writes VALUES (1)")
    });
    let next = enqueue(&send, |tx| {
        assert!(!tx.is_autocommit());
        assert!(rows(tx).is_empty());
        execute(tx, "INSERT INTO writes VALUES (3)")
    });
    drop(send);
    run_test_writes(&mut conn, &mut queue, &BatchClock::default());

    for reply in [first, reject, abort] {
        assert!(matches!(result(reply), Err(DbError::Storage(_))));
    }
    result(next).unwrap();
    drop(conn);
    assert_eq!(rows(&reopen(&path)), [3]);
}

#[test]
fn sc_1_commits_after_at_most_64_operations_even_with_a_nonempty_queue() {
    let (_dir, path, mut conn) = fixture();
    let (send, mut queue) = mpsc::channel(NonZeroUsize::new(65).unwrap());
    let replies: Vec<_> = (1..64)
        .map(|id| {
            enqueue(&send, move |tx| {
                tx.execute("INSERT INTO writes VALUES (?1)", [id])
                    .map_err(storage)
            })
        })
        .collect();
    let reader = reopen(&path);
    let sixty_fourth = enqueue(&send, move |tx| {
        assert!(rows(&reader).is_empty());
        assert_eq!(rows(tx), (1..64).collect::<Vec<_>>());
        execute(tx, "INSERT INTO writes VALUES (64)")
    });
    let reader = reopen(&path);
    let last = enqueue(&send, move |_| Ok(rows(&reader)));
    drop(send);
    run_test_writes(&mut conn, &mut queue, &BatchClock::default());
    for reply in replies {
        assert_eq!(result(reply).unwrap(), 1);
    }
    result(sixty_fourth).unwrap();
    assert_eq!(result(last).unwrap(), (1..=64).collect::<Vec<_>>());
}

#[test]
fn sc_1_elapsed_budget_commits_the_batch_even_with_a_nonempty_queue() {
    let (_dir, path, mut conn) = fixture();
    let (send, mut queue) = mpsc::channel(WRITE_QUEUE_CAPACITY);
    let clock = Arc::new(BatchClock::default());
    let first = enqueue(&send, {
        let clock = Arc::clone(&clock);
        move |tx| {
            execute(tx, "INSERT INTO writes VALUES (1)")?;
            clock.0.store(1_999, Ordering::Relaxed);
            Ok(())
        }
    });
    let reader = reopen(&path);
    let second = enqueue(&send, {
        let clock = Arc::clone(&clock);
        move |tx| {
            assert!(rows(&reader).is_empty());
            execute(tx, "INSERT INTO writes VALUES (2)")?;
            clock.0.store(2_000, Ordering::Relaxed);
            Ok(())
        }
    });
    let reader = reopen(&path);
    let last = enqueue(&send, move |_| Ok(rows(&reader)));
    drop(send);
    run_test_writes(&mut conn, &mut queue, clock.as_ref());

    result(first).unwrap();
    result(second).unwrap();
    assert_eq!(result(last).unwrap(), [1, 2]);
}
