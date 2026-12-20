use super::*;
use std::{future::poll_fn, sync::atomic::AtomicUsize, task::Poll};

const FLAGS: [&str; 2] = ["conformance-alpha", "conformance-beta"];
const FLAG_WAVES: u64 = 16;

/// Races updates to two flag keys and competing first-admin claims. Readers
/// observe flags, accounts, sessions, audit and outbox during writes. Each
/// history needs a serial witness that respects actual invocation and response
/// boundaries, including across waves.
///
/// Panics with the seed and the observed history if no witness exists.
pub async fn concurrent_m0_operations<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
    seed: u64,
) {
    concurrent_m0_operations_with_checkpoint(rt, open, seed, async |_, _| ()).await;
}

/// Runs the same concurrency workload with a checkpoint after the witnessed
/// flag waves and token rotation, just before the concurrent claim race.
pub async fn concurrent_m0_operations_with_checkpoint<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
    seed: u64,
    checkpoint: impl AsyncFnOnce(&D, Timestamp),
) {
    eprintln!("M0 concurrency seed {seed}");
    let db = Arc::new(open(TestClock::new(rt)).await);
    let mut generator = Seed(seed);
    let mut state = Model::default();
    for round in 0..FLAG_WAVES {
        let key = generator.pick(FLAGS.len());
        let mut ops = vec![
            Op::Set(key, state.version(key), generator.pick(2) == 0),
            Op::Set(key, state.version(key), generator.pick(2) == 0),
            Op::Set(1 - key, state.version(1 - key), generator.pick(2) == 0),
            Op::Get(key),
            Op::Audit(state.observer_page(&mut generator)),
            Op::Outbox(state.observer_page(&mut generator)),
        ];
        generator.shuffle(&mut ops);
        let scripts = ops.into_iter().map(|op| vec![op]).collect();
        state = run_wave(rt, &db, scripts, &state, seed, round).await;
        // All operations have returned. No completed write may remain
        // invisible here, and no failed write may appear in either log.
        for (key, name) in FLAGS.into_iter().enumerate() {
            assert_eq!(
                db.feature_flag(fixture_flag(name)).await.unwrap(),
                state.flags[key]
            );
        }
        state.assert_logs(db.as_ref()).await;
    }

    let setup = mutation(9000);
    let token = db
        .rotate_setup_token(setup.request, setup_issued(1))
        .await
        .unwrap();
    assert_eq!(token.seq, state.next_seq());
    state.record(setup.actor, setup.request, AuditAction::SetupTokenRotated);
    state.assert_logs(db.as_ref()).await;
    assert!(!db.is_claimed().await.unwrap());
    for (key, name) in FLAGS.into_iter().enumerate() {
        assert_eq!(
            db.feature_flag(fixture_flag(name)).await.unwrap(),
            state.flags[key]
        );
    }
    for user in [1, 2] {
        assert_eq!(account(db.as_ref(), user).await, state.admin(user));
        assert_eq!(session_owner(db.as_ref(), user).await, state.owner(user));
    }
    assert_eq!(
        db.setup_token_metadata().await.unwrap(),
        Some(SetupTokenMetadata {
            display_hint: [1; 4],
            rotated_at: time(NOW),
        })
    );
    checkpoint(db.as_ref(), time(NOW)).await;

    let mut scripts = Vec::new();
    for user in [1, 2] {
        let mut reader = vec![
            Op::Account(user),
            Op::SessionOwner(user),
            Op::Audit(page(Some(token.seq), 1)),
            Op::Outbox(page(Some(token.seq), 1)),
        ];
        generator.shuffle(&mut reader);
        scripts.push(reader);
        scripts.push(vec![Op::Claim(user)]);
    }
    generator.shuffle(&mut scripts);
    state = run_wave(rt, &db, scripts, &state, seed, FLAG_WAVES).await;
    assert!(
        state.claimed.is_some(),
        "neither first-admin claim succeeded"
    );
    assert!(db.is_claimed().await.unwrap());
    for user in [1, 2] {
        assert_eq!(account(db.as_ref(), user).await, state.admin(user));
        assert_eq!(session_owner(db.as_ref(), user).await, state.owner(user));
    }
    state.assert_logs(db.as_ref()).await;
}

