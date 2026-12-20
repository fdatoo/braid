use super::*;
use crate::{SqliteDb, migrations};
use braid_db::conformance::fixture_flag;
use braid_db::{Committed, Db, Mutation, OutboxSeq, PageLimit, PageRequest, Request};
use braid_db_mem::MemDb;
use braid_rt::Runtime;
use braid_types::{Actor, RequestId};
use futures_util::AsyncReadExt;
use rt_tokio::Executor;
use std::{io::Write, process::Command};
use tempfile::{NamedTempFile, TempDir};

mod mixed;
mod vfs;
use vfs::{Call, Fault, File, Point};

const WRITE_FLAGS: OpenFlags =
    OpenFlags::SQLITE_OPEN_READ_WRITE.union(OpenFlags::SQLITE_OPEN_NO_MUTEX);

#[derive(Clone, Copy, Debug)]
struct Operation {
    id: u8,
    group: usize,
    value: bool,
    reject: bool,
    last: bool,
}

impl Operation {
    fn name(self) -> String {
        format!("fault-flag-{}", self.id)
    }

    fn mutation(self) -> Mutation {
        Mutation {
            actor: Actor::Anonymous,
            request: Request {
                id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [self.id; 10])
                    .unwrap(),
            },
        }
    }

    fn write(self, tx: &Transaction<'_>) -> Result<Committed<u64>, DbError> {
        let value = crate::settings::set_feature_flag(
            tx,
            Timestamp::from_unix_micros(0),
            self.mutation(),
            fixture_flag(self.name()),
            None,
            self.value,
        )?;
        // Reject after all three writes to make savepoint rollback observable.
        if self.reject {
            return Err(DbError::Conflict);
        }
        Ok(value)
    }
}

// SplitMix64, used only to make the bounded workload and fault choices replayable.
fn draw(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut bits = *state;
    bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d049bb133111eb);
    bits ^ (bits >> 31)
}

fn workload(state: &mut u64) -> Vec<Operation> {
    let mut ops = Vec::new();
    for group in 0..5 {
        let size = 3 + draw(state) % 5;
        for i in 0..size {
            ops.push(Operation {
                id: ops.len().try_into().unwrap(),
                group,
                value: draw(state) & 1 == 0,
                // Every group has accepted siblings and a rolled-back middle.
                reject: i == 1 || (i > 2 && draw(state).is_multiple_of(5)),
                last: i + 1 == size,
            });
        }
    }
    ops
}

struct Fixture {
    main: Vec<u8>,
    other: [Vec<u8>; 2],
}

