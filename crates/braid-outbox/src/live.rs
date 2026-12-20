//! Ephemeral account subscriptions over the durable instance outbox.

use crate::Wake;
use braid_authz::{Action, Decision, Principal, Resource, Target, decide};
use braid_db::{AuditAction, Db, DbError, OutboxKind, OutboxSeq, PageLimit, PageRequest};
use braid_rt::{Duration, Runtime, broadcast};
use braid_types::{Actor, ErrorCode, RequestId, UserId};
use futures_util::future::select;
use std::{
    collections::{BTreeMap, VecDeque, btree_map::Entry},
    num::NonZeroUsize,
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const POLL_EVERY: Duration = Duration::from_millis(100);
const HEARTBEAT: Duration = Duration::from_secs(15);
const BATCH: u16 = 32;

/// A connection-local handle, distinct from the durable replay cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StreamId(RequestId);

impl From<RequestId> for StreamId {
    fn from(id: RequestId) -> Self {
        Self(id)
    }
}

impl From<StreamId> for RequestId {
    fn from(id: StreamId) -> Self {
        id.0
    }
}

/// Start at the committed head or resume strictly after a supplied position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    /// No `Last-Event-ID` supplied.
    Fresh,
    /// `None` represents position zero.
    After(Option<OutboxSeq>),
}

/// The only frames the browser stream can emit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    /// Identifies a new connection and establishes its exclusive cursor.
    Ready {
        /// Handle to use when replacing topics.
        id: StreamId,
        /// Sequence to resume after. `None` represents position zero.
        baseline: Option<OutboxSeq>,
    },
    /// The subscribed viewer account changed.
    Change {
        /// Account resource key.
        user: UserId,
        /// Instance outbox position, used as the SSE event ID.
        seq: OutboxSeq,
    },
    /// Replay expired. Refetch current state and resume after this position.
    Refetch {
        /// Committed head at the failed read, before the client refetches.
        after: OutboxSeq,
    },
    /// Idle keepalive. Does not advance the browser's cursor.
    Heartbeat,
}

/// Process-local stream registry. Browser cursors never pin durable retention.
#[derive(Clone)]
pub struct Live {
    streams: Arc<Mutex<BTreeMap<StreamId, Registered>>>,
    wake: Wake,
}

struct Registered {
    user: UserId,
    topics: Arc<Topics>,
}

struct Topics {
    account: AtomicBool,
    changed: broadcast::Sender<()>,
}

impl Live {
    /// Maximum concurrently registered browser streams per account.
    pub const PER_USER: usize = 8;
    /// Preserve capacity for ordinary requests and other users' tabs.
    pub const MAX_STREAMS: usize = 1024;

    /// Uses the instance wake channel. Writes without a hint are still polled.
    pub fn new(wake: Wake) -> Self {
        Self {
            streams: Arc::default(),
            wake,
        }
    }

    /// Registers a stream for an already authorized viewer. Until topics are
    /// posted, its cursor stays at the initial position, even if writes race
    /// the handshake. Cancellation during admission releases the slot.
    pub async fn open(
        &self,
        db: &impl Db,
        id: StreamId,
        user: UserId,
        cursor: Cursor,
    ) -> Result<Stream, ErrorCode> {
        let topics = Arc::new(Topics {
            account: AtomicBool::new(false),
            changed: broadcast::channel(NonZeroUsize::MIN),
        });
        {
            let mut streams = self.streams.lock().expect("live registry lock");
            if streams.len() >= Self::MAX_STREAMS
                || streams
                    .values()
                    .filter(|stream| stream.user == user)
                    .count()
                    >= Self::PER_USER
            {
                return Err(ErrorCode::RateLimited);
            }
            let Entry::Vacant(entry) = streams.entry(id) else {
                return Err(ErrorCode::Conflict);
            };
            entry.insert(Registered {
                user,
                topics: topics.clone(),
            });
        }
        let mut stream = Stream {
            slot: Slot {
                live: self.clone(),
                id,
            },
            user,
            wake: self.wake.0.subscribe(),
            topics_changed: topics.changed.subscribe(),
            topics,
            after: None,
            page: VecDeque::new(),
            ready: false,
            heartbeat_at: 0,
        };
        let head = db.outbox_head().await.map_err(|_| ErrorCode::Unavailable)?;
        stream.after = match cursor {
            Cursor::Fresh => head,
            Cursor::After(after) if after <= head => after,
            Cursor::After(_) => return Err(ErrorCode::InvalidRequest),
        };
        Ok(stream)
    }

    /// Completely replaces the topic selection on a stream under its viewer.
    /// Missing IDs and IDs belonging to another account are indistinguishable.
    pub fn replace(&self, user: UserId, id: StreamId, account: bool) -> Result<(), ErrorCode> {
        let streams = self.streams.lock().expect("live registry lock");
        let registration = streams
            .get(&id)
            .filter(|s| s.user == user)
            .ok_or(ErrorCode::NotFound)?;
        let topics = &registration.topics;
        if topics.account.swap(account, Ordering::Relaxed) != account {
            topics.changed.publish(());
        }
        Ok(())
    }
}

struct Slot {
    live: Live,
    id: StreamId,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.live
            .streams
            .lock()
            .expect("live registry lock")
            .remove(&self.id);
    }
}

