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

#[cfg(test)]
mod tests {
    use super::*;
    use rt_tokio::Executor;

    #[test]
    fn upgrade_plan_reports_pending_migration_and_unknown_cost() {
        let dir = tempfile::tempdir().unwrap();
        let executor = Executor::new().unwrap();
        let rt = executor.handle();
        executor.block_on(async {
            let data = dir.path().join("missing data");
            let migrations = plan_upgrade(&rt, &data).await.unwrap();
            let mut output = Vec::new();
            write_plan(&mut output, &migrations).unwrap();
            assert_eq!(
                output,
                b"1: initialize M0 schema (estimated time: unknown)\n"
            );
            plan(&rt, &data).await.unwrap();
            assert_eq!(
                rt.file_len(&data).await.unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
            output.clear();
            write_plan(&mut output, &[]).unwrap();
            assert_eq!(output, b"No pending migrations.\n");
        });
    }
}