async fn run_wave<D: Db + 'static>(
    rt: &impl Runtime,
    db: &Arc<D>,
    scripts: Vec<Vec<Op>>,
    state: &Model,
    seed: u64,
    round: u64,
) -> Model {
    assert!(scripts.iter().map(Vec::len).sum::<usize>() <= u16::BITS as usize);
    let tick = Arc::new(AtomicUsize::new(0));
    let tasks = scripts.into_iter().enumerate().map(|(lane, ops)| {
        let db = db.clone();
        let tick = tick.clone();
        async move {
            let mut calls = Vec::with_capacity(ops.len());
            for (index, op) in ops.into_iter().enumerate() {
                if index > 0 {
                    yield_to_other_calls().await;
                }
                let metadata = mutation(round * 64 + (lane * 8 + index) as u64);
                let invoked = tick.fetch_add(1, Ordering::SeqCst);
                let result = op.invoke(db.as_ref(), &metadata).await;
                let returned = tick.fetch_add(1, Ordering::SeqCst);
                calls.push(Call {
                    invoked,
                    returned,
                    value: Observed {
                        op,
                        metadata,
                        result,
                    },
                });
            }
            calls
        }
    });
    let history: Vec<_> = start_together(rt, tasks)
        .await
        .into_iter()
        .flatten()
        .collect();
    witness(state, &history, 0)
        .unwrap_or_else(|| panic!("no serial witness for seed {seed}, wave {round}:\n{history:#?}"))
}

#[derive(Debug)]
struct Call {
    invoked: usize,
    returned: usize,
    value: Observed,
}

async fn yield_to_other_calls() {
    let mut yielded = false;
    poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await;
}

#[derive(Debug)]
enum Op {
    Set(usize, Option<u64>, bool),
    Get(usize),
    Claim(u64),
    Account(u64),
    SessionOwner(u64),
    Audit(PageRequest<OutboxSeq>),
    Outbox(PageRequest<OutboxSeq>),
}

#[derive(Debug)]
enum Answer {
    Set(Committed<u64>),
    Conflict,
    Get(Option<Versioned<bool>>),
    Claim(Committed<WebSession>),
    AuthenticationRejected,
    Account(Option<AdminView>),
    SessionOwner(Option<UserId>),
    Audit(Page<AuditEntry, OutboxSeq>),
    Outbox(Page<OutboxEvent, OutboxSeq>),
}

impl Op {
    async fn invoke(&self, db: &impl Db, metadata: &Mutation) -> Answer {
        match *self {
            Op::Set(key, expected, value) => {
                match db
                    .set_feature_flag(metadata.clone(), fixture_flag(FLAGS[key]), expected, value)
                    .await
                {
                    Ok(commit) => Answer::Set(commit),
                    Err(DbError::Conflict) => Answer::Conflict,
                    Err(other) => panic!("unexpected CAS result: {other:?}"),
                }
            }
            Op::Get(key) => Answer::Get(db.feature_flag(fixture_flag(FLAGS[key])).await.unwrap()),
            Op::Claim(user) => match db
                .create_first_admin(
                    metadata.request,
                    setup_token(1),
                    new_user(user),
                    session(user),
                )
                .await
            {
                Ok(commit) => Answer::Claim(commit),
                Err(DbError::AuthenticationRejected) => Answer::AuthenticationRejected,
                Err(other) => panic!("unexpected claim result: {other:?}"),
            },
            Op::Account(user) => Answer::Account(account(db, user).await),
            Op::SessionOwner(user) => Answer::SessionOwner(session_owner(db, user).await),
            Op::Audit(ref page) => Answer::Audit(db.list_audit(page.clone()).await.unwrap()),
            Op::Outbox(ref page) => Answer::Outbox(db.read_outbox(page.clone()).await.unwrap()),
        }
    }
}

type AdminView = (UserId, InstanceRole, AccountStatus);

async fn account(db: &impl Db, user: u64) -> Option<AdminView> {
    db.lookup_login(&login(user))
        .await
        .unwrap()
        .map(|login| (login.user.id, login.user.role, login.user.status))
}

