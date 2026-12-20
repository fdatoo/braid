//! Regression tests for the simulator, not M0 route acceptance.

use braid_db::{
    AuditAction, Db, IssuedCredential, Mutation, OutboxEvent, OutboxKind, OutboxSeq, PageLimit,
    PageRequest, Request, SetupTokenHash,
};
use braid_rt::{Runtime, oneshot};
use braid_sim::{Action, Check, Fault, MessageFault, Process, Scenario, Violation, example, run};
use braid_types::{Actor, BraidComponent, RequestId, Timestamp, UserId};
use std::sync::{Arc, Mutex};

#[test]
fn example_replays_trace_fingerprint_and_deliveries() {
    for seed in [0, 1, 42, u64::MAX] {
        let first = example::replay(seed).unwrap();
        assert_eq!(first, example::replay(seed).unwrap());
        let deliveries = first.delivered();
        assert_eq!(first.dropped(), [seq(3)]);
        assert_eq!(&deliveries[..2], [seq(1), seq(2)]);
        assert_eq!(&deliveries[2..7], [seq(5), seq(4), seq(6), seq(6), seq(7)]);
        assert_eq!(&deliveries[7..9], [seq(9), seq(8)]);
        assert_ne!(first, example::replay(seed ^ 1).unwrap());
    }
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Commit,
    CommitAndSend,
    LeaveLastUnsent,
    Fabricate,
    PublishBeforeCommit,
    Leak,
    AnonymousLeak,
    OwnResponse,
    UnrelatedFault,
    Stall,
}

#[derive(Default)]
struct Subject;

impl Scenario for Subject {
    type Operation = Op;

    fn boot(&mut self, process: &Process) -> Check {
        process.private_canary(user(1), "session fixture", b"private-session");
        Ok(())
    }

    fn submit(&mut self, process: &Process, op: &Op) -> Check {
        let process = process.clone();
        let op = *op;
        process.clone().runtime.spawn_detached(async move {
            match op {
                Op::Commit => {
                    process.db.append_outbox(mutation()).await.unwrap();
                }
                Op::CommitAndSend => {
                    let commit = process.db.append_outbox(mutation()).await.unwrap();
                    process.send_event(event(commit.seq));
                }
                Op::LeaveLastUnsent => {
                    for _ in 0..=PageLimit::MAX {
                        process.db.append_outbox(mutation()).await.unwrap();
                    }
                    let page = PageRequest {
                        after: None,
                        limit: PageLimit::new(PageLimit::MAX).unwrap(),
                    };
                    for row in process.db.read_outbox(page).await.unwrap().items {
                        process.send_event(row);
                    }
                }
                Op::Fabricate => process.send_event(event(seq(1))),
                Op::PublishBeforeCommit => {
                    process.send_event(event(seq(1)));
                    process.db.append_outbox(mutation()).await.unwrap();
                }
                Op::Leak => {
                    process.observe_response(Some(user(2)), b"header: private-session\r\n\r\n");
                }
                Op::AnonymousLeak => {
                    process.observe_response(None, b"\r\n\r\nprivate-session");
                }
                Op::OwnResponse => {
                    process.observe_response(Some(user(1)), b"private-session");
                }
                Op::UnrelatedFault => panic!("unrelated failure"),
                Op::Stall => std::future::pending::<()>().await,
            }
        });
        Ok(())
    }
}

#[test]
fn missing_delivery_is_a_liveness_failure_even_across_restart() {
    let stream = [
        Action::Operation(Op::Commit),
        Action::Poll,
        Action::Fault(Fault::Restart),
    ];
    let error = run(21, &stream, Subject::default).unwrap_err();
    assert_eq!(error.violation().check(), "outbox-unaccounted");
    assert_eq!(error.violation().detail(), "sequence 1");
}

#[test]
fn liveness_checks_rows_beyond_the_first_page() {
    let stream = [Action::Operation(Op::LeaveLastUnsent)];
    let error = run(42, &stream, Subject::default).unwrap_err();
    assert_eq!(error.violation().check(), "outbox-unaccounted");
    assert_eq!(error.violation().detail(), "sequence 101");
}

#[test]
fn quiescence_delivers_the_delayed_or_reordered_tail() {
    for fault in [MessageFault::Delay(255), MessageFault::Reorder] {
        let stream = [
            Action::Fault(Fault::Message(fault)),
            Action::Operation(Op::CommitAndSend),
            Action::Poll,
            Action::Fault(Fault::Restart),
        ];
        let report = run(4, &stream, Subject::default).unwrap();
        assert_eq!(report.delivered(), [seq(1)]);
        assert_eq!(report.received_events(), [event(seq(1))]);
        assert!(report.dropped().is_empty());
    }
}

#[derive(Default)]
struct AwaitReceipt {
    acknowledge: Option<oneshot::Sender<OutboxEvent>>,
    completed: Arc<Mutex<Option<OutboxEvent>>>,
}

