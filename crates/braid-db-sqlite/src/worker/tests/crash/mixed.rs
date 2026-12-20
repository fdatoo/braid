use super::*;
use braid_db::conformance::durability;
use std::{
    future::Future,
    task::{Context, Poll, Waker},
};

#[derive(Clone, Copy)]
struct WorkloadClock;

impl Clock for WorkloadClock {
    fn now(&self) -> Timestamp {
        durability::timestamp()
    }

    fn monotonic_micros(&self) -> u64 {
        0
    }
}

fn run(
    fixture: &Fixture,
    executor: &Executor,
    producer: &mut SqliteDb,
    groups: &[Vec<durability::Write>],
    target: Option<(usize, Fault)>,
) -> (vfs::Run, Vec<Result<OutboxSeq, DbError>>) {
    // Stage real Db requests without letting the producer's native writer run
    // them. The VFS writer consumes the same jobs in deterministic groups.
    let (submit, mut staged) = mpsc::channel(WRITE_QUEUE_CAPACITY);
    let native = std::mem::replace(&mut producer.meta.writer, submit);
    let clock = Arc::new(BatchClock::default());
    let (send, mut queued) = mpsc::channel::<WriteJob>(WRITE_QUEUE_CAPACITY);
    let mut replies = Vec::new();
    for (group, writes) in groups.iter().enumerate() {
        for (index, write) in writes.iter().copied().enumerate() {
            let mut reply = Box::pin(write.run(producer));
            assert!(matches!(
                reply.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Pending
            ));
            let job = staged
                .try_recv()
                .expect("one SQLite write job per Db operation");
            let last = index + 1 == writes.len();
            let clock = Arc::clone(&clock);
            assert!(
                send.try_send(Box::new(move |batch| {
                    if batch.is_ok() {
                        vfs::group(group);
                    }
                    job(batch);
                    if last {
                        clock.0.fetch_add(MAX_BATCH_MICROS, Ordering::Relaxed);
                    }
                }))
                .is_ok()
            );
            replies.push(reply);
        }
    }
    assert!(matches!(staged.try_recv(), Err(mpsc::TryRecvError::Empty)));
    drop(send);
    let disk = fixture.run_vfs(WAL_CHECKPOINT_PAGES, target, |conn, checkpoint| {
        run_writes(conn, &mut queued, clock.as_ref(), checkpoint);
    });
    let observed = executor.block_on(async {
        let mut results = Vec::new();
        for reply in replies {
            results.push(reply.await);
        }
        results
    });
    producer.meta.writer = native;
    (disk, observed)
}

async fn replay(model: &impl Db, groups: &[Vec<durability::Write>]) -> Vec<OutboxSeq> {
    let mut positions = Vec::new();
    for write in groups.iter().flatten() {
        positions.push(write.run(model).await.unwrap());
    }
    positions
}

