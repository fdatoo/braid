//! Backend-independent M0 database contract tests.
//!
//! Call the runners from backend integration tests. Each factory opens a fresh
//! logical database at its normal schema version, using the supplied clock for
//! domain time. The caller owns any scratch space and the executor. Use the
//! real in-memory adapter as the separate reference for the generated workload.

mod audit;
mod completion;
mod concurrency;
pub mod durability;
mod flags;
mod lifecycle;
mod outbox;
mod pending_password;
mod redemption;
mod sequential;
mod web_sessions;

pub use audit::{d47_password_lockout_audit, m0_privileged_operations_audit};
pub use completion::{ad_5_pending_completion_races, wa_5_pending_completion_checks};
pub use concurrency::{concurrent_m0_operations, concurrent_m0_operations_with_checkpoint};
pub use flags::op_6_flag_snapshots;
pub use lifecycle::{
    ad_5_revoke_races_with_redemption, credential_lifecycle_with_checkpoint,
    wa_5_credential_lifecycle, wa_5_enrollment_session_recheck,
};
pub use outbox::outbox_delivery_storage;
pub use pending_password::{
    pending_password_expired_key_reuse, pending_password_expired_revocation,
    pending_password_sign_in, record_password_denial,
};
pub use redemption::{
    ad_5_competing_passkey_challenge, ad_5_concurrent_invite, ad_5_concurrent_recovery_code,
    ad_5_concurrent_totp_step,
};
pub use sequential::{pbt_m0_operations, pbt_m0_operations_with_checkpoint};
pub use web_sessions::{wa_5_web_session_lifecycle, web_session_lifecycle_with_checkpoint};

use crate::*;
use braid_rt::{Clock, Runtime, broadcast};
use braid_types::{
    Actor, BraidComponent, PendingPasswordId, RecoveryCodeId, RequestId, Timestamp, UserId,
    WebSessionId,
};
use std::{
    net::Ipv4Addr,
    num::{NonZeroU16, NonZeroUsize},
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
};

const NOW: i64 = 1_700_000_000;

/// Independent storage keys for generated and crash-test workloads. These
/// names are never interpreted as inputs in a declared flag snapshot.
pub fn fixture_flag(name: impl Into<String>) -> FlagKey {
    let name = name.into();
    assert!(
        Flag::from_name(&name).is_none(),
        "fixture key is a declared flag"
    );
    FlagKey(name)
}

/// Writer clock passed to the factory. The suite controls its wall time;
/// monotonic time comes from the test runtime.
#[derive(Clone)]
pub struct TestClock {
    wall_micros: Arc<AtomicI64>,
    monotonic: Arc<dyn Clock>,
}

impl TestClock {
    fn new(rt: &impl Runtime) -> Self {
        Self {
            wall_micros: Arc::new(AtomicI64::new(time(NOW).as_unix_micros())),
            monotonic: Arc::new(rt.clone()),
        }
    }

    fn set(&self, seconds: i64) {
        self.set_time(time(seconds));
    }

    fn set_time(&self, timestamp: Timestamp) {
        self.wall_micros
            .store(timestamp.as_unix_micros(), Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_micros(self.wall_micros.load(Ordering::SeqCst))
    }

    fn monotonic_micros(&self) -> u64 {
        self.monotonic.monotonic_micros()
    }
}

// SplitMix64. The workload stream is separate from runtime scheduling and
// never used for credentials outside these fixtures.
struct Seed(u64);

impl Seed {
    fn pick(&mut self, count: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % count as u64) as usize
    }

    fn shuffle<T>(&mut self, values: &mut [T]) {
        for index in (1..values.len()).rev() {
            values.swap(index, self.pick(index + 1));
        }
    }
}

fn time(seconds: i64) -> Timestamp {
    Timestamp::from_unix_micros(seconds * 1_000_000)
}