impl Scenario for AwaitReceipt {
    type Operation = ();

    fn submit(&mut self, process: &Process, _: &()) -> Check {
        let (acknowledge, received) = oneshot::channel();
        self.acknowledge = Some(acknowledge);
        let completed = Arc::clone(&self.completed);
        let process = process.clone();
        process.runtime.clone().spawn_detached(async move {
            let commit = process.db.append_outbox(mutation()).await.unwrap();
            process.send_event(event(commit.seq));
            let confirmed = received.await.unwrap();
            *completed.lock().unwrap() = Some(confirmed);
        });
        Ok(())
    }

    fn receive_event(&mut self, event: &OutboxEvent) -> Check {
        self.acknowledge
            .take()
            .unwrap()
            .send(event.clone())
            .unwrap();
        Ok(())
    }

    fn quiescent(&mut self, _: &Process) -> Check {
        if *self.completed.lock().unwrap() != Some(event(seq(1))) {
            return Err(Violation::new(
                "test-completion",
                "task did not consume the receipt",
            ));
        }
        Ok(())
    }
}

#[test]
fn delayed_or_held_receiver_wake_completes_a_pending_task() {
    for fault in [
        MessageFault::Delay(1),
        MessageFault::Delay(7),
        MessageFault::Reorder,
    ] {
        let stream = [
            Action::Fault(Fault::Message(fault)),
            Action::Operation(()),
            Action::Poll,
        ];
        let report = run(42, &stream, AwaitReceipt::default).unwrap_or_else(|err| {
            panic!("{fault:?}: {err}");
        });
        assert_eq!(report.received_events(), [event(seq(1))]);
    }
}

#[derive(Clone, Copy, Debug)]
enum ReceiveOp {
    Publish(u8),
    RotateSetupToken,
    Expect(&'static [i64]),
}

#[derive(Default)]
struct Client {
    received: Vec<OutboxEvent>,
}

impl Scenario for Client {
    type Operation = ReceiveOp;

    fn submit(&mut self, process: &Process, op: &ReceiveOp) -> Check {
        let op = *op;
        if let ReceiveOp::Expect(order) = op {
            let expected: Vec<_> = order.iter().copied().map(client_event).collect();
            assert_eq!(self.received, expected);
            return Ok(());
        }
        let process = process.clone();
        process.runtime.clone().spawn_detached(async move {
            let commit = match op {
                ReceiveOp::Publish(owner) => {
                    process
                        .db
                        .append_outbox(Mutation {
                            actor: Actor::User { user: user(owner) },
                            ..mutation()
                        })
                        .await
                }
                ReceiveOp::RotateSetupToken => {
                    process
                        .db
                        .rotate_setup_token(
                            mutation().request,
                            IssuedCredential {
                                hash: SetupTokenHash::from_bytes([1; 32]),
                                display_hint: [1; 4],
                            },
                        )
                        .await
                }
                ReceiveOp::Expect(_) => unreachable!(),
            }
            .unwrap();
            let page = PageRequest {
                after: OutboxSeq::new(commit.seq.get() - 1),
                limit: PageLimit::new(1).unwrap(),
            };
            process.send_event(process.db.read_outbox(page).await.unwrap().items.remove(0));
        });
        Ok(())
    }

