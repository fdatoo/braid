//! The production subscriber on virtual time and transactional memory storage.

use braid_db::{Db, DbError, Mutation, OutboxEvent, OutboxSeq, PageLimit, Request, SubscriberId};
use braid_db_mem::MemDb;
use braid_outbox::{DeliveryError, Wake};
use braid_rt::{Clock, Duration, Runtime};
use braid_sim::{Action, Check, Fault, Process, Scenario, run};
use braid_types::{Actor, RequestId, Timestamp};
use rt_sim::{Simulation, Step};
use std::{
    convert::Infallible,
    future::{Ready, ready},
    sync::{Arc, Mutex},
};

#[test]
fn subscribers_wake_after_commit_and_poll_without_a_signal() {
    for seed in seeds() {
        let mut sim = Simulation::new(seed);
        let rt = sim.runtime();
        let db = MemDb::new(rt.clone());
        let wake = Wake::default();
        let mut observed = Vec::new();
        for name in ["one", "two"] {
            let mut sub = wake.subscribe(subscriber(name), limit());
            let events = Arc::new(Mutex::new(Vec::new()));
            observed.push(Arc::clone(&events));
            let (rt, db) = (rt.clone(), db.clone());
            rt.clone().spawn_detached(async move {
                let stopped = rt
                    .timeout(
                        Duration::from_millis(150),
                        sub.run(&db, &rt, Duration::from_millis(100), |event| {
                            events
                                .lock()
                                .unwrap()
                                .push((event.seq.get(), rt.monotonic_micros()));
                            ready(Ok::<_, Infallible>(()))
                        }),
                    )
                    .await;
                assert!(stopped.is_err(), "subscriber exited early");
                assert_eq!(
                    db.subscriber_cursor(&subscriber(name)).await.unwrap(),
                    OutboxSeq::new(3)
                );
            });
        }
        rt.clone().spawn_detached(async move {
            rt.sleep(Duration::from_millis(5)).await;
            db.fail_next_transaction().unwrap();
            assert!(matches!(
                wake.after_commit(db.append_outbox(mutation())).await,
                Err(DbError::Storage(_))
            ));
            rt.sleep(Duration::from_millis(5)).await;
            // Overflow one wake slot before either consumer can run.
            for _ in 0..2 {
                wake.after_commit(db.append_outbox(mutation()))
                    .await
                    .unwrap();
            }
            rt.sleep(Duration::from_millis(10)).await;
            db.append_outbox(mutation()).await.unwrap();
            // A live sender remains, but this commit's wake is lost.
            rt.sleep(Duration::from_millis(140)).await;
            drop(wake);
        });
        finish(&mut sim);
        for events in observed {
            assert_eq!(
                *events.lock().unwrap(),
                [(1, 10_000), (2, 10_000), (3, 110_000)],
                "seed {seed}"
            );
        }
    }
}

#[test]
fn failed_handler_or_checkpoint_never_acknowledges_a_partial_batch() {
    let mut sim = Simulation::new(1);
    let rt = sim.runtime();
    let db = MemDb::new(rt.clone());
    rt.clone().spawn_detached(async move {
        let id = subscriber("retry");
        let wake = Wake::default();
        let mut sub = wake.subscribe(id.clone(), limit());
        for _ in 0..3 {
            db.append_outbox(mutation()).await.unwrap();
        }
        let mut handled = Vec::new();
        let result = sub
            .deliver_batch(&db, |event| {
                handled.push(event.seq.get());
                ready(if event.seq.get() == 2 {
                    Err("retry")
                } else {
                    Ok(())
                })
            })
            .await;
        assert!(
            matches!(result, Err(DeliveryError::Handler { seq, source: "retry" }) if seq.get() == 2)
        );
        assert_eq!(handled, [1, 2]);
        assert_eq!(db.subscriber_cursor(&id).await.unwrap(), None);
        db.fail_next_transaction().unwrap();
        let result = sub
            .deliver_batch(&db, |event| record(&mut handled, event))
            .await;
        assert!(matches!(
            result,
            Err(DeliveryError::Database(DbError::Storage(_)))
        ));
        assert_eq!(handled, [1, 2, 1, 2]);
        assert_eq!(db.subscriber_cursor(&id).await.unwrap(), None);

        let db = db.crash_and_restart(rt).unwrap();
        let mut recovered = Wake::default().subscribe(id.clone(), limit());
        assert!(
            recovered
                .deliver_batch(&db, |event| record(&mut handled, event))
                .await
                .unwrap()
        );
        assert_eq!(db.subscriber_cursor(&id).await.unwrap(), OutboxSeq::new(2));
        assert!(
            recovered
                .deliver_batch(&db, |event| record(&mut handled, event))
                .await
                .unwrap()
        );
        assert_eq!(db.subscriber_cursor(&id).await.unwrap(), OutboxSeq::new(3));
        assert!(
            !recovered
                .deliver_batch(&db, |event| record(&mut handled, event))
                .await
                .unwrap()
        );
        assert_eq!(handled, [1, 2, 1, 2, 1, 2, 3]);
    });
    finish(&mut sim);
}