/// Comparable state for the crash checkpoints in the M0 suites. The output
/// contains only fixture data and is local to the test run, not a wire format.
pub async fn crash_checkpoint_view(db: &impl Db) -> String {
    use std::fmt::Write as _;

    fn owned<T: std::fmt::Debug>(result: Result<T, DbError>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(DbError::NotFound) => None,
            Err(error) => panic!("checking owner state: {error:?}"),
        }
    }

    let mut view = String::new();
    macro_rules! capture {
        ($value:expr) => {
            writeln!(&mut view, "{:?}", $value).unwrap()
        };
    }
    capture!(db.is_claimed().await.unwrap());
    capture!(db.setup_token_metadata().await.unwrap());
    capture!(db.list_invites(page(None, 50)).await.unwrap());
    capture!(db.instance_settings().await.unwrap());
    for flag in ["conformance-alpha", "conformance-beta"] {
        capture!(db.feature_flag(fixture_flag(flag)).await.unwrap());
    }
    for consumer in 0..3 {
        let id = SubscriberId::new(format!("worker-{consumer}")).unwrap();
        capture!(db.subscriber_cursor(&id).await.unwrap());
    }
    for id in 1..=5 {
        for key in [login(id), alias(id)] {
            capture!(db.lookup_login(&key).await.unwrap().map(|login| (
                login.user,
                login.password.as_phc().to_owned(),
                login.totp.map(|secret| secret.as_ciphertext().to_vec())
            )));
        }
        let owner = user_id(id);
        capture!(owned(db.list_web_sessions(owner, page(None, 50)).await));
        capture!(owned(db.list_recovery_codes(owner, page(None, 50)).await));
        capture!(owned(
            db.list_pending_passwords(owner, page(None, 50)).await
        ));
        for source in 1..=4 {
            capture!(db.password_status(&attempt(id, source)).await.unwrap());
        }
    }
    capture!(db.password_status(&attempt(999, 1)).await.unwrap());
    capture!(audit_since(db, None).await);
    capture!(outbox_since(db, None).await);
    view
}

fn entropy(id: u64) -> [u8; 10] {
    let mut bytes = [0; 10];
    bytes[2..].copy_from_slice(&id.to_be_bytes());
    bytes
}

fn request(id: u64) -> Request {
    Request {
        id: RequestId::from_timestamp(time(NOW), entropy(id)).unwrap(),
    }
}

fn user_id(id: u64) -> UserId {
    UserId::from_timestamp(time(NOW), entropy(id)).unwrap()
}

fn session_id(id: u64) -> WebSessionId {
    WebSessionId::from_timestamp(time(NOW), entropy(id)).unwrap()
}

fn mutation(id: u64) -> Mutation {
    Mutation {
        actor: Actor::Braid {
            component: BraidComponent::Settings,
        },
        request: request(id),
    }
}

fn admin_mutation(id: u64) -> Mutation {
    Mutation {
        actor: Actor::User { user: user_id(1) },
        request: request(id),
    }
}

fn login(id: u64) -> LoginKey {
    LoginKey::new(&format!("user-{id}")).unwrap()
}

fn alias(id: u64) -> LoginKey {
    LoginKey::new(&format!("user-{id}@example.test")).unwrap()
}

fn new_user(id: u64) -> NewUser {
    NewUser {
        id: user_id(id),
        username: login(id),
        email: Some(alias(id)),
        password: password(id),
    }
}

fn password(value: u64) -> PasswordHash {
    PasswordHash::from_phc(format!("opaque fixture {value}"))
}

fn session_hash(id: u64) -> WebSessionHash {
    let mut hash = [0; 32];
    hash[..8].copy_from_slice(&id.to_be_bytes());
    WebSessionHash::from_bytes(hash)
}

fn session(id: u64) -> NewWebSession {
    NewWebSession {
        id: session_id(id),
        hash: session_hash(id),
        display_hint: [id as u8; 4],
        client: WebSessionClient::new(
            &format!("Device {id}"),
            Ipv4Addr::new(192, 0, 2, id as u8).into(),
        ),
    }
}

fn attempt(user: u64, source: u8) -> PasswordAttempt {
    PasswordAttempt::new(login(user), Ipv4Addr::new(192, 0, 2, source).into())
}