impl Fixture {
    fn new(executor: &Executor) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let rt = executor.handle();
        executor.block_on(async {
            // Startup migrations close and checkpoint the fresh database before
            // the fixture captures the main file as its durable starting image.
            migrations::prepare(
                &rt,
                dir.path(),
                BatchClock::default().now(),
                migrations::REGISTRY,
                |_| Ok(()),
            )
            .await
            .unwrap();
            let read = async |name: &str| {
                let mut bytes = Vec::new();
                rt.open_file(&dir.path().join("db").join(name))
                    .await
                    .unwrap()
                    .read_to_end(&mut bytes)
                    .await
                    .unwrap();
                bytes
            };
            Self {
                main: read("meta.db").await,
                other: [read("stream.db").await, read("search.db").await],
            }
        })
    }

    fn run_vfs(
        &self,
        checkpoint_pages: i32,
        target: Option<(usize, Fault)>,
        run: impl FnOnce(&mut Connection, &WalCheckpoint),
    ) -> vfs::Run {
        let dir = tempfile::tempdir().unwrap();
        let path = install(dir.path(), "meta.db", &self.main);
        vfs::record(self.main.clone(), target, || {
            let mut conn = vfs::open(&path, WRITE_FLAGS);
            conn.pragma_update(None, "synchronous", "FULL").unwrap();
            let checkpoint = WalCheckpoint::install(&mut conn, checkpoint_pages).unwrap();
            run(&mut conn, &checkpoint);
        })
    }

    fn restart(&self, executor: &Executor, disk: &vfs::Run, test: &str, env: &[(&str, String)]) {
        let data = tempfile::tempdir().unwrap();
        let directory = data.path().join("db");
        executor
            .block_on(executor.handle().create_dir_all(&directory))
            .unwrap();
        install(&directory, "meta.db", &disk.main);
        if !disk.wal.is_empty() {
            install(&directory, "meta.db-wal", &disk.wal);
        }
        for (name, bytes) in ["stream.db", "search.db"].into_iter().zip(&self.other) {
            install(&directory, name, bytes);
        }
        // No native SQLite connection has opened this copy. The child must
        // start with just the persisted database and WAL, without a SHM index.
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--ignored", "--nocapture"])
            .env("BRAID_CRASH_RESTART", data.path())
            .envs(env.iter().map(|(key, value)| (*key, value)))
            .output()
            .unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
            "{}\n{}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    fn run(
        &self,
        ops: &[Operation],
        checkpoint_pages: i32,
        target: Option<(usize, Fault)>,
    ) -> (vfs::Run, Vec<Result<Committed<u64>, DbError>>) {
        let mut observed = Vec::new();
        let disk = self.run_vfs(checkpoint_pages, target, |conn, checkpoint| {
            let (send, mut queue) = mpsc::channel(WRITE_QUEUE_CAPACITY);
            let clock = Arc::new(BatchClock::default());
            let replies: Vec<_> = ops
                .iter()
                .copied()
                .map(|op| {
                    let clock = Arc::clone(&clock);
                    enqueue(&send, move |tx| {
                        vfs::group(op.group);
                        let result = op.write(tx);
                        if op.last {
                            clock.0.fetch_add(MAX_BATCH_MICROS, Ordering::Relaxed);
                        }
                        result
                    })
                })
                .collect();
            let probe = target.map(|_| {
                let pending = enqueue(&send, |_| -> Result<(), DbError> {
                    panic!("writer executed a queued job after a fatal I/O error");
                });
                (send.clone(), pending)
            });
            drop(send);
            run_writes(conn, &mut queue, clock.as_ref(), checkpoint);
            if let Some((send, pending)) = probe {
                assert!(matches!(result(pending), Err(DbError::Storage(_))));
                assert!(matches!(
                    send.try_send(Box::new(|_| panic!("closed writer executed a job"))),
                    Err(mpsc::TrySendError::Closed(_))
                ));
            }
            observed.extend(replies.into_iter().map(result));
        });
        (disk, observed)
    }
}

fn install(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let mut file = NamedTempFile::new_in(dir).unwrap();
    file.write_all(bytes).unwrap();
    let path = dir.join(name);
    file.persist(&path).unwrap();
    path
}

fn recover(run: &vfs::Run) -> (TempDir, Connection) {
    // A new filename and native connection exclude the live WAL index and OS
    // cache, including any changes made while closing the old connection.
    let dir = tempfile::tempdir().unwrap();
    let path = install(dir.path(), "meta.db", &run.main);
    if !run.wal.is_empty() {
        install(dir.path(), "meta.db-wal", &run.wal);
    }
    let conn = open_connection(&path, WRITE_FLAGS).unwrap();
    let check: String = conn
        .pragma_query_value(None, "integrity_check", |row| row.get(0))
        .unwrap();
    assert_eq!(check, "ok");
    (dir, conn)
}

