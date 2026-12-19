//! Read-only implementation of `braid upgrade --plan`.

use braid_db_sqlite::{DbError, plan_upgrade};
use braid_rt::Runtime;
use std::{
    io::{self, Write},
    path::Path,
};

pub(crate) async fn plan(rt: &impl Runtime, data_dir: &Path) -> Result<(), DbError> {
    let migrations = plan_upgrade(rt, data_dir).await?;
    write_plan(io::stdout().lock(), &migrations).map_err(|error| DbError::Storage(Box::new(error)))
}

fn write_plan(
    mut out: impl Write,
    migrations: &[braid_db_sqlite::PlannedMigration],
) -> io::Result<()> {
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