fn proof(user: u64, version: u64, source: u8, until: i64) -> PasswordProof {
    PasswordProof {
        user: user_id(user),
        auth_version: version,
        attempt: attempt(user, source),
        expires_at: time(until),
    }
}

fn totp(step: u64) -> VerifiedTotpStep {
    VerifiedTotpStep {
        step,
        valid_from: time(NOW - 1),
        expires_at: time(NOW + 30),
    }
}

fn enrollment() -> TotpEnrollment {
    TotpEnrollment {
        session: session_id(1),
        monotonic_deadline: u64::MAX,
        secret: EncryptedTotpSecret::from_ciphertext(vec![1, 2, 3]),
        confirmed_step: totp(10),
        recovery_codes: vec![recovery_input(1), recovery_input(2)],
    }
}

fn recovery(code: u8) -> RecoveryCodeHash {
    RecoveryCodeHash::from_bytes([code; 32])
}

fn recovery_input(code: u8) -> NewRecoveryCode {
    NewRecoveryCode {
        id: RecoveryCodeId::from_timestamp(time(NOW), entropy(code.into())).unwrap(),
        issued: IssuedCredential {
            hash: recovery(code),
            display_hint: [code; 4],
        },
    }
}

fn setup_token(token: u8) -> SetupTokenHash {
    SetupTokenHash::from_bytes([token; 32])
}

fn setup_issued(token: u8) -> IssuedCredential<SetupTokenHash> {
    IssuedCredential {
        hash: setup_token(token),
        display_hint: [token; 4],
    }
}

fn invite_token(token: u8) -> InviteTokenHash {
    InviteTokenHash::from_bytes([token; 32])
}

fn invite_issued(token: u8) -> IssuedCredential<InviteTokenHash> {
    IssuedCredential {
        hash: invite_token(token),
        display_hint: [token; 4],
    }
}

fn pending_input(id: u64, tag: u8) -> NewPendingPassword {
    NewPendingPassword {
        id: PendingPasswordId::from_timestamp(time(NOW), entropy(id)).unwrap(),
        issued: IssuedCredential {
            hash: PendingPasswordHash::from_bytes([tag; 32]),
            display_hint: [tag; 4],
        },
    }
}

fn pending_presentation(id: u64, source: u8) -> PendingPasswordPresentation {
    let mut digest = [0; 32];
    digest[..8].copy_from_slice(&id.to_be_bytes());
    PendingPasswordPresentation {
        id: PendingPasswordId::from_timestamp(time(NOW), entropy(id)).unwrap(),
        hash: PendingPasswordHash::from_bytes(digest),
        source: Ipv4Addr::new(192, 0, 2, source).into(),
    }
}

fn start_password(
    db: &impl Db,
    id: u64,
    proof: PasswordProof,
) -> impl Future<Output = Result<Committed<PasswordStart>, DbError>> + Send {
    let presented = pending_presentation(id, 1);
    db.begin_password_sign_in(
        request(id),
        proof,
        NewPendingPassword {
            id: presented.id,
            issued: IssuedCredential {
                hash: presented.hash,
                display_hint: [id as u8; 4],
            },
        },
    )
}

fn complete_password(
    db: &impl Db,
    request: Request,
    pending: PendingPasswordPresentation,
    factor: PasswordFactor,
    session: NewWebSession,
) -> impl Future<Output = Result<Committed<SignInOutcome>, DbError>> + Send {
    db.complete_password_sign_in(
        request,
        SignInAttempt::Prepared {
            proof: PasswordCompletion { pending, factor },
            session,
        },
    )
}

fn totp_factor(user: u64, auth_version: u64, step: u64) -> PasswordFactor {
    PasswordFactor::Totp {
        user: user_id(user),
        auth_version,
        step: totp(step),
    }
}

fn seq(position: i64) -> OutboxSeq {
    OutboxSeq::new(position).unwrap()
}