async fn session_owner(db: &impl Db, user: u64) -> Option<UserId> {
    db.lookup_web_session(session_id(user), &session_hash(user))
        .await
        .unwrap()
        .map(|account| account.id)
}

#[derive(Debug)]
struct Observed {
    op: Op,
    metadata: Mutation,
    result: Answer,
}

#[derive(Clone, Default)]
struct Model {
    flags: [Option<Versioned<bool>>; FLAGS.len()],
    used_versions: [Vec<u64>; FLAGS.len()],
    claimed: Option<u64>,
    audit: Vec<AuditEntry>,
    outbox: Vec<OutboxEvent>,
}

impl Model {
    fn owner(&self, user: u64) -> Option<UserId> {
        (self.claimed == Some(user)).then(|| user_id(user))
    }

    fn admin(&self, user: u64) -> Option<AdminView> {
        self.owner(user)
            .map(|id| (id, InstanceRole::Admin, AccountStatus::Enabled))
    }

    fn version(&self, key: usize) -> Option<u64> {
        self.flags[key].as_ref().map(|flag| flag.version)
    }

    fn observer_page(&self, generator: &mut Seed) -> PageRequest<OutboxSeq> {
        // Read from the most recent committed prefix, including the head.
        let overlap = generator.pick(3);
        let offset = self.outbox.len().saturating_sub(overlap);
        page(OutboxSeq::new(offset as i64), 1 + generator.pick(4) as u16)
    }

    fn next_seq(&self) -> OutboxSeq {
        seq(self.outbox.len() as i64 + 1)
    }

    fn record(&mut self, actor: Actor, request: Request, action: AuditAction) {
        let seq = self.next_seq();
        self.audit.push(AuditEntry {
            seq,
            request,
            recorded_at: time(NOW),
            actor: actor.clone(),
            action: action.clone(),
            result: AuditResult::Applied,
        });
        self.outbox.push(OutboxEvent {
            seq,
            actor,
            kind: OutboxKind::Change(action),
        });
    }

    async fn assert_logs(&self, db: &impl Db) {
        assert_eq!(outbox_since(db, None).await, self.outbox);
        assert_eq!(audit_since(db, None).await, self.audit);
    }

    fn accept(&mut self, observed: &Observed) -> bool {
        let request = observed.metadata.request;
        match (&observed.op, &observed.result) {
            (&Op::Set(key, expected, _), Answer::Conflict) => self.version(key) != expected,
            (&Op::Set(key, expected, value), Answer::Set(commit)) => {
                if self.version(key) != expected
                    || self.used_versions[key].contains(&commit.value)
                    || commit.seq != self.next_seq()
                {
                    return false;
                }
                self.flags[key] = Some(Versioned {
                    version: commit.value,
                    value,
                });
                self.used_versions[key].push(commit.value);
                self.record(
                    observed.metadata.actor.clone(),
                    request,
                    AuditAction::FeatureFlagChanged {
                        name: FLAGS[key].into(),
                        enabled: value,
                        version: commit.value,
                    },
                );
                true
            }
            (&Op::Get(key), Answer::Get(value)) => &self.flags[key] == value,
            (Op::Claim(_), Answer::AuthenticationRejected) => self.claimed.is_some(),
            (&Op::Claim(user), Answer::Claim(commit)) => {
                if self.claimed.is_some()
                    || commit.seq != self.next_seq()
                    || commit.value != admin_session(user)
                {
                    return false;
                }
                self.claimed = Some(user);
                self.record(
                    Actor::Anonymous,
                    request,
                    AuditAction::InstanceClaimed(user_id(user)),
                );
                true
            }
            (&Op::Account(user), Answer::Account(found)) => self.admin(user) == *found,
            (&Op::SessionOwner(user), Answer::SessionOwner(found)) => self.owner(user) == *found,
            (Op::Audit(cursor), Answer::Audit(result)) => visible_page(&self.audit, cursor, result),
            (Op::Outbox(cursor), Answer::Outbox(result)) => {
                visible_page(&self.outbox, cursor, result)
            }
            _ => false,
        }
    }
}

