//! Native SQLite implementation of the Braid database port.

mod accounts;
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

pub use braid_db::DbError;
pub use migrations::{PlannedMigration, plan as plan_upgrade};

use braid_rt::{Clock, Runtime};
use braid_types::Timestamp;
use rusqlite::Transaction;
use std::{path::Path, sync::Arc};
use worker::FileDb;

/// One instance's SQLite files and their dedicated connection workers.
///
/// Open once per data directory and share the handle between services. Dropping
/// the handle closes submission; workers drain accepted work and close their
/// own connections without blocking the executor.
pub struct SqliteDb {
    meta: FileDb,
    _stream: FileDb,
    _search: FileDb,
    clock: Arc<dyn Clock>,
}

impl SqliteDb {
    /// Opens or initializes `db/{meta,stream,search}.db` under `data_dir`.
    ///
    /// The caller must own the stopped instance exclusively until this handle
    /// is dropped. Startup completes or recovers upgrades before opening any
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
        let directory = data_dir.join("db");
        let clock: Arc<dyn Clock> = Arc::new(clock);
        migrations::prepare(rt, data_dir, clock.now(), migrations::REGISTRY, |_| Ok(())).await?;
        let meta = FileDb::open(rt.clone(), &directory, "meta", 2, |_| Ok(())).await?;
        let stream = FileDb::open(rt.clone(), &directory, "stream", 1, |_| Ok(())).await?;
        let search = FileDb::open(rt.clone(), &directory, "search", 1, |_| Ok(())).await?;
        rt.sync_dir(&directory).await.map_err(storage)?;
        rt.sync_dir(data_dir).await.map_err(storage)?;
        Ok(Self {
            meta,
            _stream: stream,
            _search: search,
            clock,
        })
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

fn storage(error: impl std::error::Error + Send + Sync + 'static) -> DbError {
    DbError::Storage(Box::new(error))
}

fn commit_unknown(error: impl std::error::Error + Send + Sync + 'static) -> DbError {
    DbError::CommitUnknown(Box::new(error))
}
