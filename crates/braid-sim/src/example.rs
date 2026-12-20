//! Adapter smoke scenario, not a substitute for the real M0 handlers.

use crate::{
    Action, Check, Failure, Fault, MessageFault, Process, Report, Scenario, Seed, Violation,
    memory_read, outbox_page, run,
};
use braid_blob::{BlobHash, BlobStore};
use braid_db::{
    AuditAction, Db, DbError, InstanceSettings, IssuedCredential, LoginKey, Mutation, NewUser,
    NewWebSession, PageLimit, PageRequest, PasswordHash, Request, SetupTokenHash, SubscriberId,
    WebSessionClient, WebSessionHash,
};
use braid_outbox::Wake;
use braid_rt::{Clock, Runtime};
use braid_types::{Actor, RequestId, Timestamp, UserId, WebSessionId};
use futures_util::io::Cursor;
use std::{
    num::NonZeroU16,
    sync::{Arc, Mutex},
};

/// Actual adapter operations used for the example.
#[derive(Clone, Debug)]
pub enum Operation {
    /// Update an instance setting, which also writes audit and outbox rows.
    Settings {
        /// Fixture identifier and part of the public URL.
        sample: u8,
        /// Whether the fault script expects this commit to roll back.
        expect_failure: bool,
    },
    /// Put a small blob through the memory adapter.
    Blob {
        /// Whether the fault script expects the write to fail.
        expect_failure: bool,
    },
    /// Replay one outbox row and persist the example consumer's cursor.
    Dispatch,
}

/// Build an action stream. Each seed exercises all fault types, then varies
/// the order and timing of additional writes.
///
/// ```
/// use braid_sim::{example, run};
///
/// let seed = 42;
/// let actions = example::workload(seed);
/// let report = run(seed, &actions, example::Smoke::default).unwrap();
/// assert!(!report.delivered().is_empty());
/// assert_eq!(report.dropped().len(), 1);
/// ```
pub fn workload(seed: u64) -> Vec<Action<Operation>> {
    use Action::{Fault as Inject, Operation as Submit, Poll};
    use Operation::*;

    let mut choices = Seed::new(seed);
    let wall = 1_000_000 + (choices.next_u64() % 1_000_000) as i64;
    let mut stream = vec![
        // Deliver the fixture's token rotation and first-admin claim before
        // applying message faults to the settings edits.
        Submit(Dispatch),
        Poll,
        Submit(Dispatch),
        Poll,
        Inject(Fault::WallJump(wall)),
        Inject(Fault::Restart),
        Poll,
        Inject(Fault::Transaction),
        Submit(Settings {
            sample: 1,
            expect_failure: true,
        }),
        Poll,
        Inject(Fault::TornBlob),
        Submit(Blob {
            expect_failure: true,
        }),
        Poll,
        Submit(Blob {
            expect_failure: false,
        }),
        Poll,
    ];

    for (sample, fault) in [
        (1, Some(MessageFault::Drop)),
        (2, Some(MessageFault::Delay(5))),
        (3, None),
        (4, Some(MessageFault::Duplicate)),
        (5, None),
        (6, Some(MessageFault::Reorder)),
        (7, None),
    ] {
        stream.extend([
            Submit(Settings {
                sample,
                expect_failure: false,
            }),
            Poll,
        ]);
        if sample == 2 {
            // This write has committed but no consumer has run yet. Restart
            // loses any process-local wake; Dispatch must read durable rows.
            stream.extend([Inject(Fault::Restart), Poll]);
        }
        if let Some(fault) = fault {
            stream.push(Inject(Fault::Message(fault)));
        }
        stream.extend([Submit(Dispatch), Poll]);
        if sample == 1 {
            // The next dispatch must resume from the recovered checkpoint.
            stream.extend([Inject(Fault::Restart), Poll]);
        }
    }

    for sample in (8..16).step_by(2) {
        let choice = choices.next_u64();
        let jump = (choice % 1_000_001) as i64 - 500_000;
        stream.push(Inject(Fault::WallJump(jump)));
        let first = sample + (choice & 1) as u8;
        let second = sample + 1 - (choice & 1) as u8;
        stream.extend([
            Submit(Settings {
                sample: first,
                expect_failure: false,
            }),
            Submit(Settings {
                sample: second,
                expect_failure: false,
            }),
            Poll,
            Poll,
            Submit(Dispatch),
            Poll,
            Submit(Dispatch),
            Poll,
        ]);
    }
    stream
}