#[test]
fn expired_cursor_does_not_deliver_a_partial_replay() {
    let mut sim = Simulation::new(1);
    let rt = sim.runtime();
    let db = MemDb::new(rt.clone());
    rt.spawn_detached(async move {
        let active = subscriber("active");
        let joining = subscriber("joining");
        let mut sub = Wake::default().subscribe(joining.clone(), limit());
        for _ in 0..3 {
            db.append_outbox(mutation()).await.unwrap();
        }
        db.advance_subscriber_cursor(&active, None, OutboxSeq::new(3).unwrap())
            .await
            .unwrap();
        assert_eq!(
            db.prune_outbox(&[active], 1.try_into().unwrap(), limit())
                .await
                .unwrap(),
            OutboxSeq::new(2)
        );

        let mut handled = Vec::new();
        let result = sub
            .deliver_batch(&db, |event| record(&mut handled, event))
            .await;
        let Err(DeliveryError::Database(DbError::CursorExpired { resume_after })) = result else {
            panic!("expected an expired cursor, got {result:?}");
        };
        assert_eq!(resume_after.get(), 3);
        assert!(handled.is_empty());
        assert_eq!(db.subscriber_cursor(&joining).await.unwrap(), None);

        // A commit during a rebuild must still be delivered after checkpointing
        // the head reported before the rebuild.
        db.append_outbox(mutation()).await.unwrap();
        db.advance_subscriber_cursor(&joining, None, resume_after)
            .await
            .unwrap();
        assert!(
            sub.deliver_batch(&db, |event| record(&mut handled, event))
                .await
                .unwrap()
        );
        assert_eq!(handled, [4]);
        assert_eq!(
            db.subscriber_cursor(&joining).await.unwrap(),
            OutboxSeq::new(4)
        );
    });
    finish(&mut sim);
}

#[test]
fn crash_replays_commits_and_effects_without_a_checkpoint() {
    let actions = [
        Action::Operation(Op::Append),
        Action::Poll,
        Action::Fault(Fault::Restart),
        Action::Poll,
        Action::Operation(Op::SendWithoutCompleting),
        Action::Poll,
        Action::Fault(Fault::Restart),
        Action::Poll,
        Action::Operation(Op::Drain),
        Action::Poll,
        Action::Fault(Fault::Restart),
        Action::Poll,
        Action::Operation(Op::Drain),
    ];
    for seed in seeds() {
        let report = run(seed, &actions, || Delivery).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(
            report.delivered(),
            [OutboxSeq::new(1).unwrap(); 2],
            "seed {seed}"
        );
        assert!(report.dropped().is_empty(), "seed {seed}");
    }
}

struct Delivery;

#[derive(Clone, Copy, Debug)]
enum Op {
    Append,
    SendWithoutCompleting,
    Drain,
}

impl Scenario for Delivery {
    type Operation = Op;

    fn submit(&mut self, process: &Process, op: &Op) -> Check {
        let op = *op;
        let process = process.clone();
        process.runtime.clone().spawn_detached(async move {
            let wake = Wake::default();
            let mut sub = wake.subscribe(subscriber("delivery"), limit());
            match op {
                Op::Append => {
                    wake.after_commit(process.db.append_outbox(mutation()))
                        .await
                        .unwrap();
                }
                Op::SendWithoutCompleting => {
                    sub.deliver_batch(&process.db, |event| {
                        process.send_event(event);
                        std::future::pending::<Result<(), Infallible>>()
                    })
                    .await
                    .unwrap();
                }
                Op::Drain => {
                    sub.deliver_batch(&process.db, |event| {
                        process.send_event(event);
                        ready(Ok::<_, Infallible>(()))
                    })
                    .await
                    .unwrap();
                }
            }
        });
        Ok(())
    }
}

fn subscriber(name: &str) -> SubscriberId {
    SubscriberId::new(name).unwrap()
}

fn seeds() -> Vec<u64> {
    match std::env::var("BRAID_SEED") {
        Ok(seed) => vec![seed.parse().expect("BRAID_SEED must be a u64")],
        Err(std::env::VarError::NotPresent) => vec![0, 1, 42, u64::MAX],
        Err(error) => panic!("invalid BRAID_SEED: {error}"),
    }
}

fn mutation() -> Mutation {
    Mutation {
        actor: Actor::Anonymous,
        request: Request {
            id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [0; 10]).unwrap(),
        },
    }
}

fn limit() -> PageLimit {
    PageLimit::new(2).unwrap()
}

fn finish(sim: &mut Simulation) {
    let outcome = (0..100)
        .map(|_| sim.step())
        .find(|step| matches!(step, Step::Complete | Step::Stalled));
    assert_eq!(outcome, Some(Step::Complete));
}

fn record(handled: &mut Vec<i64>, event: OutboxEvent) -> Ready<Result<(), Infallible>> {
    handled.push(event.seq.get());
    ready(Ok(()))
}