#[test]
fn sqlite_crash_recovers_generated_identity_groups() {
    let executor = Executor::new().unwrap();
    let fixture = Fixture::new(&executor);
    let dir = tempfile::tempdir().unwrap();
    let rt = executor.handle();
    let mut producer = executor
        .block_on(SqliteDb::open_with_clock(&rt, dir.path(), WorkloadClock))
        .unwrap();
    for seed in seeds() {
        let groups = durability::groups(seed);
        let expected = executor.block_on(replay(&MemDb::new(WorkloadClock), &groups));
        let (baseline, replies) = run(&fixture, &executor, &mut producer, &groups, None);
        assert_eq!(
            replies.into_iter().collect::<Result<Vec<_>, _>>().unwrap(),
            expected
        );
        let mut draw_state = seed;
        for (fault, survives) in [
            (Fault::LoseUnsynced, "absent"),
            (Fault::ErrorAfterSync, "present"),
            (Fault::TearPage, "either"),
        ] {
            let wal_commit =
                |p: Point| p.file == File::Wal && p.call == Call::Sync { dirty_page: true };
            let point = if matches!(fault, Fault::TearPage) {
                // Cut the first-admin transaction as well as member writes.
                baseline
                    .trace
                    .iter()
                    .position(|p| p.group == 0 && wal_commit(*p))
                    .unwrap()
            } else {
                choose(&mut draw_state, &baseline.trace, wal_commit)
            };
            let target = baseline.trace[point];
            eprintln!("BRAID_SEED={seed} identity VFS call {point}: {target:?} {fault:?}");
            let (disk, replies) = run(
                &fixture,
                &executor,
                &mut producer,
                &groups,
                Some((point, fault)),
            );
            assert!(disk.hit);
            assert_eq!(disk.trace, baseline.trace[..=point]);
            for ((group, reply), expected) in groups
                .iter()
                .enumerate()
                .flat_map(|(i, group)| std::iter::repeat_n(i, group.len()))
                .zip(replies)
                .zip(&expected)
            {
                match group.cmp(&target.group) {
                    std::cmp::Ordering::Less => assert_eq!(reply.unwrap(), *expected),
                    std::cmp::Ordering::Equal => {
                        let Err(DbError::CommitUnknown(error)) = reply else {
                            panic!("expected an indeterminate identity write, got {reply:?}");
                        };
                        let error = error.downcast_ref::<Arc<rusqlite::Error>>().unwrap();
                        assert_eq!(
                            error.sqlite_error().unwrap().extended_code.get(),
                            rusqlite::ffi::SQLITE_IOERR_FSYNC
                        );
                    }
                    std::cmp::Ordering::Greater => {
                        assert!(matches!(reply, Err(DbError::Storage(_))))
                    }
                }
            }
            fixture.restart(
                &executor,
                &disk,
                "worker::tests::crash::mixed::restart_identity_child",
                &[
                    ("BRAID_CRASH_SEED", seed.to_string()),
                    ("BRAID_CRASH_GROUP", target.group.to_string()),
                    ("BRAID_CRASH_SURVIVES", survives.to_owned()),
                ],
            );
        }
    }
}

#[test]
#[ignore = "subprocess fixture for SQLite identity crash recovery"]
fn restart_identity_child() {
    let Some(data) = std::env::var_os("BRAID_CRASH_RESTART") else {
        return;
    };
    let env_number = |name| std::env::var(name).unwrap().parse::<u64>().unwrap();
    let groups = durability::groups(env_number("BRAID_CRASH_SEED"));
    let fault_group = env_number("BRAID_CRASH_GROUP") as usize;
    let executor = Executor::new().unwrap();
    executor.block_on(async {
        let db = SqliteDb::open_with_clock(&executor.handle(), &PathBuf::from(data), WorkloadClock)
            .await
            .unwrap();
        assert_eq!(db.schema_version().await.unwrap(), 4);
        let integrity: String = db
            .read(|tx| {
                tx.pragma_query_value(None, "integrity_check", |row| row.get(0))
                    .map_err(storage)
            })
            .await
            .unwrap();
        assert_eq!(integrity, "ok");
        let marker = durability::flag_name(fault_group as u8);
        let survived = db
            .feature_flag(fixture_flag(&marker))
            .await
            .unwrap()
            .is_some();
        match std::env::var("BRAID_CRASH_SURVIVES").unwrap().as_str() {
            "absent" => assert!(!survived, "unsynced identity group survived"),
            "present" => assert!(survived, "durable identity group lost"),
            "either" => {}
            mode => panic!("unexpected survival mode {mode}"),
        }
        // Pick exactly one prefix from the marker, then compare independent
        // state for every operation. Using one prefix rejects partial groups.
        let model = MemDb::new(WorkloadClock);
        replay(&model, &groups[..fault_group + usize::from(survived)]).await;
        durability::assert_state(&db, &model).await;
        assert_eq!(first_write(&db).await, first_write(&model).await);
        durability::assert_invites(&db, &model).await;
    });
}