/// Run the example from a single seed, as `cargo xtask sim` does.
pub fn replay(seed: u64) -> Result<Report, Failure<Operation>> {
    run(seed, &workload(seed), Smoke::default)
}

/// Example workload. The driver does not synthesize handler responses or
/// declare any M0 security ledger row covered on the strength of this probe.
#[derive(Default)]
pub struct Smoke {
    failure: Arc<Mutex<Option<Violation>>>,
    wake: Wake,
}

impl Scenario for Smoke {
    type Operation = Operation;

    fn boot(&mut self, process: &Process) -> Check {
        self.wake = Wake::default();
        let db = &process.db;
        if !memory_read(db.is_claimed())? {
            let request = |tag| Request {
                id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [tag; 10]).unwrap(),
            };
            let token = || SetupTokenHash::from_bytes([1; 32]);
            memory_read(db.rotate_setup_token(
                request(0),
                IssuedCredential {
                    hash: token(),
                    display_hint: [1; 4],
                },
            ))?;
            memory_read(db.create_first_admin(
                request(u8::MAX),
                token(),
                NewUser {
                    id: fixture_admin(),
                    username: LoginKey::new("admin").unwrap(),
                    email: None,
                    password: PasswordHash::from_phc("fixture".into()),
                },
                NewWebSession {
                    id: fixture_session(),
                    hash: WebSessionHash::from_bytes([2; 32]),
                    display_hint: [2; 4],
                    client: WebSessionClient::new("Smoke fixture", "127.0.0.1".parse().unwrap()),
                },
            ))?;
        }
        Ok(())
    }

    fn submit(&mut self, process: &Process, operation: &Operation) -> Check {
        let failure = Arc::clone(&self.failure);
        let process = process.clone();
        let wake = self.wake.clone();
        let operation = operation.clone();
        process.runtime.clone().spawn_detached(async move {
            let result = match operation {
                Operation::Settings {
                    sample,
                    expect_failure,
                } => settings(&process, &wake, sample, expect_failure).await,
                Operation::Blob { expect_failure } => blob(&process, expect_failure).await,
                Operation::Dispatch => dispatch(&process, &wake).await,
            };
            if let Err(error) = result {
                failure.lock().unwrap().get_or_insert(error);
            }
        });
        Ok(())
    }

    fn safety(&mut self, _: &Process) -> Check {
        self.failure.lock().unwrap().clone().map_or(Ok(()), Err)
    }

    fn quiescent(&mut self, process: &Process) -> Check {
        // The smoke script drives the consumer explicitly. Do not shrink a
        // lost delivery into a script that never asked to replay the row.
        let cursor = memory_read(process.db.subscriber_cursor(&subscriber()))?;
        if let Some(row) = outbox_page(&process.db, cursor, 1)?.items.first() {
            return Err(Violation::new(
                "example-dispatch-missing",
                format!("sequence {}", row.seq.get()),
            ));
        }
        Ok(())
    }
}