fn admin_session(user: u64) -> WebSession {
    WebSession {
        id: session_id(user),
        display_hint: [user as u8; 4],
        created_at: time(NOW),
        expires_at: time(NOW + 30 * 24 * 60 * 60),
        last_used_at: Some(time(NOW)),
        client: Some(WebSessionClient::new(
            &format!("Device {user}"),
            Ipv4Addr::new(192, 0, 2, user as u8).into(),
        )),
    }
}

fn visible_page<T: PartialEq>(
    log: &[T],
    cursor: &PageRequest<OutboxSeq>,
    result: &Page<T, OutboxSeq>,
) -> bool {
    // Each modeled mutation writes both rows and no modeled event is pruned,
    // so an exclusive position is also the zero-based start index.
    let start = cursor.after.map_or(0, |seq| seq.get() as usize);
    let end = (start + usize::from(cursor.limit.get())).min(log.len());
    let next = (end < log.len()).then(|| seq(end as i64));
    log.get(start..end) == Some(result.items.as_slice()) && result.next == next
}

fn witness(state: &Model, history: &[Call], used: u16) -> Option<Model> {
    if used.count_ones() as usize == history.len() {
        return Some(state.clone());
    }
    for (index, call) in history.iter().enumerate() {
        let bit = 1 << index;
        if used & bit != 0
            || history
                .iter()
                .enumerate()
                .any(|(i, predecessor)| used & (1 << i) == 0 && predecessor.returned < call.invoked)
        {
            continue;
        }
        let mut next = state.clone();
        if next.accept(&call.value)
            && let Some(valid) = witness(&next, history, used | bit)
        {
            return Some(valid);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(invoked: usize, returned: usize, op: Op, result: Answer) -> Call {
        Call {
            invoked,
            returned,
            value: Observed {
                op,
                result,
                metadata: mutation(invoked as u64),
            },
        }
    }

    #[test]
    fn stale_read_can_overlap_but_cannot_follow_a_completed_write() {
        let write = observation(
            1,
            3,
            Op::Set(0, None, true),
            Answer::Set(Committed {
                value: 1,
                seq: seq(1),
            }),
        );
        let mut read = observation(2, 5, Op::Get(0), Answer::Get(None));
        let mut history = [write, read];
        assert!(witness(&Model::default(), &history, 0).is_some());
        read = observation(4, 5, Op::Get(0), Answer::Get(None));
        history[1] = read;
        assert!(witness(&Model::default(), &history, 0).is_none());
    }

    #[test]
    fn cannot_explain_state_visible_before_its_outbox_row() {
        let write = observation(
            0,
            5,
            Op::Set(0, None, true),
            Answer::Set(Committed {
                value: 1,
                seq: seq(1),
            }),
        );
        let read = observation(
            1,
            2,
            Op::Get(0),
            Answer::Get(Some(Versioned {
                version: 1,
                value: true,
            })),
        );
        let outbox = observation(
            3,
            4,
            Op::Outbox(page(None, 1)),
            Answer::Outbox(Page {
                items: vec![],
                next: None,
            }),
        );
        assert!(witness(&Model::default(), &[write, read, outbox], 0).is_none());
    }

    #[test]
    fn claim_cannot_expose_the_account_before_its_session() {
        let claim = observation(
            0,
            5,
            Op::Claim(1),
            Answer::Claim(Committed {
                value: admin_session(1),
                seq: seq(1),
            }),
        );
        let account = observation(
            1,
            2,
            Op::Account(1),
            Answer::Account(Some((
                user_id(1),
                InstanceRole::Admin,
                AccountStatus::Enabled,
            ))),
        );
        let session = observation(3, 4, Op::SessionOwner(1), Answer::SessionOwner(None));
        let mut history = [claim, account, session];
        assert!(witness(&Model::default(), &history, 0).is_none());

        // An account read followed by a session read can legitimately cross
        // the same atomic commit in the other direction.
        history[1].value.result = Answer::Account(None);
        history[2].value.result = Answer::SessionOwner(Some(user_id(1)));
        assert!(witness(&Model::default(), &history, 0).is_some());
    }
}
