//! Native SQLite implementation of the Braid database port.

mod accounts;
mod audit_reader;
mod db;
mod effects;
mod factors;
mod migrations;
mod settings;
mod sign_in;
mod sql;
mod worker;

#[cfg(test)]
mod tests;

pub use audit_reader::AuditReader;
pub use braid_db::DbError;
pub use migrations::{PlannedMigration, plan as plan_upgrade, plan_new_instance};

use braid_rt::{Clock, Runtime};
use braid_types::Timestamp;
use rusqlite::Transaction;
use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use worker::FileDb;

/// One instance's SQLite files and their dedicated connection workers.
///
/// Open once per data directory and share the handle between services. Dropping
/// the handle closes submission; workers drain asynchronously. Use
/// [`Self::close`] before releasing exclusive instance ownership.
pub struct SqliteDb {
    meta: FileDb,
    stream: FileDb,
    search: FileDb,
    clock: Arc<dyn Clock>,
    writer_probe: Arc<AtomicBool>,
}

impl SqliteDb {
    /// Opens or initializes `db/{meta,stream,search}.db` under `data_dir`.
    ///
    /// The caller must own the stopped instance exclusively until this handle
    /// is closed. Startup completes or recovers upgrades before opening any
    /// service connections.
    ///
    /// The runtime supplies directory operations and the wall clock. All SQLite
    /// operations, including opening and closing connections, run off executor.
    pub async fn open(rt: &impl Runtime, data_dir: &Path) -> Result<Self, DbError> {
        Self::open_with_clock(rt, data_dir, rt.clone()).await
    }

    /// Opens the same files using a separately supplied clock.
    pub async fn open_with_clock(
        rt: &impl Runtime,
        data_dir: &Path,
        clock: impl Clock + 'static,
    ) -> Result<Self, DbError> {
        let clock: Arc<dyn Clock> = Arc::new(clock);
        migrations::prepare(rt, data_dir, clock.now(), migrations::REGISTRY, |_| Ok(())).await?;
        Self::open_files(rt, data_dir, clock).await
    }

    /// Opens an existing, current instance for local maintenance. Does not
    /// initialize, upgrade or restore storage. The caller must hold exclusive
    /// instance ownership until [`Self::close`] returns.
    pub async fn open_existing(rt: &impl Runtime, data_dir: &Path) -> Result<Self, DbError> {
        migrations::require_current(rt, &data_dir.join("db")).await?;
        Self::open_files(rt, data_dir, Arc::new(rt.clone())).await
    }

    async fn open_files(
        rt: &impl Runtime,
        data_dir: &Path,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, DbError> {
        let directory = data_dir.join("db");
        let meta = FileDb::open(rt.clone(), &directory, "meta", 2, |_| Ok(())).await?;
        let stream = match FileDb::open(rt.clone(), &directory, "stream", 1, |_| Ok(())).await {
            Ok(stream) => stream,
            Err(error) => {
                let _ = meta.close().await;
                return Err(error);
            }
        };
        let search = match FileDb::open(rt.clone(), &directory, "search", 1, |_| Ok(())).await {
            Ok(search) => search,
            Err(error) => {
                let _ = close_files([meta, stream]).await;
                return Err(error);
            }
        };
        let db = Self {
            meta,
            stream,
            search,
            clock,
            writer_probe: Arc::new(AtomicBool::new(false)),
        };
        let synced = async {
            rt.sync_dir(&directory).await?;
            rt.sync_dir(data_dir).await
        }
        .await;
        if let Err(error) = synced {
            let _ = db.close().await;
            return Err(storage(error));
        }
        Ok(db)
    }

    /// Checks that all three databases respond and the metadata writer can
    /// commit a no-op transaction against the current migration version.
    pub async fn check_ready(&self) -> Result<(), DbError> {
        // Readiness is public. A timed-out request must not enable a new
        // probe while its accepted writer job is still stuck in the queue.
        let probe = WriterProbe::try_acquire(&self.writer_probe)?;
        let _probe = self
            .meta
            .write(move |tx| {
                if migrations::schema_version(tx)? != migrations::head(migrations::REGISTRY) {
                    return Err(storage(io::Error::other("database schema is not current")));
                }
                Ok(probe)
            })
            .await?;
        self.stream.read(read_schema).await?;
        self.search.read(read_schema).await
    }

    /// Stops submission, drains all accepted work, then waits for the
    /// connections to close. Do not release instance ownership before this
    /// returns. Calling this is not a substitute for draining HTTP first.
    pub async fn close(self) -> Result<(), DbError> {
        close_files([self.meta, self.stream, self.search]).await
    }

    async fn read<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Transaction<'_>) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError> {
        self.meta.read(query).await
    }

    async fn read_at<T: Send + 'static>(
        &self,
        query: impl FnOnce(&Transaction<'_>, Timestamp) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError> {
        let clock = Arc::clone(&self.clock);
        self.read(move |tx| query(tx, clock.now())).await
    }

    async fn write<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&Transaction<'_>, Timestamp) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, DbError> {
        let clock = Arc::clone(&self.clock);
        self.meta.write(move |tx| operation(tx, clock.now())).await
    }
}

struct WriterProbe(Arc<AtomicBool>);

impl WriterProbe {
    fn try_acquire(active: &Arc<AtomicBool>) -> Result<Self, DbError> {
        if active.swap(true, Ordering::AcqRel) {
            return Err(storage(io::Error::new(
                io::ErrorKind::WouldBlock,
                "readiness probe in progress",
            )));
        }
        Ok(Self(Arc::clone(active)))
    }
}

impl Drop for WriterProbe {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

async fn close_files<const N: usize>(files: [FileDb; N]) -> Result<(), DbError> {
    let mut status = Ok(());
    for file in files {
        status = status.and(file.close().await);
    }
    status
}

fn read_schema(tx: &Transaction<'_>) -> Result<(), DbError> {
    tx.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))
        .map(|_| ())
        .map_err(storage)
}

fn storage(error: impl std::error::Error + Send + Sync + 'static) -> DbError {
    DbError::Storage(Box::new(error))
}

fn commit_unknown(error: impl std::error::Error + Send + Sync + 'static) -> DbError {
    DbError::CommitUnknown(Box::new(error))
}