/// One connection's bounded replay state. Dropping it removes its registry slot.
pub struct Stream {
    slot: Slot,
    user: UserId,
    topics: Arc<Topics>,
    wake: broadcast::Receiver<()>,
    topics_changed: broadcast::Receiver<()>,
    after: Option<OutboxSeq>,
    page: VecDeque<(OutboxSeq, Option<UserId>)>,
    ready: bool,
    heartbeat_at: u64,
}

impl Stream {
    /// Produces at most one frame, with no task or unbounded send queue.
    /// The verifier must reload the original web session and its enabled
    /// account on every call. An error closes the stream; a cancelled poll
    /// never advances past a deliverable event it did not return.
    pub async fn next<F>(
        &mut self,
        db: &impl Db,
        rt: &impl Runtime,
        mut verify: impl FnMut() -> F,
    ) -> Result<Frame, ErrorCode>
    where
        F: Future<Output = Result<Option<Principal>, ErrorCode>>,
    {
        let mut check = || authorize(self.user, verify());
        if !self.ready {
            check().await?;
            self.ready = true;
            self.heartbeat_at = next_heartbeat(rt);
            return Ok(Frame::Ready {
                id: self.slot.id,
                baseline: self.after,
            });
        }
        loop {
            let now = rt.monotonic_micros();
            if now >= self.heartbeat_at {
                check().await?;
                self.heartbeat_at = next_heartbeat(rt);
                return Ok(Frame::Heartbeat);
            }
            if self.topics.account.load(Ordering::Relaxed) {
                if let Some(&(seq, owner)) = self.page.front() {
                    if owner == Some(self.user) {
                        check().await?;
                        if !self.topics.account.load(Ordering::Relaxed) {
                            continue;
                        }
                        self.page.pop_front();
                        self.after = Some(seq);
                        return Ok(Frame::Change {
                            user: self.user,
                            seq,
                        });
                    }
                    self.page.pop_front();
                    self.after = Some(seq);
                    continue;
                }
                match db
                    .read_outbox(PageRequest {
                        after: self.after,
                        limit: PageLimit::new(BATCH).expect("bounded batch"),
                    })
                    .await
                {
                    Ok(page) if !page.items.is_empty() => {
                        self.page = page
                            .items
                            .into_iter()
                            .map(|event| (event.seq, account_change(event.kind)))
                            .collect();
                        continue;
                    }
                    Ok(_) => {}
                    Err(DbError::CursorExpired { resume_after }) => {
                        check().await?;
                        if !self.topics.account.load(Ordering::Relaxed) {
                            continue;
                        }
                        self.after = Some(resume_after);
                        return Ok(Frame::Refetch {
                            after: resume_after,
                        });
                    }
                    Err(_) => return Err(ErrorCode::Unavailable),
                }
            }
            // Both receivers were installed before the first durable read.
            // Overflow also wakes the loop: only the durable cursor matters.
            let wait =
                Duration::from_micros(self.heartbeat_at.saturating_sub(rt.monotonic_micros()));
            let delay = if self.topics.account.load(Ordering::Relaxed) {
                wait.min(POLL_EVERY)
            } else {
                wait
            };
            let wake = async {
                select(pin!(self.wake.recv()), pin!(self.topics_changed.recv())).await;
            };
            let _ = rt.timeout(delay, wake).await;
        }
    }
}

fn next_heartbeat(rt: &impl Runtime) -> u64 {
    rt.monotonic_micros()
        .saturating_add(HEARTBEAT.as_secs() * 1_000_000)
}

async fn authorize(
    user: UserId,
    verified: impl Future<Output = Result<Option<Principal>, ErrorCode>>,
) -> Result<(), ErrorCode> {
    let principal = verified.await?.ok_or(ErrorCode::Unauthenticated)?;
    let resource = Resource {
        principal: Some(principal),
        ..Resource::new(Target::Account(user))
    };
    match decide(&Actor::User { user }, Action::EventsRead, &resource) {
        Decision::Allow => Ok(()),
        Decision::Deny => Err(ErrorCode::Forbidden),
    }
}

fn account_change(kind: OutboxKind) -> Option<UserId> {
    match kind {
        OutboxKind::Change(action) => match action {
            AuditAction::InstanceClaimed(user)
            | AuditAction::UserCreated(user)
            | AuditAction::InviteRedeemed(_, user)
            | AuditAction::UserDisabled(user)
            | AuditAction::PasswordSet(user)
            | AuditAction::TotpEnrolled(user)
            | AuditAction::TotpRemoved(user)
            | AuditAction::PasskeyRegistered(user)
            | AuditAction::PasskeyRenamed(user)
            | AuditAction::PasskeyRemoved(user)
            | AuditAction::SignedIn(user, _)
            | AuditAction::PendingPasswordRevoked(user, _)
            | AuditAction::RecoveryCodeRevoked(user, _)
            | AuditAction::OtherWebSessionsRevoked(user, _, _)
            | AuditAction::WebSessionRevoked(user, _) => Some(user),
            AuditAction::SetupTokenRotated
            | AuditAction::InviteIssued(_)
            | AuditAction::InviteRevoked(_)
            | AuditAction::PasswordFailure
            | AuditAction::PasswordLockout(..)
            | AuditAction::PasskeyCounterRegression
            | AuditAction::PasswordAccepted(_)
            | AuditAction::SignInDenied(_)
            | AuditAction::InstanceSettingsSet
            | AuditAction::FeatureFlagSet(_)
            | AuditAction::FeatureFlagChanged { .. } => None,
        },
        OutboxKind::InvalidateInstance => None,
    }
}
