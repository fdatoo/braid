//! Native SQLite implementation of the Braid database port.

mod accounts;
mod db;
mod effects;
mod factors;
mod settings;
mod sign_in;
mod sql;
mod worker;

#[cfg(test)]
mod tests;

use braid_db::DbError;
use braid_rt::{Clock, Runtime};
use braid_types::Timestamp;
use rusqlite::{Connection, Transaction};
use std::{io, path::Path, sync::Arc};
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
        rt.create_dir_all(&directory).await.map_err(storage)?;
        let clock: Arc<dyn Clock> = Arc::new(clock);
        let boot_clock = Arc::clone(&clock);
        let meta = FileDb::open(&directory, "meta", 2, move |conn| {
            initialize(conn, boot_clock.as_ref())
        })
        .await?;
        let stream = FileDb::open(&directory, "stream", 1, |_| Ok(())).await?;
        let search = FileDb::open(&directory, "search", 1, |_| Ok(())).await?;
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

const SCHEMA_VERSION: u32 = 2;

fn initialize(conn: &mut Connection, clock: &dyn Clock) -> Result<(), DbError> {
    worker::write_transaction(conn, |tx| {
        let has_schema: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table'
                    AND name = 'schema_migrations')",
                [],
                |row| row.get(0),
            )
            .map_err(storage)?;
        let version = if has_schema {
            settings::schema_version(tx)?
        } else {
            0
        };
        match version {
            SCHEMA_VERSION => return Ok(()),
            0 if !has_schema => {
                tx.execute_batch(include_str!("meta.sql"))
                    .map_err(storage)?;
                record_schema(tx, 1, clock.now())?;
            }
            1 => {}
            _ => {
                return Err(storage(io::Error::other(format!(
                    "unsupported meta.db schema version {version}; expected {SCHEMA_VERSION}"
                ))));
            }
        }
        // This additive bootstrap step also accepts unreleased databases
        // created before the pending-password operation was added.
        tx.execute_batch(include_str!("pending_password.sql"))
            .map_err(storage)?;
        record_schema(tx, SCHEMA_VERSION, clock.now())
    })
}

fn record_schema(tx: &Transaction<'_>, version: u32, now: Timestamp) -> Result<(), DbError> {
    tx.execute(
        "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
        (version, now.as_unix_micros()),
    )
    .map_err(storage)?;
    Ok(())
}

fn storage(error: impl std::error::Error + Send + Sync + 'static) -> DbError {
    DbError::Storage(Box::new(error))
}

fn commit_unknown(error: impl std::error::Error + Send + Sync + 'static) -> DbError {
    DbError::CommitUnknown(Box::new(error))
}
