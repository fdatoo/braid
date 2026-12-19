//! Regression tests for the simulator, not M0 route acceptance.

use braid_db::{Db, Mutation, OutboxEvent, OutboxKind, OutboxSeq, PageLimit, PageRequest, Request};
use braid_rt::Runtime;
use braid_sim::{Action, Check, Fault, MessageFault, Process, Scenario, Violation, example, run};
use braid_types::{Actor, RequestId, Timestamp, UserId};

#[test]
fn example_replays_trace_fingerprint_and_deliveries() {
    for seed in [0, 1, 42, u64::MAX] {
        let first = example::replay(seed).unwrap();
        assert_eq!(first, example::replay(seed).unwrap());
        let deliveries = first.delivered();
        assert_eq!(first.dropped(), [seq(1)]);
        assert_eq!(&deliveries[..5], [seq(3), seq(2), seq(4), seq(4), seq(5)]);
        assert_eq!(&deliveries[5..7], [seq(7), seq(6)]);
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
        assert!(report.dropped().is_empty());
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
