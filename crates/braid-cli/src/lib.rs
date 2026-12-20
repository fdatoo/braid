//! Implements Braid's client and local operator commands.

use braid_api::AuditEntryView;
use braid_db::{PageLimit, PageRequest};
use braid_db_sqlite::AuditReader;
use std::{error::Error, io::Write, path::Path};

/// Prints committed audit records as JSON Lines, in sequence order.
///
/// This local command reads existing metadata under `data_dir`. Filesystem
/// access to the instance is its authority; it uses no server credentials.
pub fn admin_audit(data_dir: &Path, mut output: impl Write) -> Result<(), Box<dyn Error>> {
    let reader = AuditReader::open(data_dir)?;
    let limit = PageLimit::new(PageLimit::MAX).expect("maximum is a valid page size");
    let mut after = None;
    loop {
        let page = reader.read(PageRequest { after, limit })?;
        for entry in page.items {
            serde_json::to_writer(&mut output, &AuditEntryView::from(entry))?;
            output.write_all(b"\n")?;
        }
        after = page.next;
        if after.is_none() {
            output.flush()?;
            return Ok(());
        }
    }
}