fn verify(
    fixture: &Fixture,
    executor: &Executor,
    ops: &[Operation],
    replies: &[Result<Committed<u64>, DbError>],
    disk: &vfs::Run,
    fault: Option<Point>,
) -> bool {
    let (_dir, mut conn) = recover(disk);
    let tx = conn.transaction().unwrap();
    let memory = MemDb::new(BatchClock::default());
    let page = || PageRequest {
        after: None,
        limit: PageLimit::new(100).unwrap(),
    };
    let unknown_present = executor.block_on(async {
        let crash_group = fault.map(|point| point.group);
        let mut unknown_present = None;
        for (op, reply) in ops.iter().zip(replies) {
            let state = crate::settings::feature_flag(&tx, &fixture_flag(op.name())).unwrap();
            let present = match (crash_group, reply) {
                (None, Err(DbError::Conflict)) if op.reject => false,
                (None, Ok(_)) | (Some(_), Ok(_)) if !op.reject => {
                    assert!(crash_group.is_none_or(|group| op.group < group), "{op:?}");
                    true
                }
                (Some(group), Err(DbError::Conflict)) if op.reject => {
                    assert!(op.group < group, "{op:?}");
                    false
                }
                (Some(group), Err(DbError::CommitUnknown(error))) => {
                    assert_eq!(op.group, group, "{op:?}");
                    let point = fault.unwrap();
                    let expected_code = match point.call {
                        Call::Write { .. } => rusqlite::ffi::SQLITE_IOERR_WRITE,
                        Call::Sync { .. } => rusqlite::ffi::SQLITE_IOERR_FSYNC,
                    };
                    let error = error.downcast_ref::<Arc<rusqlite::Error>>().unwrap();
                    assert_eq!(
                        error.sqlite_error().unwrap().extended_code.get(),
                        expected_code
                    );
                    if op.reject {
                        assert!(state.is_none(), "failed savepoint survived: {op:?}");
                        continue;
                    }
                    if let Some(previous) = unknown_present.replace(state.is_some()) {
                        assert_eq!(previous, state.is_some(), "partially recovered group");
                    }
                    state.is_some()
                }
                (Some(group), Err(DbError::Storage(_))) if op.group > group => false,
                (_, other) => panic!("unexpected reply to {op:?}: {other:?}"),
            };
            if present {
                let expected = memory
                    .set_feature_flag(op.mutation(), fixture_flag(op.name()), None, op.value)
                    .await
                    .unwrap();
                if let Ok(ack) = reply {
                    assert_eq!(*ack, expected, "{op:?}");
                }
            }
            assert_eq!(
                state,
                memory.feature_flag(fixture_flag(op.name())).await.unwrap(),
                "{op:?}"
            );
        }
        let outbox = crate::effects::read_outbox(&tx, page()).unwrap();
        assert_eq!(outbox, memory.read_outbox(page()).await.unwrap());
        assert_eq!(
            crate::effects::list_audit(&tx, page(), braid_db::AuditFilter::default(), i64::MAX)
                .unwrap(),
            memory.list_audit(page()).await.unwrap()
        );
        for (offset, event) in outbox.items.iter().enumerate() {
            assert_eq!(event.seq.get(), i64::try_from(offset).unwrap() + 1);
        }
        let ahead = PageRequest {
            after: OutboxSeq::new(outbox.items.len() as i64 + 1),
            ..page()
        };
        assert!(matches!(
            crate::effects::read_outbox(&tx, ahead),
            Err(DbError::InvalidCursor)
        ));
        unknown_present.unwrap_or(false)
    });
    tx.commit().unwrap();
    if fault.is_some() {
        let expected = executor.block_on(first_write(&memory));
        fixture.restart(
            executor,
            disk,
            "worker::tests::crash::restart_child",
            &[("BRAID_CRASH_NEXT_SEQ", expected.seq.get().to_string())],
        );
    }
    unknown_present
}

async fn first_write(db: &impl Db) -> Committed<u64> {
    let name = "restart-probe";
    let request = Request {
        id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [u8::MAX; 10]).unwrap(),
    };
    let mutation = Mutation {
        actor: Actor::Anonymous,
        request,
    };
    let acknowledged = db
        .set_feature_flag(mutation, fixture_flag(name), None, true)
        .await
        .unwrap();
    assert_eq!(
        db.feature_flag(fixture_flag(name)).await.unwrap(),
        Some(braid_db::Versioned {
            version: 1,
            value: true
        })
    );
    assert_eq!(acknowledged.value, 1);
    acknowledged
}