fn page<C>(after: Option<C>, size: u16) -> PageRequest<C> {
    PageRequest {
        after,
        limit: PageLimit::new(size).unwrap(),
    }
}

fn settings(value: u64) -> InstanceSettings {
    InstanceSettings {
        public_url: format!("https://forge-{value}.example.test"),
        ssh_host: format!("ssh-{value}.example.test"),
        ssh_port: NonZeroU16::new(2222).unwrap(),
        content_origin: (value % 2 == 1).then(|| "https://content.example.test".into()),
    }
}

async fn claim(db: &impl Db) {
    db.rotate_setup_token(request(1), setup_issued(1))
        .await
        .unwrap();
    db.create_first_admin(request(2), setup_token(1), new_user(1), session(1))
        .await
        .unwrap();
}

fn audit_row(
    seq: OutboxSeq,
    id: u64,
    actor: Actor,
    action: AuditAction,
    result: AuditResult,
) -> AuditEntry {
    AuditEntry {
        seq,
        request: request(id),
        recorded_at: time(NOW),
        actor,
        action,
        result,
    }
}

fn denied_row(seq: OutboxSeq, id: u64, method: SignInMethod) -> AuditEntry {
    audit_row(
        seq,
        id,
        Actor::Anonymous,
        AuditAction::SignInDenied(method),
        AuditResult::Denied,
    )
}

async fn assert_changes(db: &impl Db, anchor: OutboxSeq, mut expected: Vec<AuditEntry>) {
    expected.sort_by_key(|entry| entry.seq);
    assert_eq!(audit_since(db, Some(anchor)).await, expected);
    let events: Vec<_> = expected
        .into_iter()
        .map(|entry| OutboxEvent {
            seq: entry.seq,
            actor: entry.actor,
            kind: OutboxKind::Change(entry.action),
        })
        .collect();
    assert_eq!(outbox_since(db, Some(anchor)).await, events);
}

async fn outbox_since(db: &impl Db, mut after: Option<OutboxSeq>) -> Vec<OutboxEvent> {
    let mut out = Vec::new();
    loop {
        let result = db.read_outbox(page(after, 7)).await.unwrap();
        assert!(result.items.len() <= 7, "outbox page exceeds the limit");
        let has_items = !result.items.is_empty();
        for event in result.items {
            let previous = after.map_or(0, OutboxSeq::get);
            assert_eq!(event.seq.get(), previous + 1, "outbox is not gapless");
            after = Some(event.seq);
            out.push(event);
        }
        match result.next {
            None => return out,
            Some(next) => assert_eq!(Some(next), after.filter(|_| has_items)),
        }
    }
}

async fn audit_since(db: &impl Db, mut after: Option<OutboxSeq>) -> Vec<AuditEntry> {
    let mut out = Vec::new();
    loop {
        let result = db.list_audit(page(after, 5)).await.unwrap();
        assert!(result.items.len() <= 5, "audit page exceeds the limit");
        let has_items = !result.items.is_empty();
        for entry in result.items {
            assert!(Some(entry.seq) > after, "audit is not in sequence order");
            after = Some(entry.seq);
            out.push(entry);
        }
        match result.next {
            None => return out,
            Some(next) => assert_eq!(Some(next), after.filter(|_| has_items)),
        }
    }
}

/// Spawn all tasks before opening the start gate. Tasks can run several
/// recorded calls in order to observe partial visibility during a write.
async fn start_together<F: Future<Output: Send> + Send + 'static>(
    rt: &impl Runtime,
    tasks: impl IntoIterator<Item = F>,
) -> Vec<F::Output> {
    let start = broadcast::channel(NonZeroUsize::MIN);
    let handles: Vec<_> = tasks
        .into_iter()
        .map(|task| {
            let mut wait = start.subscribe();
            rt.spawn(async move {
                wait.recv().await.unwrap();
                task.await
            })
        })
        .collect();
    assert!(start.publish(()));
    let mut history = Vec::with_capacity(handles.len());
    for handle in handles {
        history.push(handle.join().await.unwrap());
    }
    history
}
