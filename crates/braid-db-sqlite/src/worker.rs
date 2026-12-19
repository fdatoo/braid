use crate::{commit_unknown, storage};
use braid_db::DbError;
use braid_rt::{Clock, Duration, mpsc, oneshot};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use std::{io, num::NonZeroUsize, path::Path, path::PathBuf, sync::Arc, thread};

#[cfg(test)]
mod benchmark;
#[cfg(test)]
mod tests;

type ReadJob = Box<dyn FnOnce(&mut Connection) + Send>;
type WriteJob = Box<dyn FnOnce(Result<&mut WriteBatch<'_>, DbError>) + Send>;
type DeferredReply = Box<dyn FnOnce(Option<&BatchFailure>)>;

// Admit the §15 workload into the FIFO rather than wake competing producers
// for each newly available slot. The batch limit bounds transaction size.
const WRITE_QUEUE_CAPACITY: NonZeroUsize = NonZeroUsize::new(1_024).unwrap();
const READ_QUEUE_CAPACITY: usize = 64;
const MAX_BATCH_OPERATIONS: usize = 64;
const MAX_BATCH_MICROS: u64 = 2_000;

struct ReadInbox(async_channel::Receiver<ReadJob>);

impl Drop for ReadInbox {
    fn drop(&mut self) {
        // If the last worker exits abnormally, release accepted replies even
        // while handles to the closed submission queue still exist.
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }
}

pub(crate) struct FileDb {
    writer: mpsc::Sender<WriteJob>,
    readers: async_channel::Sender<ReadJob>,
}

impl FileDb {
    pub(crate) async fn open(
        clock: impl Clock + 'static,
        directory: &Path,
        name: &'static str,
        reader_count: usize,
        initialize: impl FnOnce(&mut Connection) -> Result<(), DbError> + Send + 'static,
    ) -> Result<Self, DbError> {
        let path = directory.join(format!("{name}.db"));
        let (writer, mut writer_queue) = mpsc::channel(WRITE_QUEUE_CAPACITY);
        start_worker(
            format!("sqlite-{name}-writer"),
            path.clone(),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
            move |conn| {
                let mode: String = conn
                    .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
                    .map_err(storage)?;
                if mode != "wal" {
                    return Err(storage(io::Error::other("could not enable SQLite WAL")));
                }
                if name == "meta" {
                    conn.pragma_update(None, "synchronous", "FULL")
                        .map_err(storage)?;
                }
                initialize(conn)
            },
            move |conn| run_writes(conn, &mut writer_queue, &clock),
        )
        .await?;
        let (readers, reader_queue) = async_channel::bounded(READ_QUEUE_CAPACITY);
        let reader_queue = Arc::new(ReadInbox(reader_queue));
        for index in 0..reader_count {
            let queue = Arc::clone(&reader_queue);
            start_worker(
                format!("sqlite-{name}-reader-{index}"),
                path.clone(),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
                |_| Ok(()),
                move |conn| run_reads(conn, &queue),
            )
            .await?;
        }
        Ok(Self { writer, readers })
    }

    pub(crate) async fn read<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError> {
        let (reply, result) = oneshot::channel();
        self.readers
            .send(Box::new(move |conn| {
                let _ = reply.send(read_transaction(conn, query));
            }))
            .await
            .map_err(|_| worker_unavailable())?;
        result.await.map_err(storage)?
    }

    pub(crate) async fn write<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError> {
        let (reply, result) = oneshot::channel();
        self.writer
            .send(write_job(operation, reply))
            .await
            .map_err(|_| worker_unavailable())?;
        // Once accepted, the operation is independent of the waiting caller.
        result.await.map_err(commit_unknown)?
    }
}

fn worker_unavailable() -> DbError {
    storage(io::Error::other("SQLite worker is unavailable"))
}

fn read_transaction<T>(
    conn: &mut Connection,
    query: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
) -> Result<T, DbError> {
    let tx = conn.transaction().map_err(storage)?;
    let value = query(&tx)?;
    tx.commit().map_err(storage)?;
    Ok(value)
}

fn run_reads(conn: &mut Connection, queue: &ReadInbox) {
    while let Ok(job) = queue.0.recv_blocking() {
        job(conn);
        if !conn.is_autocommit() {
            break;
        }
    }
}

fn write_job<T: Send + 'static>(
    operation: impl FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
    reply: oneshot::Sender<Result<T, DbError>>,
) -> WriteJob {
    Box::new(move |batch| match batch {
        Ok(batch) => {
            let result = batch.run(operation);
            batch.replies.push(Box::new(move |failure| {
                // Even a domain rejection can depend on an earlier write in this batch.
                let _ = reply.send(match failure {
                    Some(failure) => Err(failure.for_caller()),
                    None => result,
                });
            }));
        }
        Err(error) => {
            let _ = reply.send(Err(error));
        }
    })
}