#[test]
#[ignore = "subprocess fixture for SQLite crash recovery"]
fn restart_child() {
    let Some(data) = std::env::var_os("BRAID_CRASH_RESTART") else {
        return;
    };
    let directory = PathBuf::from(data);
    let expected: i64 = std::env::var("BRAID_CRASH_NEXT_SEQ")
        .unwrap()
        .parse()
        .unwrap();
    let executor = Executor::new().unwrap();
    executor.block_on(async {
        let db = SqliteDb::open(&executor.handle(), &directory)
            .await
            .unwrap();
        assert_eq!(db.schema_version().await.unwrap(), 4);
        assert_eq!(first_write(&db).await.seq.get(), expected);
    });
}

fn choose(state: &mut u64, trace: &[Point], at: impl Fn(Point) -> bool) -> usize {
    let positions: Vec<_> = trace
        .iter()
        .enumerate()
        .filter_map(|(i, point)| (at(*point) && (1..4).contains(&point.group)).then_some(i))
        .collect();
    assert!(!positions.is_empty(), "{trace:?}");
    positions[(draw(state) % positions.len() as u64) as usize]
}

#[test]
fn sqlite_crash_recovery() {
    let seeds = seeds();
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    for seed in seeds {
        let mut state = seed;
        let ops = workload(&mut state);
        let (baseline, replies) = fixture.run(&ops, 1_000, None);
        verify(&fixture, &executor, &ops, &replies, &baseline, None);
        let wal_page = |p: Point| p.file == File::Wal && p.call == Call::Write { page: true };
        let wal_sync = |p: Point| p.file == File::Wal && p.call == Call::Sync { dirty_page: true };
        for (fault, site) in [
            (Fault::LoseUnsynced, wal_sync as fn(Point) -> bool),
            (Fault::TearPage, wal_page),
            (Fault::TearPage, wal_sync),
            (Fault::ErrorAfterSync, wal_sync),
            (Fault::WriteError, wal_page),
        ] {
            let point = choose(&mut state, &baseline.trace, site);
            let target = baseline.trace[point];
            eprintln!("BRAID_SEED={seed} VFS call {point}: {target:?} {fault:?}");
            let (disk, replies) = fixture.run(&ops, 1_000, Some((point, fault)));
            assert!(disk.hit);
            assert_eq!(disk.trace, baseline.trace[..=point]);
            let present = verify(&fixture, &executor, &ops, &replies, &disk, Some(target));
            match fault {
                Fault::ErrorAfterSync => assert!(present, "durable commit lost on failed reply"),
                Fault::LoseUnsynced | Fault::WriteError => {
                    assert!(!present, "unsynced commit survived")
                }
                Fault::TearPage => {}
            }
        }
    }
}

fn seeds() -> Vec<u64> {
    match std::env::var("BRAID_SEED") {
        Ok(seed) => vec![
            seed.parse()
                .expect("BRAID_SEED must be an unsigned integer"),
        ],
        Err(std::env::VarError::NotPresent) => vec![0, 1, 42],
        Err(error) => panic!("invalid BRAID_SEED: {error}"),
    }
}

#[test]
fn sqlite_failed_fsync_stops_the_writer_even_if_sqlite_can_still_write() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    let mut state = 0;
    let ops = workload(&mut state);
    let (baseline, _) = fixture.run(&ops, 1, None);
    for (call, fault) in [
        (Call::Sync { dirty_page: true }, Fault::LoseUnsynced),
        (Call::Write { page: true }, Fault::TearPage),
    ] {
        let point = choose(&mut state, &baseline.trace, |p| {
            p.file == File::Main && p.call == call
        });
        let target = baseline.trace[point];
        let (disk, replies) = fixture.run(&ops, 1, Some((point, fault)));
        assert!(disk.hit);
        // The checkpoint precedes the reply but follows the WAL commit. The VFS
        // only fails once, so a writer that continues would execute later jobs.
        assert_eq!(disk.trace, baseline.trace[..=point]);
        assert!(verify(
            &fixture,
            &executor,
            &ops,
            &replies,
            &disk,
            Some(target)
        ));
    }
}
