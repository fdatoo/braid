//! Read-only implementation of `braid upgrade --plan`.

use braid_db_sqlite::{DbError, PlannedMigration};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use braid_db_sqlite::{plan_new_instance, plan_upgrade};
use braid_rt::Runtime;
use std::{
    io::{self, Write},
    path::Path,
};

pub(crate) async fn plan(rt: &impl Runtime, data_dir: &Path) -> Result<(), DbError> {
    let migrations = plan_exclusively(rt, data_dir).await?;
    write_plan(io::stdout().lock(), &migrations).map_err(storage)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn plan_exclusively(
    rt: &impl Runtime,
    data_dir: &Path,
) -> Result<Vec<PlannedMigration>, DbError> {
    let dir = match rt_tokio::PrivateDir::open(data_dir) {
        Ok(dir) => dir,
        // A plan for a missing instance is pure. Do not query that path
        // again after a concurrent serve could have created the directory.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(plan_new_instance()),
        Err(error) => return Err(storage(error)),
    };
    let _owner = dir.try_lock_exclusive().map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            storage(io::Error::new(error.kind(), "instance is already in use"))
        } else {
            storage(error)
        }
    })?;
    plan_upgrade(rt, data_dir).await
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
async fn plan_exclusively(_: &impl Runtime, _: &Path) -> Result<Vec<PlannedMigration>, DbError> {
    Err(storage(io::Error::new(
        io::ErrorKind::Unsupported,
        "instance locking is unavailable",
    )))
}

fn storage(error: io::Error) -> DbError {
    DbError::Storage(Box::new(error))
}

fn write_plan(mut out: impl Write, migrations: &[PlannedMigration]) -> io::Result<()> {
    if migrations.is_empty() {
        return writeln!(out, "No pending migrations.");
    }
    for migration in migrations {
        writeln!(
            out,
            "{}: {} (estimated time: unknown)",
            migration.version, migration.name
        )?;
    }
    Ok(())
}