async fn settings(process: &Process, wake: &Wake, sample: u8, expect_failure: bool) -> Check {
    let error = |stage| Violation::new(stage, format!("settings sample {sample}"));
    let db = &process.db;
    let previous = db
        .instance_settings()
        .await
        .map_err(|_| error("example-settings-read"))?;
    let request = Request {
        id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [sample; 10]).unwrap(),
    };
    let actor = Actor::User {
        user: fixture_admin(),
    };
    let value = InstanceSettings {
        public_url: format!("https://forge-{sample}.example"),
        ssh_host: "ssh.example".into(),
        ssh_port: NonZeroU16::new(22).unwrap(),
        content_origin: None,
    };
    let page = PageRequest {
        after: None,
        limit: PageLimit::new(PageLimit::MAX).unwrap(),
    };
    let before = db
        .list_audit(page.clone())
        .await
        .map_err(|_| error("example-audit-read"))?;
    let expected = previous.as_ref().map(|old| old.version);
    let result = wake
        .after_commit(db.set_instance_settings(
            Mutation {
                actor: actor.clone(),
                request,
            },
            fixture_session(),
            expected,
            value.clone(),
        ))
        .await;
    let after = db
        .instance_settings()
        .await
        .map_err(|_| error("example-settings-read"))?;
    let audit = db
        .list_audit(page)
        .await
        .map_err(|_| error("example-audit-read"))?;
    if expect_failure {
        if !matches!(result, Err(DbError::Storage(_))) || after != previous || audit != before {
            return Err(error("example-settings-rollback"));
        }
    } else {
        let committed = result.map_err(|_| error("example-settings-commit"))?;
        let version = expected.unwrap_or(0) + 1;
        if committed.value != version
            || !after.is_some_and(|row| row.value == value && row.version == version)
        {
            return Err(error("example-settings-value"));
        }
        let Some(entry) = audit.items.last() else {
            return Err(error("example-settings-audit"));
        };
        if entry.seq != committed.seq
            || entry.request != request
            || entry.actor != actor
            || entry.action != AuditAction::InstanceSettingsSet
            || entry.recorded_at != process.runtime.now()
        {
            return Err(error("example-settings-audit"));
        }
    }
    Ok(())
}

async fn blob(process: &Process, expect_failure: bool) -> Check {
    let hash: BlobHash = "3e97197f4b8d46a893067c94ab15e195e3d97fb5f24eede5ef047b571240d92b"
        .parse()
        .unwrap();
    let error = |stage| Violation::new(stage, "blob fixture 4097 x bytes");
    let store = &process.blobs;
    let prior = store
        .stat(hash)
        .await
        .map_err(|_| error("example-blob-stat"))?;
    let result = store.put(Cursor::new([b'x'; 4097])).await;
    let after = store
        .stat(hash)
        .await
        .map_err(|_| error("example-blob-stat"))?;
    if expect_failure {
        let prefix = "a2e659dacb4691e887ac0139f8893d04764ee197d70fb73d3190d56113d18e3e"
            .parse()
            .unwrap();
        let prefix = store
            .stat(prefix)
            .await
            .map_err(|_| error("example-blob-stat"))?;
        if result.is_ok() || after != prior || prefix.is_some() {
            return Err(error("example-blob-tear"));
        }
    } else if result.ok() != Some(hash) || after != Some(4097) {
        return Err(error("example-blob-put"));
    }
    Ok(())
}

async fn dispatch(process: &Process, wake: &Wake) -> Check {
    wake.subscribe(subscriber(), PageLimit::new(1).unwrap())
        .deliver_batch(&process.db, |event| {
            process.send_event(event);
            std::future::ready(Ok::<_, std::convert::Infallible>(()))
        })
        .await
        .map_err(|err| Violation::new("example-outbox", err.to_string()))?;
    Ok(())
}

fn subscriber() -> SubscriberId {
    SubscriberId::new("sim-example").unwrap()
}

fn fixture_admin() -> UserId {
    UserId::from_timestamp(Timestamp::from_unix_micros(0), [1; 10]).unwrap()
}

fn fixture_session() -> WebSessionId {
    WebSessionId::from_timestamp(Timestamp::from_unix_micros(0), [2; 10]).unwrap()
}