    fn receive_event(&mut self, event: &OutboxEvent) -> Check {
        self.received.push(event.clone());
        Ok(())
    }
}

#[test]
fn client_receives_payloads_under_message_faults_and_process_restarts() {
    use Action::{Fault as Inject, Operation as Submit, Poll};
    use ReceiveOp::*;

    let stream = [
        Inject(Fault::Message(MessageFault::Drop)),
        Submit(Publish(1)),
        Poll,
        Submit(Expect(&[])),
        Inject(Fault::Message(MessageFault::Delay(8))),
        Submit(Publish(2)),
        Poll,
        Submit(Expect(&[])),
        Inject(Fault::Restart),
        Poll,
        Inject(Fault::Message(MessageFault::Duplicate)),
        Submit(RotateSetupToken),
        Poll,
        Submit(Expect(&[3, 3])),
        Poll,
        Submit(Expect(&[3, 3, 2])),
        Inject(Fault::Message(MessageFault::Reorder)),
        Submit(Publish(4)),
        Poll,
        Submit(Expect(&[3, 3, 2])),
        Inject(Fault::Restart),
        Poll,
        Submit(Publish(5)),
        Poll,
        Submit(Expect(&[3, 3, 2, 5, 4])),
    ];

    let report = run(42, &stream, Client::default).unwrap();
    assert_eq!(report.received_events(), [3, 3, 2, 5, 4].map(client_event));
    assert_eq!(report.delivered(), [3, 3, 2, 5, 4].map(seq));
    assert_eq!(report.dropped(), [seq(1)]);
}

fn client_event(position: i64) -> OutboxEvent {
    let (actor, kind) = if position == 3 {
        (
            Actor::Braid {
                component: BraidComponent::Settings,
            },
            OutboxKind::Change(AuditAction::SetupTokenRotated),
        )
    } else {
        (
            Actor::User {
                user: user(u8::try_from(position).unwrap()),
            },
            OutboxKind::InvalidateInstance,
        )
    };
    OutboxEvent {
        seq: seq(position),
        actor,
        kind,
    }
}

#[test]
fn dropping_an_uncommitted_message_does_not_count_as_accounting() {
    let stream = [
        Action::Fault(Fault::Message(MessageFault::Drop)),
        Action::Operation(Op::Fabricate),
        Action::Poll,
    ];
    assert_eq!(
        run(0, &stream, Subject::default)
            .unwrap_err()
            .violation()
            .check(),
        "outbox-uncommitted"
    );
}

#[test]
fn sending_before_commit_fails_even_if_both_happen_in_the_same_poll() {
    let stream = [Action::Operation(Op::PublishBeforeCommit)];
    let failure = run(4, &stream, Subject::default).unwrap_err();
    assert_eq!(failure.violation().check(), "outbox-uncommitted");
}

#[test]
fn own_response_is_allowed_but_foreign_response_fails_before_restart() {
    assert!(run(9, &[Action::Operation(Op::OwnResponse)], Subject::default).is_ok());

    let stream = [
        Action::Operation(Op::Leak),
        Action::Poll,
        Action::Fault(Fault::Restart),
    ];
    let error = run(9, &stream, Subject::default).unwrap_err();
    assert_eq!(error.violation().check(), "response-isolation");
    assert_eq!(error.executed(), 2);

    let error = run(9, &[Action::Operation(Op::AnonymousLeak)], Subject::default).unwrap_err();
    assert_eq!(error.violation().check(), "response-isolation");
}

#[test]
fn omitting_example_dispatch_is_distinct_from_losing_a_sent_row() {
    let stream = [Action::Operation(example::Operation::Settings {
        sample: 1,
        expect_failure: false,
    })];
    let error = run(42, &stream, example::Smoke::default).unwrap_err();
    assert_eq!(error.violation().check(), "example-dispatch-missing");
}

#[test]
fn shrink_keeps_the_original_failure_and_can_replay_it() {
    let stream = [
        Action::Fault(Fault::WallJump(-3)),
        Action::Operation(Op::UnrelatedFault),
        Action::Operation(Op::Leak),
    ];
    // Split the test into a known leak and a separate panic. With seed 1, the
    // leak task runs first, but deleting it would expose the other failure.
    let error = run(1, &stream, Subject::default).unwrap_err();
    assert_eq!(error.violation().check(), "response-isolation");
    assert!(matches!(error.minimal(), [Action::Operation(Op::Leak)]));
    let replay = run(1, error.minimal(), Subject::default).unwrap_err();
    assert_eq!(replay.violation(), error.violation());
    assert!(error.to_string().starts_with("seed 1: response-isolation"));
}

#[test]
fn a_stalled_task_is_not_quiescence_and_restart_discards_it() {
    let err = run(0, &[Action::Operation(Op::Stall)], Subject::default).unwrap_err();
    assert_eq!(err.violation().check(), "runtime-stalled");

    let stream = [
        Action::Operation(Op::Stall),
        Action::Poll,
        Action::Fault(Fault::Restart),
    ];
    assert!(run(0, &stream, Subject::default).is_ok());
}

#[test]
fn scenario_safety_is_checked_on_every_scheduler_step() {
    struct NoPartial(usize);

    impl Scenario for NoPartial {
        type Operation = ();

        fn submit(&mut self, _: &Process, _: &()) -> Check {
            Ok(())
        }

        fn safety(&mut self, _: &Process) -> Check {
            self.0 += 1;
            if self.0 == 3 {
                return Err(Violation::new("test-intermediate", "third observation"));
            }
            Ok(())
        }
    }

    let stream = [Action::Operation(()), Action::Poll, Action::Poll];
    let err = run(0, &stream, || NoPartial(0)).unwrap_err();
    assert_eq!(err.executed(), 2);
}

fn seq(value: i64) -> OutboxSeq {
    OutboxSeq::new(value).unwrap()
}

fn event(seq: OutboxSeq) -> OutboxEvent {
    OutboxEvent {
        seq,
        actor: Actor::Anonymous,
        kind: OutboxKind::InvalidateInstance,
    }
}

fn user(byte: u8) -> UserId {
    UserId::from_timestamp(Timestamp::from_unix_micros(0), [byte; 10]).unwrap()
}

fn mutation() -> Mutation {
    Mutation {
        actor: Actor::Anonymous,
        request: Request {
            id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [0; 10]).unwrap(),
        },
    }
}
