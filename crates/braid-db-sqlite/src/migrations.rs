//! Startup-only upgrades. Schema 1 is the first supported baseline with this
//! recovery protocol. While the marker exists, the snapshot is authoritative.

use crate::storage;
use braid_db::DbError;
use braid_rt::{Duration, File, Runtime, oneshot};
use braid_types::Timestamp;
use rusqlite::{
    Connection, OpenFlags, Transaction, TransactionBehavior,
    backup::{Backup, StepResult},
    config::DbConfig,
};
use std::{
    error::Error,
    fmt::{self, Write as _},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};

#[cfg(test)]
mod tests;

const FILES: [&str; 3] = ["main", "stream", "search"];
const SNAPSHOT_DIR: &str = ".upgrade";
const PENDING: &str = "pending";
// SQLite application ID for the supported meta.db lineage, not its version.
const SCHEMA_LINEAGE: i32 = 0x4252_4149; // BRAI

/// A migration listed in the startup upgrade plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedMigration {
    /// Version recorded once the migration commits.
    pub version: u32,
    /// Short description of the change.
    pub name: &'static str,
}

// Steps run in order against a transaction with stream and search attached.
// Check any data-dependent preconditions in `apply`, before changing data.
// Migration SQL must not manage transactions, journaling, or external files.
#[derive(Clone, Copy)]
pub(crate) struct Migration {
    version: u32,
    name: &'static str,
    apply: fn(&Transaction<'_>) -> Result<(), DbError>,
}

pub(crate) static REGISTRY: &[Migration] = &[
    Migration {
        version: 1,
        name: "initialize M0 schema",
        apply: |tx| {
            tx.execute_batch(include_str!("meta.sql"))
                .map_err(storage)?;
            tx.pragma_update(Some("main"), "application_id", SCHEMA_LINEAGE)
                .map_err(storage)
        },
    },
    Migration {
        version: 2,
        name: "record web session metadata",
        apply: |tx| {
            tx.execute_batch(include_str!("migrations/002_web_session_metadata.sql"))
                .map_err(storage)
        },
    },
    Migration {
        version: 3,
        name: "add passkey metadata",
        apply: |tx| {
            tx.execute_batch(include_str!("migrations/003_passkey_metadata.sql"))
                .map_err(storage)
        },
    },
    Migration {
        version: 4,
        name: "record password lockout outcomes",
        apply: |tx| {
            // Each old bucket required a committed failure, so its rank is no
            // larger than the previous outbox head. New buckets use new positions.
            tx.execute_batch(
                "ALTER TABLE password_throttles ADD COLUMN audit_id INTEGER CHECK (audit_id > 0);
             WITH ranked AS (
                SELECT login, source, row_number() OVER (ORDER BY login, source) AS id
                FROM password_throttles
             )
             UPDATE password_throttles AS bucket
             SET audit_id = ranked.id FROM ranked
             WHERE bucket.login = ranked.login AND bucket.source = ranked.source;
             ALTER TABLE audit ADD COLUMN locked_out INTEGER NOT NULL DEFAULT 0
                CHECK (locked_out IN (0, 1) AND locked_out <= denied);",
            )
            .map_err(storage)
        },
    },
];

/// Lists the migrations startup would apply, without creating or changing files.
///
/// Stop the instance first. An interrupted upgrade is planned against the
/// verified snapshot that startup would restore, not a partial live schema.
pub async fn plan(rt: &impl Runtime, data_dir: &Path) -> Result<Vec<PlannedMigration>, DbError> {
    let directory = data_dir.join("db");
    let (_, version) = inspect(rt, &directory, REGISTRY).await?;
    Ok(plan_from(version))
}

pub(crate) async fn require_current(rt: &impl Runtime, directory: &Path) -> Result<(), DbError> {
    let (interrupted, version) = inspect(rt, directory, REGISTRY).await?;
    if interrupted || version != head(REGISTRY) {
        return Err(problem("database is not ready; start braid serve first"));
    }
    for schema in ["stream", "search"] {
        if !exists(rt, &db_path(directory, schema)).await? {
            return Err(problem(format!("existing database is missing {schema}.db")));
        }
    }
    Ok(())
}

/// Plans the migrations for an instance whose data directory does not exist.
/// Does not inspect or create any paths.
pub fn plan_new_instance() -> Vec<PlannedMigration> {
    plan_from(0)
}

fn plan_from(version: u32) -> Vec<PlannedMigration> {
    REGISTRY[version as usize..]
        .iter()
        .map(|step| PlannedMigration {
            version: step.version,
            name: step.name,
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FsEdge<'a> {
    DirectoryCreated(&'a Path),
    DirectorySynced(&'a Path),
    FileCreated(&'a Path),
    FileSynced(&'a Path),
    Removed(&'a Path),
    Renamed { from: &'a Path, to: &'a Path },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage<'a> {
    Filesystem(FsEdge<'a>),
    BackupVerified(&'a Path),
    SnapshotCopied(&'static str),
    SnapshotReady,
    DatabasesOpened,
    Applied(u32),
    Committed(u32),
    Verified,
    Restored(&'static str),
    Finished,
}

type Observer<'a> = dyn Fn(Stage<'_>) -> Result<(), DbError> + Send + Sync + 'a;

// Report after each completed filesystem operation. An observer may terminate
// the process here even when the operation's effect is not yet durable.
struct UpgradeFiles<'a, R> {
    rt: &'a R,
    observe: &'a Observer<'a>,
}

impl<R: Runtime> UpgradeFiles<'_, R> {
    fn event(&self, stage: Stage<'_>) -> Result<(), DbError> {
        (self.observe)(stage)
    }

    async fn create_dir(&self, path: &Path) -> Result<(), DbError> {
        self.rt.create_dir_all(path).await.map_err(storage)?;
        self.event(Stage::Filesystem(FsEdge::DirectoryCreated(path)))
    }

    async fn sync_dir(&self, path: &Path) -> Result<(), DbError> {
        self.rt.sync_dir(path).await.map_err(storage)?;
        self.event(Stage::Filesystem(FsEdge::DirectorySynced(path)))
    }

    async fn create_file(&self, path: &Path) -> Result<R::File, DbError> {
        let file = self.rt.create_file(path).await.map_err(storage)?;
        self.event(Stage::Filesystem(FsEdge::FileCreated(path)))?;
        Ok(file)
    }

    async fn sync_file(&self, path: &Path, mut file: R::File) -> Result<(), DbError> {
        file.sync_all().await.map_err(storage)?;
        self.event(Stage::Filesystem(FsEdge::FileSynced(path)))
    }

    async fn remove(&self, path: &Path) -> Result<bool, DbError> {
        match self.rt.remove_file(path).await {
            Ok(()) => {
                self.event(Stage::Filesystem(FsEdge::Removed(path)))?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(storage(error)),
        }
    }

    async fn remove_sidecars(&self, path: &Path) -> Result<(), DbError> {
        for suffix in ["-wal", "-shm", "-journal"] {
            self.remove(&sidecar(path, suffix)).await?;
        }
        Ok(())
    }

    async fn rename(&self, from: &Path, to: &Path) -> Result<(), DbError> {
        self.rt.rename(from, to).await.map_err(storage)?;
        self.event(Stage::Filesystem(FsEdge::Renamed { from, to }))
    }
}

pub(crate) async fn prepare(
    rt: &impl Runtime,
    data_dir: &Path,
    now: Timestamp,
    registry: &'static [Migration],
    observe: impl Fn(Stage<'_>) -> Result<(), DbError> + Send + Sync + 'static,
) -> Result<(), DbError> {
    let directory = data_dir.join("db");
    let snapshot = directory.join(SNAPSHOT_DIR);
    let marker = snapshot.join(PENDING);
    let (interrupted, version) = inspect(rt, &directory, registry).await?;
    let event = Arc::new(observe);
    let fs = UpgradeFiles {
        rt,
        observe: event.as_ref(),
    };

    if interrupted {
        restore(&fs, &directory, &snapshot).await?;
        finish(&fs, &snapshot, &marker).await?;
    }
    if version == head(registry) {
        if exists(rt, &db_path(&snapshot, "main")).await? {
            // An interrupted snapshot can fill the disk without ever arming
            // recovery. Reclaim its space before handing the DB to workers.
            reclaim_snapshot(&fs, &snapshot).await;
        }
        return Ok(());
    }

    let staged = async {
        fs.create_dir(&snapshot).await?;
        fs.sync_dir(&directory).await?;
        fs.sync_dir(data_dir).await?;
        for schema in FILES {
            let from = db_path(&directory, schema);
            let from = if version == 0 && !exists(rt, &from).await? {
                // A first boot snapshots absent files as empty databases, so
                // a crash during initial WAL setup has a recovery source.
                None
            } else {
                Some(from)
            };
            verified_copy(&fs, from, db_path(&snapshot, schema)).await?;
            event(Stage::SnapshotCopied(schema))?;
        }
        // Persist all three file names before making the marker visible.
        fs.sync_dir(&snapshot).await
    }
    .await;
    if let Err(error) = staged {
        reclaim_snapshot(&fs, &snapshot).await;
        return Err(error);
    }
    mark_pending(&fs, &snapshot, &marker).await?;

    let result = async {
        event(Stage::SnapshotReady)?;
        let path = directory.clone();
        let observer = Arc::clone(&event);
        on_thread(move || apply(&path, now, registry, version, observer.as_ref())).await?;
        fs.sync_dir(&directory).await?;
        finish(&fs, &snapshot, &marker).await
    }
    .await;

    if let Err(cause) = result {
        let rollback = async {
            // A failed directory sync after marker removal leaves publication
            // uncertain. Re-arm recovery before touching any live file.
            if !exists(rt, &marker).await? {
                mark_pending(&fs, &snapshot, &marker).await?;
            }
            restore(&fs, &directory, &snapshot).await?;
            finish(&fs, &snapshot, &marker).await
        }
        .await;
        return Err(storage(UpgradeFailure {
            cause,
            rollback: rollback.err(),
        }));
    }
    event(Stage::Finished)
}

async fn inspect(
    rt: &impl Runtime,
    directory: &Path,
    registry: &[Migration],
) -> Result<(bool, u32), DbError> {
    let latest = head(registry);
    if !(1..)
        .zip(registry)
        .all(|(expected, step)| expected == step.version)
    {
        return Err(problem(
            "migration registry must be contiguous from version 1",
        ));
    }
    let snapshot = directory.join(SNAPSHOT_DIR);
    let interrupted = exists(rt, &snapshot.join(PENDING)).await?;
    let path = db_path(if interrupted { &snapshot } else { directory }, "main");
    if !exists(rt, &path).await? {
        if interrupted {
            return Err(problem(
                "interrupted upgrade is missing its meta.db snapshot",
            ));
        }
        return Ok((false, 0));
    }
    let mut mode = probe_mode(rt, &path).await?;
    let (version, supported_lineage) = loop {
        let probe_path = path.clone();
        let result = on_thread(move || {
            let conn = probe(&probe_path, mode)?;
            let version = schema_version(&conn)?;
            let supported_lineage = version == 0
                || version > latest
                || conn
                    .pragma_query_value(Some("main"), "application_id", |row| row.get::<_, i32>(0))
                    .map_err(storage)?
                    == SCHEMA_LINEAGE;
            Ok((version, supported_lineage))
        })
        .await;
        match result {
            Ok(state) => break state,
            Err(error) => {
                // A dropped handle may still be closing its workers. Retry
                // if its final SQLite close removed the sidecars we probed.
                let now = probe_mode(rt, &path).await?;
                if now >= mode {
                    return Err(context(format!("inspect {}", path.display()), error));
                }
                mode = now;
            }
        }
    };
    if version > latest {
        return Err(problem(format!(
            "meta.db schema version {version} is newer than this binary supports ({latest})"
        )));
    }
    if !supported_lineage {
        return Err(problem(format!(
            "meta.db schema version {version} has no supported Braid schema lineage; \
             pre-migration development databases are unsupported, use a fresh data directory"
        )));
    }
    Ok((interrupted, version))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ProbeMode {
    Checkpointed,
    WalWithoutIndex,
    Wal,
}

async fn probe_mode(rt: &impl Runtime, path: &Path) -> Result<ProbeMode, DbError> {
    if exists(rt, &sidecar(path, "-journal")).await? {
        return Err(problem(
            "unexpected rollback journal while inspecting meta.db",
        ));
    }
    Ok(if !exists(rt, &sidecar(path, "-wal")).await? {
        ProbeMode::Checkpointed
    } else if exists(rt, &sidecar(path, "-shm")).await? {
        ProbeMode::Wal
    } else {
        ProbeMode::WalWithoutIndex
    })
}

fn probe(path: &Path, mode: ProbeMode) -> Result<Connection, DbError> {
    let (flags, parameters) = match mode {
        ProbeMode::Checkpointed => (OpenFlags::SQLITE_OPEN_READ_ONLY, "immutable=1"),
        ProbeMode::Wal => (OpenFlags::SQLITE_OPEN_READ_ONLY, "readonly_shm=1"),
        ProbeMode::WalWithoutIndex => (OpenFlags::SQLITE_OPEN_READ_WRITE, "readonly_shm=1"),
    };
    let conn = connect(&uri(path, parameters)?, flags)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(storage)?;
    conn.pragma_update(None, "query_only", true)
        .map_err(storage)?;
    // SQLite requires an existing index for a read-only WAL connection.
    // Exclusive locking builds that index in memory instead of on disk.
    if mode == ProbeMode::WalWithoutIndex {
        conn.pragma_update(None, "locking_mode", "EXCLUSIVE")
            .map_err(storage)?;
    }
    Ok(conn)
}

pub(crate) fn head(registry: &[Migration]) -> u32 {
    registry.last().map_or(0, |step| step.version)
}

pub(crate) fn require_audit_schema(conn: &Connection) -> Result<(), DbError> {
    let version = schema_version(conn)?;
    if !(1..=head(REGISTRY)).contains(&version) {
        return Err(problem(format!(
            "unsupported meta.db schema version {version}"
        )));
    }
    if conn
        .pragma_query_value(Some("main"), "application_id", |row| row.get::<_, i32>(0))
        .map_err(storage)?
        != SCHEMA_LINEAGE
    {
        return Err(problem("meta.db has no supported Braid schema lineage"));
    }
    Ok(())
}

pub(crate) fn schema_version(conn: &Connection) -> Result<u32, DbError> {
    let tracked: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema
             WHERE type = 'table' AND name = 'schema_migrations')",
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if !tracked {
        require_empty(conn, "main")?;
        return Ok(0);
    }
    let (first, last, count) = conn
        .query_row(
            "SELECT coalesce(min(version), 0), coalesce(max(version), 0), count(*)
             FROM main.schema_migrations",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .map_err(storage)?;
    if first != 1 || last != count {
        return Err(problem(
            "meta.db migration history is not contiguous from version 1",
        ));
    }
    u32::try_from(last)
        .map_err(|_| problem("meta.db schema version is newer than this binary supports"))
}

fn require_empty(conn: &Connection, schema: &str) -> Result<(), DbError> {
    let populated = conn
        .query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {schema}.sqlite_schema)"),
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(storage)?;
    if populated {
        return Err(problem(format!("unversioned {schema} schema is not empty")));
    }
    Ok(())
}

fn apply(
    directory: &Path,
    now: Timestamp,
    registry: &[Migration],
    version: u32,
    event: &Observer<'_>,
) -> Result<(), DbError> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
    if version == 0 {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let mut conn = connect(&uri(&db_path(directory, "main"), "")?, flags)?;
    for schema in ["stream", "search"] {
        let path = db_path(directory, schema);
        let mode = if version == 0 { "mode=rwc" } else { "mode=rw" };
        conn.execute(
            &format!("ATTACH DATABASE ?1 AS {schema}"),
            [uri(&path, mode)?],
        )
        .map_err(|e| context(format!("open {}", path.display()), storage(e)))?;
        if version == 0 {
            require_empty(&conn, schema)?;
        }
    }
    for schema in FILES {
        let mode: String = conn
            .query_row(&format!("PRAGMA {schema}.journal_mode = WAL"), [], |row| {
                row.get(0)
            })
            .map_err(storage)?;
        if mode != "wal" {
            return Err(problem(format!("could not enable WAL for {schema}")));
        }
        conn.pragma_update(Some(schema), "synchronous", "FULL")
            .map_err(storage)?;
    }
    event(Stage::DatabasesOpened)?;
    for step in &registry[version as usize..] {
        let result = (|| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            if schema_version(&tx)? != step.version - 1 {
                return Err(problem("migration predecessor does not match"));
            }
            (step.apply)(&tx)?;
            tx.execute(
                "INSERT INTO main.schema_migrations (version, applied_at) VALUES (?1, ?2)",
                (step.version, now.as_unix_micros()),
            )
            .map_err(storage)?;
            if schema_version(&tx)? != step.version {
                return Err(problem("migration did not record the expected version"));
            }
            event(Stage::Applied(step.version))?;
            tx.commit().map_err(storage)?;
            event(Stage::Committed(step.version))
        })();
        result.map_err(|error| {
            context(format!("migration {} ({})", step.version, step.name), error)
        })?;
    }
    for schema in FILES {
        check_integrity(&conn, schema)?;
    }
    conn.close().map_err(|(_, error)| storage(error))?;
    event(Stage::Verified)
}

fn connect(uri: &str, flags: OpenFlags) -> Result<Connection, DbError> {
    let conn = Connection::open_with_flags(
        uri,
        flags | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(storage)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(storage)?;
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(storage)?;
    conn.pragma_update(None, "trusted_schema", false)
        .map_err(storage)?;
    Ok(conn)
}

fn check_integrity(conn: &Connection, schema: &str) -> Result<(), DbError> {
    let result: String = conn
        .query_row(&format!("PRAGMA {schema}.integrity_check"), [], |row| {
            row.get(0)
        })
        .map_err(storage)?;
    if result != "ok" {
        return Err(problem(format!("{schema} integrity_check: {result}")));
    }
    Ok(())
}

async fn verified_copy(
    fs: &UpgradeFiles<'_, impl Runtime>,
    from: Option<PathBuf>,
    to: PathBuf,
) -> Result<(), DbError> {
    fs.remove_sidecars(&to).await?;
    fs.remove(&to).await?;
    // Create exclusively through the runtime before passing the file to SQLite.
    drop(fs.create_file(&to).await?);
    let target = to.clone();
    on_thread(move || {
        let source = match from {
            Some(path) => connect(&uri(&path, "")?, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
            None => Connection::open_in_memory().map_err(storage)?,
        };
        let mut destination = connect(&uri(&target, "")?, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        destination
            .pragma_update(None, "synchronous", "FULL")
            .map_err(storage)?;
        let backup = Backup::new(&source, &mut destination).map_err(storage)?;
        if backup.step(-1).map_err(storage)? != StepResult::Done {
            return Err(problem("SQLite backup did not complete"));
        }
        drop(backup);
        destination.close().map_err(|(_, error)| storage(error))?;
        // Reopen the copied file before trusting it as a recovery source.
        check_integrity(&probe(&target, ProbeMode::Checkpointed)?, "main")
    })
    .await
    .map_err(|error| context(format!("copy and verify {}", to.display()), error))?;
    fs.event(Stage::BackupVerified(&to))?;
    // The backup commit in FULL mode syncs nonempty databases. Also handle
    // an empty source, and explicitly sync the file before publication.
    fs.sync_file(&to, fs.rt.open_file(&to).await.map_err(storage)?)
        .await
}

async fn restore(
    fs: &UpgradeFiles<'_, impl Runtime>,
    directory: &Path,
    snapshot: &Path,
) -> Result<(), DbError> {
    for schema in FILES {
        let source = db_path(snapshot, schema);
        let staged = source.with_extension("restore");
        verified_copy(fs, Some(source), staged).await?;
    }
    for schema in FILES {
        let staged = db_path(snapshot, schema).with_extension("restore");
        let live = db_path(directory, schema);
        // No connection may be open here. A WAL belongs only to the file it
        // accompanied, never to the replacement. Keep the marker present
        // throughout so a crash here replays restoration from the snapshot.
        fs.remove_sidecars(&live).await?;
        fs.rename(&staged, &live).await?;
        fs.sync_dir(directory).await?;
        fs.event(Stage::Restored(schema))?;
    }
    fs.sync_dir(snapshot).await
}

async fn mark_pending(
    fs: &UpgradeFiles<'_, impl Runtime>,
    snapshot: &Path,
    marker: &Path,
) -> Result<(), DbError> {
    fs.sync_file(marker, fs.create_file(marker).await?).await?;
    fs.sync_dir(snapshot).await
}

async fn finish(
    fs: &UpgradeFiles<'_, impl Runtime>,
    snapshot: &Path,
    marker: &Path,
) -> Result<(), DbError> {
    if !fs.remove(marker).await? {
        return Err(problem("upgrade marker disappeared before publication"));
    }
    fs.sync_dir(snapshot).await?;
    reclaim_snapshot(fs, snapshot).await;
    Ok(())
}

async fn reclaim_snapshot(fs: &UpgradeFiles<'_, impl Runtime>, snapshot: &Path) {
    // The upgrade or restore is now durable. Failure to reclaim an obsolete
    // copy must not change the outcome; the next upgrade can reuse the paths.
    for schema in FILES.into_iter().rev() {
        let path = db_path(snapshot, schema);
        if fs.remove_sidecars(&path).await.is_err() || fs.remove(&path).await.is_err() {
            // Keep meta.db as evidence of the stale snapshot until all other
            // copies are removed.
            break;
        }
    }
}

async fn exists(rt: &impl Runtime, path: &Path) -> Result<bool, DbError> {
    match rt.file_len(path).await {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(storage(error)),
    }
}

fn db_path(directory: &Path, schema: &str) -> PathBuf {
    let name = if schema == "main" { "meta" } else { schema };
    directory.join(format!("{name}.db"))
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn uri(path: &Path, parameters: &str) -> Result<String, DbError> {
    let absolute = std::path::absolute(path).map_err(storage)?;
    let mut uri = String::from("file:");
    for &byte in absolute.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri.push('?');
    uri.push_str(parameters);
    Ok(uri)
}

async fn on_thread<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T, DbError> + Send + 'static,
) -> Result<T, DbError> {
    let (ready, result) = oneshot::channel();
    thread::Builder::new()
        .name("sqlite-migrations".into())
        .spawn(move || {
            let _ = ready.send(operation());
        })
        .map_err(storage)?;
    result.await.map_err(storage)?
}

fn problem(message: impl Into<String>) -> DbError {
    storage(io::Error::other(message.into()))
}

fn context(message: String, cause: DbError) -> DbError {
    storage(Context { message, cause })
}

#[derive(Debug)]
struct Context {
    message: String,
    cause: DbError,
}

impl fmt::Display for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl Error for Context {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.cause.source().unwrap_or(&self.cause))
    }
}

#[derive(Debug)]
struct UpgradeFailure {
    cause: DbError,
    rollback: Option<DbError>,
}

impl fmt::Display for UpgradeFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(error) = &self.rollback {
            write!(f, "upgrade failed and restoration did not complete")?;
            let mut cause: Option<&dyn Error> = Some(error);
            while let Some(error) = cause {
                write!(f, ": {error}")?;
                cause = error.source();
            }
            Ok(())
        } else {
            f.write_str("upgrade failed; previous schema restored")
        }
    }
}

impl Error for UpgradeFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.cause.source().unwrap_or(&self.cause))
    }
}