fn run_writes(conn: &mut Connection, queue: &mut mpsc::Receiver<WriteJob>, clock: &dyn Clock) {
    while let Some(first) = queue.recv_blocking() {
        let tx = match conn.transaction_with_behavior(TransactionBehavior::Immediate) {
            Ok(tx) => tx,
            Err(error) => {
                first(Err(storage(error)));
                continue;
            }
        };
        let started = clock.monotonic_micros();
        let mut batch = WriteBatch {
            tx,
            abort: None,
            replies: Vec::new(),
        };
        first(Ok(&mut batch));
        while batch.abort.is_none()
            && batch.replies.len() < MAX_BATCH_OPERATIONS
            && clock.monotonic_micros() - started < MAX_BATCH_MICROS
        {
            let Ok(job) = queue.try_recv() else {
                break;
            };
            job(Ok(&mut batch));
        }
        batch.finish();
        if !conn.is_autocommit() {
            // Rollback failed. Never run later jobs on this connection.
            queue.close();
            while let Ok(job) = queue.try_recv() {
                job(Err(worker_unavailable()));
            }
            break;
        }
    }
}

enum BatchFailure {
    Aborted(Arc<rusqlite::Error>),
    CommitUnknown(Arc<rusqlite::Error>),
}

impl BatchFailure {
    fn for_caller(&self) -> DbError {
        match self {
            Self::Aborted(error) => storage(Arc::clone(error)),
            Self::CommitUnknown(error) => commit_unknown(Arc::clone(error)),
        }
    }
}

struct WriteBatch<'conn> {
    tx: Transaction<'conn>,
    abort: Option<Arc<rusqlite::Error>>,
    replies: Vec<DeferredReply>,
}

impl WriteBatch<'_> {
    fn run<T>(
        &mut self,
        operation: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        // Keep the outer Transaction as the SQL interface for domain operations.
        // The writer alone owns the savepoint and transaction boundaries.
        self.control("SAVEPOINT braid_op")?;
        let result = operation(&self.tx);
        let cleanup = if result.is_ok() {
            self.control("RELEASE braid_op")
        } else {
            self.control("ROLLBACK TO braid_op; RELEASE braid_op")
        };
        result.and_then(|value| cleanup.map(|()| value))
    }

    fn control(&mut self, sql: &str) -> Result<(), DbError> {
        self.tx.execute_batch(sql).map_err(|error| {
            // SQLite may have rolled back the outer transaction itself. Any
            // failed savepoint command makes the entire batch uncommittable.
            let error = Arc::new(error);
            self.abort = Some(Arc::clone(&error));
            storage(error)
        })
    }

    fn finish(self) {
        let failure = if let Some(error) = self.abort {
            drop(self.tx);
            Some(BatchFailure::Aborted(error))
        } else {
            // rusqlite attempts rollback on drop if COMMIT left the transaction
            // active. That cleanup does not establish the outcome of COMMIT.
            self.tx
                .commit()
                .err()
                .map(|error| BatchFailure::CommitUnknown(Arc::new(error)))
        };
        for reply in self.replies {
            reply(failure.as_ref());
        }
    }
}

#[cfg(test)]
fn write_transaction<T>(
    conn: &mut Connection,
    operation: impl FnOnce(&Transaction<'_>) -> Result<T, DbError>,
) -> Result<T, DbError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    let value = match operation(&tx) {
        Ok(value) => value,
        Err(error) => {
            // Some SQLite errors already roll back the whole transaction.
            if !tx.is_autocommit() {
                tx.rollback().map_err(storage)?;
            }
            return Err(error);
        }
    };
    // A failed COMMIT is not evidence of a definitive failure at the storage
    // boundary. Transaction's rollback-on-drop still releases any open write.
    tx.commit().map_err(commit_unknown)?;
    Ok(value)
}

async fn start_worker(
    name: String,
    path: PathBuf,
    flags: OpenFlags,
    initialize: impl FnOnce(&mut Connection) -> Result<(), DbError> + Send + 'static,
    run: impl FnOnce(&mut Connection) + Send + 'static,
) -> Result<(), DbError> {
    let (ready, started) = oneshot::channel();
    thread::Builder::new()
        .name(name)
        .spawn(move || {
            let result = open_connection(&path, flags).and_then(|mut conn| {
                initialize(&mut conn)?;
                Ok(conn)
            });
            let mut conn = match result {
                Ok(conn) => conn,
                Err(error) => {
                    let _ = ready.send(Err(error));
                    return;
                }
            };
            if ready.send(Ok(())).is_err() {
                return;
            }
            run(&mut conn);
        })
        .map_err(storage)?;
    started.await.map_err(storage)?
}

fn open_connection(path: &Path, flags: OpenFlags) -> Result<Connection, DbError> {
    // Keep connection construction here so a fault VFS can later be selected
    // consistently for writers and readers via open_with_flags_and_vfs.
    let conn = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(storage)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(storage)?;
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(storage)?;
    conn.pragma_update(None, "trusted_schema", false)
        .map_err(storage)?;
    Ok(conn)
}
