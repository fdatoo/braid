use super::*;
use crate::migrations;
use braid_db::{Committed, Db, Mutation, OutboxSeq, PageLimit, PageRequest, Request};
use braid_db_mem::MemDb;
use braid_rt::Runtime;
use braid_types::{Actor, RequestId};
use futures_util::AsyncReadExt;
use rt_tokio::Executor;
use std::io::Write;
use tempfile::{NamedTempFile, TempDir};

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
            self.name(),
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
}

impl Fixture {
    fn new(executor: &Executor) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let rt = executor.handle();
        executor.block_on(async {
            // Migration 1 closes and checkpoints the fresh database before
            // the fixture captures the main file as its durable starting image.
            migrations::prepare(
                &rt,
                dir.path(),
                BatchClock::default().now(),
                &migrations::REGISTRY[..1],
                |_| Ok(()),
            )
            .await
            .unwrap();
            let mut main = Vec::new();
            rt.open_file(&dir.path().join("db/meta.db"))
                .await
                .unwrap()
                .read_to_end(&mut main)
                .await
                .unwrap();
            Self { main }
        })
    }

    fn run(
        &self,
        ops: &[Operation],
        checkpoint_pages: i32,
        target: Option<(usize, Fault)>,
    ) -> (vfs::Run, Vec<Result<Committed<u64>, DbError>>) {
        let dir = tempfile::tempdir().unwrap();
        let path = install(&dir, "meta.db", &self.main);
        let mut observed = Vec::new();
        let disk = vfs::record(self.main.clone(), target, || {
            let mut conn = vfs::open(&path, WRITE_FLAGS);
            conn.pragma_update(None, "synchronous", "FULL").unwrap();
            let checkpoint = WalCheckpoint::install(&mut conn, checkpoint_pages).unwrap();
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
            run_writes(&mut conn, &mut queue, clock.as_ref(), &checkpoint);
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

fn install(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let mut file = NamedTempFile::new_in(dir.path()).unwrap();
    file.write_all(bytes).unwrap();
    let path = dir.path().join(name);
    file.persist(&path).unwrap();
    path
}

fn recover(run: &vfs::Run) -> (TempDir, Connection) {
    // A new filename and native connection exclude the live WAL index and OS
    // cache, including any changes made while closing the old connection.
    let dir = tempfile::tempdir().unwrap();
    let path = install(&dir, "meta.db", &run.main);
    if !run.wal.is_empty() {
        install(&dir, "meta.db-wal", &run.wal);
    }
    let conn = open_connection(&path, WRITE_FLAGS).unwrap();
    let check: String = conn
        .pragma_query_value(None, "integrity_check", |row| row.get(0))
        .unwrap();
    assert_eq!(check, "ok");
    (dir, conn)
}

fn verify(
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
            let state = crate::settings::feature_flag(&tx, &op.name()).unwrap();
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
                    .set_feature_flag(op.mutation(), &op.name(), None, op.value)
                    .await
                    .unwrap();
                if let Ok(ack) = reply {
                    assert_eq!(*ack, expected, "{op:?}");
                }
            }
            assert_eq!(
                state,
                memory.feature_flag(&op.name()).await.unwrap(),
                "{op:?}"
            );
        }
        let outbox = crate::effects::read_outbox(&tx, page()).unwrap();
        assert_eq!(outbox, memory.read_outbox(page()).await.unwrap());
        assert_eq!(
            crate::effects::list_audit(&tx, page()).unwrap(),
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
        let resumed = Operation {
            id: u8::MAX,
            group: 0,
            value: true,
            reject: false,
            last: true,
        };
        let ack = crate::worker::write_transaction(&mut conn, |tx| resumed.write(tx)).unwrap();
        let expected = executor
            .block_on(memory.set_feature_flag(resumed.mutation(), &resumed.name(), None, true))
            .unwrap();
        assert_eq!(ack, expected, "first write after recovery");
    }
    unknown_present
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
    let seeds = match std::env::var("BRAID_SEED") {
        Ok(seed) => vec![
            seed.parse()
                .expect("BRAID_SEED must be an unsigned integer"),
        ],
        Err(std::env::VarError::NotPresent) => vec![0, 1, 42],
        Err(error) => panic!("invalid BRAID_SEED: {error}"),
    };
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    for seed in seeds {
        let mut state = seed;
        let ops = workload(&mut state);
        let (baseline, replies) = fixture.run(&ops, 1_000, None);
        verify(&executor, &ops, &replies, &baseline, None);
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
            let present = verify(&executor, &ops, &replies, &disk, Some(target));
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
        assert!(verify(&executor, &ops, &replies, &disk, Some(target)));
    }
}
