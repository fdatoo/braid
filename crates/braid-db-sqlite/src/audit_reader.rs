use crate::{effects, migrations, storage, worker};
use braid_db::{AuditEntry, AuditFilter, DbError, OutboxSeq, Page, PageRequest};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

/// Synchronous, read-only access to the audit trail for local operators.
///
/// A reader has a fixed upper bound. Pages do not hold a read transaction
/// open between calls and never include entries written after opening.
pub struct AuditReader {
    conn: Connection,
    through: i64,
}

impl AuditReader {
    /// Opens an existing metadata database without bootstrapping the instance.
    /// The operator must already be trusted to read the local database.
    pub fn open(data_dir: &Path) -> Result<Self, DbError> {
        let path = data_dir.join("db").join("meta.db");
        let mut conn = worker::open_connection(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let snapshot = conn.transaction().map_err(storage)?;
        migrations::require_audit_schema(&snapshot)?;
        let through = snapshot
            .query_row("SELECT coalesce(max(seq), 0) FROM audit", [], |row| {
                row.get(0)
            })
            .map_err(storage)?;
        snapshot.commit().map_err(storage)?;
        Ok(Self { conn, through })
    }

    /// Reads one bounded page in ascending sequence order.
    pub fn read(
        &self,
        page: PageRequest<OutboxSeq>,
    ) -> Result<Page<AuditEntry, OutboxSeq>, DbError> {
        effects::list_audit(&self.conn, page, AuditFilter::default(), self.through)
    }
}
