use crate::{commit_unknown, storage};
use braid_db::DbError;
use braid_rt::{Duration, oneshot};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use std::{io, path::Path, path::PathBuf, sync::Arc, thread};

type Job = Box<dyn FnOnce(&mut Connection) + Send>;
type Queue = async_channel::Sender<Job>;

const QUEUE_CAPACITY: usize = 64;

struct Inbox(async_channel::Receiver<Job>);

impl Drop for Inbox {
    fn drop(&mut self) {
        // If the last worker exits abnormally, release accepted replies even
        // while handles to the closed submission queue still exist.
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }
}

pub(crate) struct FileDb {
    writer: Queue,
    readers: Queue,
}

impl FileDb {
    pub(crate) async fn open(
        directory: &Path,
        name: &'static str,
        reader_count: usize,
        initialize: impl FnOnce(&mut Connection) -> Result<(), DbError> + Send + 'static,
    ) -> Result<Self, DbError> {
        let path = directory.join(format!("{name}.db"));
        let (writer, writer_queue) = async_channel::bounded(QUEUE_CAPACITY);
        start_worker(
            format!("sqlite-{name}-writer"),
            path.clone(),
            Arc::new(Inbox(writer_queue)),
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
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )
        .await?;
        let (readers, reader_queue) = async_channel::bounded(QUEUE_CAPACITY);
        let reader_queue = Arc::new(Inbox(reader_queue));
        for index in 0..reader_count {
            start_worker(
                format!("sqlite-{name}-reader-{index}"),
                path.clone(),
                Arc::clone(&reader_queue),
                |_| Ok(()),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .await?;
        }
        Ok(Self { writer, readers })
    }

    pub(crate) async fn read<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError> {
        submit(
            &self.readers,
            move |conn| {
                let tx = conn.transaction().map_err(storage)?;
                let value = query(&tx)?;
                tx.commit().map_err(storage)?;
                Ok(value)
            },
            storage,
        )
        .await
    }

    pub(crate) async fn write<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError> {
        submit(
            &self.writer,
            move |conn| write_transaction(conn, operation),
            commit_unknown,
        )
        .await
    }
}

pub(crate) fn write_transaction<T>(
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

async fn submit<T: Send + 'static>(
    queue: &Queue,
    operation: impl FnOnce(&mut Connection) -> Result<T, DbError> + Send + 'static,
    lost_reply: fn(oneshot::Canceled) -> DbError,
) -> Result<T, DbError> {
    let (reply, result) = oneshot::channel();
    queue
        .send(Box::new(move |conn| {
            let _ = reply.send(operation(conn));
        }))
        .await
        .map_err(|_| storage(io::Error::other("SQLite worker is unavailable")))?;
    result.await.map_err(lost_reply)?
}

async fn start_worker(
    name: String,
    path: PathBuf,
    queue: Arc<Inbox>,
    initialize: impl FnOnce(&mut Connection) -> Result<(), DbError> + Send + 'static,
    flags: OpenFlags,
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
            while let Ok(job) = queue.0.recv_blocking() {
                job(&mut conn);
                if !conn.is_autocommit() {
                    // Do not reuse a connection whose rollback failed.
                    break;
                }
            }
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
