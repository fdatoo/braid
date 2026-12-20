//! Observable behavior of the reference adapter and its simulator hooks.

use braid_db::conformance::fixture_flag;
use braid_db::*;
use braid_db_mem::MemDb;
use braid_rt::{Clock, Duration, Runtime};
use braid_types::{
    Actor, BraidComponent, PendingPasswordId, RecoveryCodeId, RequestId, Timestamp, UserId,
    WebSessionId,
};
use rt_sim::{Simulation, Step};
use std::{
    net::IpAddr,
    pin::pin,
    sync::{
        Arc, Barrier,
        atomic::{AtomicI64, Ordering},
    },
    task::{Context, Poll, Waker},
};

fn run<T>(operation: impl Future<Output = Result<T, DbError>>) -> Result<T, DbError> {
    match pin!(operation).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("the reference database must not suspend"),
    }
}

fn time(seconds: i64) -> Timestamp {
    Timestamp::from_unix_micros(seconds * 1_000_000)
}

#[derive(Clone)]
struct TestClock(Arc<AtomicI64>);

impl TestClock {
    fn set(&self, seconds: i64) {
        self.0.store(seconds, Ordering::Relaxed);
    }
}

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        time(self.0.load(Ordering::Relaxed))
    }

    fn monotonic_micros(&self) -> u64 {
        0
    }
}

fn database() -> (MemDb, TestClock) {
    let clock = TestClock(Arc::new(AtomicI64::new(100)));
    (MemDb::new(clock.clone()), clock)
}

fn request() -> Request {
    Request {
        id: RequestId::from_timestamp(time(100), [0; 10]).unwrap(),
    }
}

fn mutation() -> Mutation {
    Mutation {
        actor: Actor::User { user: user_id(1) },
        request: request(),
    }
}

fn user_id(id: u8) -> UserId {
    UserId::from_timestamp(time(100), [id; 10]).unwrap()
}

fn login(name: &str) -> LoginKey {
    LoginKey::new(name).unwrap()
}

fn new_user(id: u8, username: &str, email: Option<&str>) -> NewUser {
    NewUser {
        id: user_id(id),
        username: login(username),
        email: email.map(login),
        password: PasswordHash::from_phc("fixture".into()),
    }
}

fn token(id: u8) -> SetupTokenHash {
    SetupTokenHash::from_bytes([id; 32])
}

fn setup(id: u8) -> IssuedCredential<SetupTokenHash> {
    IssuedCredential {
        hash: token(id),
        display_hint: [id; 4],
    }
}

fn session_id(id: u8) -> WebSessionId {
    WebSessionId::from_timestamp(time(100), [id; 10]).unwrap()
}

fn session_hash(id: u8) -> WebSessionHash {
    WebSessionHash::from_bytes([id; 32])
}

fn session(id: u8) -> NewWebSession {
    NewWebSession {
        id: session_id(id),
        hash: session_hash(id),
        display_hint: [id; 4],
        client: WebSessionClient::new("Test browser", "192.0.2.10".parse().unwrap()),
    }
}

fn seq(position: i64) -> OutboxSeq {
    OutboxSeq::new(position).unwrap()
}

fn page<C>(after: Option<C>, limit: u16) -> PageRequest<C> {
    PageRequest {
        after,
        limit: PageLimit::new(limit).unwrap(),
    }
}

fn log(db: &MemDb) -> Vec<OutboxEvent> {
    run(db.read_outbox(page(None, 100))).unwrap().items
}

fn audit(db: &MemDb) -> Vec<AuditEntry> {
    run(db.list_audit(page(None, 100))).unwrap().items
}

fn claim(db: &MemDb) -> Committed<WebSession> {
    run(db.create_first_admin(
        request(),
        token(2),
        new_user(1, "admin", Some("admin@example.org")),
        session(1),
    ))
    .unwrap()
}

fn claimed() -> (MemDb, TestClock) {
    let (db, clock) = database();
    run(db.rotate_setup_token(request(), setup(2))).unwrap();
    claim(&db);
    (db, clock)
}

fn attempt(name: &str, address: &str) -> PasswordAttempt {
    PasswordAttempt::new(login(name), address.parse().unwrap())
}

fn proof(db: &MemDb, attempt: PasswordAttempt) -> PasswordProof {
    let user = run(db.lookup_login(attempt.login())).unwrap().unwrap().user;
    PasswordProof {
        user: user.id,
        auth_version: user.auth_version,
        attempt,
        expires_at: time(200),
    }
}

fn enroll(db: &MemDb) {
    let auth_version = account(db, "admin").auth_version;
    run(db.enroll_totp(
        mutation(),
        user_id(1),
        auth_version,
        TotpEnrollment {
            session: session_id(1),
            monotonic_deadline: u64::MAX,
            secret: EncryptedTotpSecret::from_ciphertext(vec![3]),
            confirmed_step: step(3, 90, 120),
            recovery_codes: vec![NewRecoveryCode {
                id: RecoveryCodeId::from_timestamp(time(100), [4; 10]).unwrap(),
                issued: IssuedCredential {
                    hash: RecoveryCodeHash::from_bytes([4; 32]),
                    display_hint: [4; 4],
                },
            }],
        },
    ))
    .unwrap();
}

fn account(db: &MemDb, name: &str) -> User {
    run(db.lookup_login(&login(name))).unwrap().unwrap().user
}

fn step(step: u64, start: i64, end: i64) -> VerifiedTotpStep {
    VerifiedTotpStep {
        step,
        valid_from: time(start),
        expires_at: time(end),
    }
}

fn authenticated(db: &MemDb, id: u8) -> Option<User> {
    run(db.lookup_web_session(session_id(id), &session_hash(id))).unwrap()
}

#[test]
fn wa_5_bulk_web_session_revoke_rolls_back_at_commit() {
    let (db, _) = claimed();
    let proof = proof(&db, attempt("admin", "192.0.2.1"));
    let source = proof.attempt.source();
    assert_eq!(
        run(db.begin_password_sign_in(request(), proof, pending(2)))
            .unwrap()
            .value,
        PasswordStart::Pending
    );
    let grant = run(db.complete_password_sign_in(
        request(),
        completion(2, source, PasswordFactor::PasswordOnly, 2),
    ))
    .unwrap();
    assert!(matches!(grant.value, SignInOutcome::Granted(_)));
    let before = (audit(&db), log(&db));
    db.fail_next_transaction().unwrap();
    // A recent lookup must not consume the pending writer fault.
    assert!(authenticated(&db, 1).is_some());
    assert!(matches!(
        run(db.revoke_other_web_sessions(mutation(), session_id(1))),
        Err(DbError::Storage(_))
    ));
    assert_eq!((audit(&db), log(&db)), before);
    assert!(authenticated(&db, 2).is_some());
}

fn check_denial(db: &MemDb, method: SignInMethod, position: i64, recorded_at: Timestamp) {
    check_anonymous_event(
        db,
        AuditAction::SignInDenied(method),
        AuditResult::Denied,
        seq(position),
        recorded_at,
    );
}

fn check_anonymous_event(
    db: &MemDb,
    action: AuditAction,
    result: AuditResult,
    seq: OutboxSeq,
    recorded_at: Timestamp,
) {
    assert_eq!(
        audit(db).last().unwrap(),
        &AuditEntry {
            seq,
            request: request(),
            recorded_at,
            actor: Actor::Anonymous,
            action: action.clone(),
            result,
        },
    );
    assert_eq!(
        log(db).last().unwrap(),
        &OutboxEvent {
            seq,
            actor: Actor::Anonymous,
            kind: OutboxKind::Change(action),
        },
    );
}

fn pending(id: u8) -> NewPendingPassword {
    NewPendingPassword {
        id: PendingPasswordId::from_timestamp(time(100), [id; 10]).unwrap(),
        issued: IssuedCredential {
            hash: PendingPasswordHash::from_bytes([id; 32]),
            display_hint: [id; 4],
        },
    }
}

fn completion(
    id: u8,
    source: IpAddr,
    factor: PasswordFactor,
    session_id: u8,
) -> SignInAttempt<PasswordCompletion> {
    let pending = pending(id);
    SignInAttempt::Prepared {
        proof: PasswordCompletion {
            pending: PendingPasswordPresentation {
                id: pending.id,
                hash: pending.issued.hash,
                source,
            },
            factor,
        },
        session: session(session_id),
    }
}

fn totp_factor(auth_version: u64) -> PasswordFactor {
    PasswordFactor::Totp {
        user: user_id(1),
        auth_version,
        step: step(4, 100, 130),
    }
}

#[test]
fn password_start_is_atomic_and_does_not_grant_or_clear_failures() {
    for with_totp in [false, true] {
        let (db, clock) = claimed();
        if with_totp {
            enroll(&db);
        }
        let pair = attempt("admin@example.org", "192.0.2.1");
        let start = || db.begin_password_sign_in(request(), proof(&db, pair.clone()), pending(1));
        let failure = run(db.record_password_failure(request(), pair.clone())).unwrap();
        let user = account(&db, "admin");
        let sessions = run(db.list_web_sessions(user.id, page(None, 10))).unwrap();
        let before = log(&db);
        let audit_before = audit(&db);
        let queued = start();
        clock.set(120);

        db.fail_next_transaction().unwrap();
        assert!(matches!(run(queued), Err(DbError::Storage(_))));
        assert_eq!(log(&db), before);
        assert_eq!(audit(&db), audit_before);

        let accepted = run(start()).unwrap();
        assert_eq!(accepted.value, PasswordStart::Pending);
        assert_eq!(accepted.seq.get(), failure.seq.get() + 1);
        check_anonymous_event(
            &db,
            AuditAction::PasswordAccepted(user.id),
            AuditResult::Applied,
            accepted.seq,
            time(120),
        );
        let after = log(&db);
        let audit_after = audit(&db);
        assert!(matches!(run(start()), Err(DbError::Conflict)));
        assert_eq!(log(&db), after);
        assert_eq!(audit(&db), audit_after);
        assert_eq!(account(&db, "admin"), user);
        assert_eq!(
            run(db.list_web_sessions(user.id, page(None, 10))).unwrap(),
            sessions
        );
        assert_eq!(
            run(db.password_status(&pair)).unwrap(),
            PasswordStatus::Ready { remaining: 4 }
        );
    }
}

#[test]
fn d47_password_start_rechecks_the_live_pause_without_extending_it() {
    let (db, clock) = claimed();
    let pair = attempt("admin", "192.0.2.1");
    let start = || db.begin_password_sign_in(request(), proof(&db, pair.clone()), pending(1));
    let queued = start();
    for _ in 0..5 {
        run(db.record_password_failure(request(), pair.clone())).unwrap();
    }
    clock.set(120);
    let until = time(1000);
    db.fail_next_transaction().unwrap();
    assert!(matches!(run(queued), Err(DbError::Storage(_))));
    assert_eq!(log(&db).len(), 7);
    assert_eq!(audit(&db).len(), 7);
    let paused = run(start()).unwrap();
    assert_eq!(paused.value, PasswordStart::PasswordPaused { until });
    check_denial(&db, SignInMethod::Password, 8, time(120));
    assert_eq!(
        run(db.password_status(&pair)).unwrap(),
        PasswordStatus::Paused { until }
    );

    let other_source = proof(&db, attempt("admin", "192.0.2.2"));
    assert_eq!(
        run(db.begin_password_sign_in(request(), other_source, pending(1)))
            .unwrap()
            .value,
        PasswordStart::Pending
    );
    clock.set(1000);
    let mut fresh = proof(&db, pair);
    fresh.expires_at = time(1010);
    assert_eq!(
        run(db.begin_password_sign_in(request(), fresh, pending(2)))
            .unwrap()
            .value,
        PasswordStart::Pending
    );
}

#[test]
fn password_start_rejects_expired_stale_wrong_owner_and_disabled_proofs() {
    let (db, clock) = claimed();
    let admin = attempt("admin", "192.0.2.1");
    let start = |proof| db.begin_password_sign_in(request(), proof, pending(1));

    let expiry = start(proof(&db, admin.clone()));
    clock.set(200);
    assert_eq!(run(expiry).unwrap().value, PasswordStart::Rejected);
    check_denial(&db, SignInMethod::Password, 3, time(200));
    clock.set(120);

    let stale = proof(&db, admin.clone());
    let queued = start(proof(&db, admin.clone()));
    run(db.set_password(
        mutation(),
        stale.user,
        stale.auth_version,
        PasswordHash::from_phc("new".into()),
    ))
    .unwrap();
    assert_eq!(run(queued).unwrap().value, PasswordStart::Rejected);
    check_denial(&db, SignInMethod::Password, 5, time(120));

    run(db.create_user(mutation(), new_user(2, "member", None))).unwrap();
    let mut wrong_owner = proof(&db, admin.clone());
    wrong_owner.attempt = attempt("member", "192.0.2.1");
    assert_eq!(
        run(start(wrong_owner)).unwrap().value,
        PasswordStart::Rejected
    );
    check_denial(&db, SignInMethod::Password, 7, time(120));

    run(db.disable_user(mutation(), user_id(1))).unwrap();
    assert_eq!(
        run(start(proof(&db, admin))).unwrap().value,
        PasswordStart::Rejected
    );
    check_denial(&db, SignInMethod::Password, 9, time(120));
    let member = proof(&db, attempt("member", "192.0.2.1"));
    assert_eq!(run(start(member)).unwrap().value, PasswordStart::Pending);
}

#[test]
fn password_start_prunes_expired_pending_rows_on_commit() {
    let (db, clock) = claimed();
    let pair = attempt("admin", "192.0.2.1");
    let start = |id, expiry| {
        let mut proof = proof(&db, pair.clone());
        proof.expires_at = time(expiry);
        run(db.begin_password_sign_in(request(), proof, pending(id)))
    };
    assert_eq!(start(1, 110).unwrap().value, PasswordStart::Pending);
    assert_eq!(start(2, 115).unwrap().value, PasswordStart::Pending);
    assert_eq!(start(3, 200).unwrap().value, PasswordStart::Pending);

    clock.set(115);
    db.fail_next_transaction().unwrap();
    assert!(matches!(start(2, 200), Err(DbError::Storage(_))));
    clock.set(100);
    assert!(matches!(start(1, 200), Err(DbError::Conflict)));
    assert!(matches!(start(2, 200), Err(DbError::Conflict)));

    clock.set(115);
    assert_eq!(start(2, 200).unwrap().value, PasswordStart::Pending);
    clock.set(100);
    assert_eq!(start(1, 200).unwrap().value, PasswordStart::Pending);
    assert!(matches!(start(2, 200), Err(DbError::Conflict)));
    assert!(matches!(start(3, 200), Err(DbError::Conflict)));
}

#[test]
fn simulated_restart_uses_the_new_clock_and_isolates_old_database_handles() {
    let mut sim = Simulation::new(42);
    sim.jump_wall(time(100).as_unix_micros());
    let old_clock = sim.runtime();
    let db = MemDb::new(old_clock.clone());
    run(db.rotate_setup_token(request(), setup(2))).unwrap();
    let expires_at = claim(&db).value.expires_at;
    assert!(authenticated(&db, 1).is_some());
    sim.jump_wall(expires_at.as_unix_micros() - old_clock.now().as_unix_micros());

    let stale = db.clone();
    sim.crash_and_restart(move |new_clock| {
        let recovered = db.crash_and_restart(new_clock.clone()).unwrap();
        async move {
            assert_eq!(old_clock.now(), time(0));
            assert_eq!(new_clock.now(), expires_at);
            assert_eq!(audit(&recovered)[1].recorded_at, time(100));
            assert!(authenticated(&recovered, 1).is_none());

            // A stale handle kept by the harness can only change its abandoned state.
            let _ = stale
                .set_feature_flag(mutation(), fixture_flag("stale"), None, true)
                .await;
            assert!(
                recovered
                    .feature_flag(fixture_flag("stale"))
                    .await
                    .unwrap()
                    .is_none()
            );
            let committed = recovered
                .set_feature_flag(mutation(), fixture_flag("live"), None, true)
                .await
                .unwrap();
            assert_eq!(committed.seq, seq(3));
            assert_eq!(audit(&recovered)[2].recorded_at, expires_at);
            assert!(
                stale
                    .feature_flag(fixture_flag("live"))
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    });
    assert_eq!(sim.step(), Step::Polled);
    assert_eq!(sim.step(), Step::Complete);
}

#[test]
fn d48_crash_rotation_claim_and_session_share_commit_boundaries() {
    let (db, clock) = database();
    assert_eq!(
        run(db.rotate_setup_token(request(), setup(1))).unwrap().seq,
        seq(1)
    );
    let db = db.crash_and_restart(clock.clone()).unwrap();
    assert_eq!(
        run(db.rotate_setup_token(request(), setup(2))).unwrap().seq,
        seq(2)
    );
    assert!(matches!(
        run(db.create_first_admin(request(), token(1), new_user(1, "admin", None), session(1))),
        Err(DbError::AuthenticationRejected)
    ));
    db.fail_next_transaction().unwrap();
    assert!(matches!(
        run(db.create_first_admin(request(), token(2), new_user(1, "admin", None), session(1))),
        Err(DbError::Storage(_))
    ));
    let db = db.crash_and_restart(clock.clone()).unwrap();
    assert!(!run(db.is_claimed()).unwrap());
    assert!(run(db.lookup_login(&login("admin"))).unwrap().is_none());
    assert!(authenticated(&db, 1).is_none());
    assert_eq!(log(&db).len(), 2);
    assert_eq!(audit(&db).len(), 2);

    clock.set(121);
    let committed = claim(&db);
    assert_eq!(committed.seq, seq(3));
    assert_eq!(committed.value.created_at, time(121));
    assert_eq!(committed.value.expires_at, time(2_592_121));
    let db = db.crash_and_restart(clock).unwrap();
    assert!(run(db.is_claimed()).unwrap());
    let user = authenticated(&db, 1).unwrap();
    assert_eq!(user.role, InstanceRole::Admin);
    assert!(matches!(
        run(db.rotate_setup_token(request(), setup(3))),
        Err(DbError::Conflict)
    ));
    let audit = audit(&db);
    assert_eq!(
        audit[0].actor,
        Actor::Braid {
            component: BraidComponent::Settings
        }
    );
    assert_eq!(audit[2].action, AuditAction::InstanceClaimed(user.id));
    assert_eq!(audit[2].actor, Actor::Anonymous);
    assert_eq!(audit[2].recorded_at, time(121));
    assert_eq!(
        log(&db).iter().map(|event| event.seq).collect::<Vec<_>>(),
        [seq(1), seq(2), seq(3)]
    );
}

#[test]
fn ad_5_totp_and_recovery_are_spent_only_by_a_committed_grant() {
    let (db, _) = claimed();
    enroll(&db);
    let pair = attempt("admin", "192.0.2.1");
    let other = attempt("admin", "192.0.2.2");
    for bucket in [&pair, &other] {
        run(db.record_password_failure(request(), bucket.clone())).unwrap();
    }
    let auth_version = account(&db, "admin").auth_version;
    for id in 2..=5 {
        assert_eq!(
            run(db.begin_password_sign_in(request(), proof(&db, pair.clone()), pending(id)))
                .unwrap()
                .value,
            PasswordStart::Pending
        );
    }
    let before = log(&db);
    let anchor = before.last().unwrap().seq.get();
    let audit_before = audit(&db);
    let rows = || {
        run(db.list_pending_passwords(user_id(1), page(None, 10)))
            .unwrap()
            .items
    };
    let pending_before = rows();
    let totp = |id| {
        run(db.complete_password_sign_in(
            request(),
            completion(id, pair.source(), totp_factor(auth_version), id),
        ))
    };
    let recovery = |id| {
        run(db.complete_password_sign_in(
            request(),
            completion(
                id,
                pair.source(),
                PasswordFactor::RecoveryCode(RecoveryCodeHash::from_bytes([4; 32])),
                id,
            ),
        ))
    };
    db.fail_next_transaction().unwrap();
    assert!(matches!(totp(2), Err(DbError::Storage(_))));
    db.fail_next_transaction().unwrap();
    assert!(matches!(recovery(3), Err(DbError::Storage(_))));
    assert_eq!(log(&db), before);
    assert_eq!(audit(&db), audit_before);
    assert_eq!(rows(), pending_before);
    assert_eq!(
        run(db.password_status(&pair)).unwrap(),
        PasswordStatus::Ready { remaining: 4 }
    );
    assert!(authenticated(&db, 2).is_none());
    assert!(authenticated(&db, 3).is_none());

    let grant = totp(2).unwrap();
    assert_eq!(grant.seq, seq(anchor + 1));
    assert!(matches!(grant.value, SignInOutcome::Granted(_)));
    let grant = recovery(3).unwrap();
    assert_eq!(grant.seq, seq(anchor + 2));
    assert!(matches!(grant.value, SignInOutcome::Granted(_)));
    assert_eq!(totp(4).unwrap().value, SignInOutcome::Rejected);
    check_denial(&db, SignInMethod::Totp, anchor + 3, time(100));
    assert_eq!(recovery(5).unwrap().value, SignInOutcome::Rejected);
    check_denial(&db, SignInMethod::RecoveryCode, anchor + 4, time(100));
    assert_eq!(
        run(db.password_status(&pair)).unwrap(),
        PasswordStatus::Ready { remaining: 5 }
    );
    assert_eq!(
        run(db.password_status(&other)).unwrap(),
        PasswordStatus::Ready { remaining: 4 }
    );
}

#[test]
fn ad_5_simulated_pending_grant_recovers_before_and_after_commit() {
    for committed in [false, true] {
        let mut sim = Simulation::new(41);
        sim.jump_wall(time(100).as_unix_micros());
        let rt = sim.runtime();
        let db = MemDb::new(rt.clone());
        run(db.rotate_setup_token(request(), setup(2))).unwrap();
        claim(&db);
        enroll(&db);
        let pair = attempt("admin", "192.0.2.1");
        run(db.record_password_failure(request(), pair.clone())).unwrap();
        let started =
            run(db.begin_password_sign_in(request(), proof(&db, pair.clone()), pending(2)))
                .unwrap();
        assert_eq!(started.value, PasswordStart::Pending);
        let source = pair.source();
        let prepared = move || {
            completion(
                2,
                source,
                PasswordFactor::RecoveryCode(RecoveryCodeHash::from_bytes([4; 32])),
                2,
            )
        };
        let writer = db.clone();
        let worker = rt.clone();
        let (reply, mut receive) = braid_rt::oneshot::channel();
        if !committed {
            db.fail_next_transaction().unwrap();
        }
        rt.spawn_detached(async move {
            let outcome = writer
                .complete_password_sign_in(request(), prepared())
                .await;
            assert_eq!(outcome.is_ok(), committed);
            worker.sleep(Duration::from_secs(1)).await;
            let _ = reply.send(outcome);
        });
        assert_eq!(sim.step(), Step::Polled);
        assert!(matches!(receive.try_recv(), Ok(None)));
        sim.crash_and_restart(|clock| async move {
            let recovered = db.crash_and_restart(clock).unwrap();
            assert_eq!(authenticated(&recovered, 2).is_some(), committed);
            let owner = user_id(1);
            assert_eq!(
                run(recovered.list_pending_passwords(owner, page(None, 2)))
                    .unwrap()
                    .items
                    .is_empty(),
                committed
            );
            assert_eq!(
                run(recovered.list_recovery_codes(owner, page(None, 2)))
                    .unwrap()
                    .items
                    .is_empty(),
                committed
            );
            assert_eq!(
                run(recovered.password_status(&pair)).unwrap(),
                PasswordStatus::Ready {
                    remaining: if committed { 5 } else { 4 }
                }
            );
            let audit = run(recovered.list_audit(page(Some(started.seq), 2)))
                .unwrap()
                .items;
            let outbox = run(recovered.read_outbox(page(Some(started.seq), 2)))
                .unwrap()
                .items;
            assert_eq!(audit.len(), usize::from(committed));
            assert_eq!(outbox.len(), audit.len());
            if committed {
                assert_eq!(audit[0].action, AuditAction::SignedIn(owner, session_id(2)));
                assert_eq!(outbox[0].kind, OutboxKind::Change(audit[0].action.clone()));
            }
            let retry = run(recovered.complete_password_sign_in(request(), prepared())).unwrap();
            if committed {
                assert_eq!(retry.value, SignInOutcome::Rejected);
            } else {
                assert!(matches!(retry.value, SignInOutcome::Granted(_)));
            }
        });
        assert_eq!(sim.step(), Step::Polled);
        assert_eq!(sim.step(), Step::Complete);
        assert!(receive.try_recv().is_err());
    }
}

#[test]
fn ad_5_invite_can_be_retried_after_abort_but_only_one_concurrent_claim_commits() {
    let (db, clock) = claimed();
    let selector = InviteSelector([7; 16]);
    let token = || InviteTokenHash::from_bytes([7; 32]);
    let issued = || IssuedCredential {
        hash: token(),
        display_hint: [7; 4],
    };
    run(db.issue_invite(mutation(), selector, issued(), time(110))).unwrap();
    db.fail_next_transaction().unwrap();
    assert!(matches!(
        run(db.revoke_invite(mutation(), selector)),
        Err(DbError::Storage(_))
    ));
    assert_eq!(
        run(db.list_invites(page(None, 1))).unwrap().items[0].selector,
        selector
    );

    assert!(matches!(
        run(db.redeem_invite(
            request(),
            selector,
            InviteTokenHash::from_bytes([8; 32]),
            new_user(2, "member", None),
        )),
        Err(DbError::AuthenticationRejected)
    ));
    assert!(matches!(
        run(db.redeem_invite(
            request(),
            selector,
            token(),
            new_user(2, "admin@example.org", None)
        )),
        Err(DbError::Conflict)
    ));
    db.fail_next_transaction().unwrap();
    assert!(matches!(
        run(db.redeem_invite(request(), selector, token(), new_user(2, "member", None))),
        Err(DbError::Storage(_))
    ));
    assert!(run(db.lookup_login(&login("member"))).unwrap().is_none());
    assert_eq!(log(&db).len(), 3);
    assert_eq!(audit(&db).len(), 3);

    let db = db.crash_and_restart(clock.clone()).unwrap();
    let start = Barrier::new(2);
    let redeem = |id, name| {
        start.wait();
        run(db.redeem_invite(request(), selector, token(), new_user(id, name, None)))
    };
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| redeem(2, "member"));
        let second = redeem(3, "other");
        (first.join().unwrap(), second)
    });
    let winner = match (first, second) {
        (Ok(winner), Err(DbError::AuthenticationRejected))
        | (Err(DbError::AuthenticationRejected), Ok(winner)) => winner,
        outcomes => panic!("expected one committed invite redemption: {outcomes:?}"),
    };
    assert_eq!(winner.value.role, InstanceRole::Member);
    assert_eq!(winner.seq, seq(4));
    let db = db.crash_and_restart(clock).unwrap();
    let audit = audit(&db);
    assert_eq!(audit.len(), 4);
    assert_eq!(audit[3].actor, Actor::Anonymous);
    assert_eq!(
        audit[3].action,
        AuditAction::InviteRedeemed(selector, winner.value.id)
    );
    assert!(matches!(
        run(db.issue_invite(mutation(), selector, issued(), time(110))),
        Err(DbError::Conflict)
    ));
}

#[test]
fn wa_5_owner_revocations_roll_back_with_audit_and_outbox() {
    let (db, clock) = claimed();
    enroll(&db);
    let owner = user_id(1);
    let pair = attempt("admin", "192.0.2.1");
    run(db.begin_password_sign_in(request(), proof(&db, pair), pending(1))).unwrap();
    let codes = || {
        run(db.list_recovery_codes(owner, page(None, 2)))
            .unwrap()
            .items
    };
    let pending_rows = || {
        run(db.list_pending_passwords(owner, page(None, 2)))
            .unwrap()
            .items
    };
    let before = (codes(), pending_rows(), audit(&db), log(&db));
    db.fail_next_transaction().unwrap();
    assert!(matches!(
        run(db.revoke_recovery_code(mutation(), owner, before.0[0].id)),
        Err(DbError::Storage(_))
    ));
    db.fail_next_transaction().unwrap();
    assert!(matches!(
        run(db.revoke_pending_password(mutation(), owner, before.1[0].id)),
        Err(DbError::Storage(_))
    ));
    let recovered = db.crash_and_restart(clock).unwrap();
    assert_eq!(
        run(recovered.list_recovery_codes(owner, page(None, 2)))
            .unwrap()
            .items,
        before.0
    );
    assert_eq!(
        run(recovered.list_pending_passwords(owner, page(None, 2)))
            .unwrap()
            .items,
        before.1
    );
    assert_eq!(audit(&recovered), before.2);
    assert_eq!(log(&recovered), before.3);
}

#[test]
fn ad_5_totp_removal_checks_the_writer_window_and_rolls_back_on_failure() {
    let (db, clock) = claimed();
    enroll(&db);
    let before = account(&db, "admin");
    let remove = |step| {
        db.remove_totp(
            mutation(),
            before.id,
            before.auth_version,
            TotpRemovalProof::VerifiedStep(step),
        )
    };
    assert!(matches!(
        run(remove(step(3, 90, 120))),
        Err(DbError::AuthenticationRejected)
    ));
    let queued = remove(step(4, 100, 110));
    clock.set(110);
    assert!(matches!(run(queued), Err(DbError::AuthenticationRejected)));

    let new_step = || step(5, 110, 125);
    db.fail_next_transaction().unwrap();
    assert!(matches!(run(remove(new_step())), Err(DbError::Storage(_))));
    assert_eq!(account(&db, "admin"), before);
    assert_eq!(log(&db).len(), 3);
    assert_eq!(audit(&db).len(), 3);
    assert!(
        run(db.lookup_login(&login("admin")))
            .unwrap()
            .unwrap()
            .totp
            .is_some()
    );
    assert_eq!(run(remove(new_step())).unwrap().seq, seq(4));
    assert!(
        run(db.lookup_login(&login("admin")))
            .unwrap()
            .unwrap()
            .totp
            .is_none()
    );
    assert_ne!(account(&db, "admin").auth_version, before.auth_version);
}

fn register_passkey(db: &MemDb, key: &PasskeyId) {
    let user = account(db, "admin");
    run(db.register_passkey(
        mutation(),
        user.id,
        user.auth_version,
        PasskeyRegistration {
            id: key.clone(),
            name: PasskeyName::new("Hardware key").unwrap(),
            state: PasskeyState::from_bytes(vec![1]),
            session: session(1).id,
            expires_at: time(150),
            monotonic_deadline: u64::MAX,
        },
    ))
    .unwrap();
}

#[test]
fn ad_5_passkey_challenge_state_and_grant_recover_together() {
    let (db, clock) = claimed();
    let key = PasskeyId::from_bytes(vec![1]);
    register_passkey(&db, &key);
    let snapshot = |db: &MemDb| run(db.get_passkey(user_id(1), &key)).unwrap().unwrap();
    let grant = |db: &MemDb, id, challenge, expiry| {
        let prior = snapshot(db);
        run(db.use_passkey(
            request(),
            SignInAttempt::Prepared {
                proof: PasskeyProof {
                    user: user_id(1),
                    auth_version: prior.auth_version,
                    key: key.clone(),
                    key_version: prior.version,
                    challenge_id: [challenge; 32],
                    expires_at: time(expiry),
                    monotonic_deadline: u64::MAX,
                    updated_state: PasskeyState::from_bytes(vec![2]),
                },
                session: session(id),
            },
        ))
    };
    let sign_in = |db: &MemDb, id| grant(db, id, 3, 110);
    let original_version = snapshot(&db).version;
    assert!(matches!(sign_in(&db, 1), Err(DbError::Conflict)));
    db.fail_next_transaction().unwrap();
    assert!(matches!(sign_in(&db, 2), Err(DbError::Storage(_))));
    let db = db.crash_and_restart(clock.clone()).unwrap();
    assert_eq!(snapshot(&db).state.as_bytes(), &[1]);
    assert_eq!(snapshot(&db).version, original_version);
    assert!(authenticated(&db, 2).is_none());
    assert_eq!(log(&db).len(), 3);
    assert_eq!(audit(&db).len(), 3);

    let committed = sign_in(&db, 2).unwrap();
    assert_eq!(committed.seq, seq(4));
    assert!(matches!(committed.value, SignInOutcome::Granted(_)));
    let db = db.crash_and_restart(clock.clone()).unwrap();
    assert_eq!(snapshot(&db).state.as_bytes(), &[2]);
    assert!(snapshot(&db).version > original_version);
    assert!(authenticated(&db, 2).is_some());
    let used_version = snapshot(&db).version;
    run(db.remove_passkey(mutation(), user_id(1), &key)).unwrap();
    register_passkey(&db, &key);
    assert!(snapshot(&db).version > used_version);

    clock.set(110);
    assert_eq!(sign_in(&db, 3).unwrap().value, SignInOutcome::Rejected);
    clock.set(100);
    assert_eq!(sign_in(&db, 3).unwrap().value, SignInOutcome::Rejected);
    check_denial(&db, SignInMethod::Passkey, 8, time(100));
    assert!(authenticated(&db, 3).is_none());
    assert_eq!(snapshot(&db).state.as_bytes(), &[1]);

    db.fail_next_transaction().unwrap();
    assert!(matches!(
        run(db.use_passkey(request(), SignInAttempt::Rejected)),
        Err(DbError::Storage(_))
    ));
    assert_eq!(log(&db).len(), 8);
    assert_eq!(audit(&db).len(), 8);
    assert_eq!(
        run(db.use_passkey(request(), SignInAttempt::Rejected))
            .unwrap()
            .value,
        SignInOutcome::Rejected
    );
    check_denial(&db, SignInMethod::Passkey, 9, time(100));

    clock.set(110);
    assert!(matches!(
        grant(&db, 4, 4, 120).unwrap().value,
        SignInOutcome::Granted(_)
    ));
    let db = db.crash_and_restart(clock.clone()).unwrap();
    clock.set(100);
    assert_eq!(sign_in(&db, 5).unwrap().value, SignInOutcome::Rejected);
    // A different proof at the retired deadline is also behind the floor.
    assert_eq!(
        grant(&db, 5, 5, 110).unwrap().value,
        SignInOutcome::Rejected
    );
    assert!(matches!(
        grant(&db, 5, 6, 111).unwrap().value,
        SignInOutcome::Granted(_)
    ));
}

#[test]
fn ad_6_disable_revokes_sessions_and_refuses_every_grant() {
    let (db, _) = claimed();
    let key = PasskeyId::from_bytes(vec![1]);
    register_passkey(&db, &key);
    let pair = attempt("admin", "192.0.2.1");
    let password = || proof(&db, pair.clone());
    assert_eq!(
        run(db.begin_password_sign_in(request(), password(), pending(2)))
            .unwrap()
            .value,
        PasswordStart::Pending
    );
    let initial = run(db.complete_password_sign_in(
        request(),
        completion(2, pair.source(), PasswordFactor::PasswordOnly, 2),
    ))
    .unwrap();
    assert!(matches!(initial.value, SignInOutcome::Granted(_)));
    enroll(&db);
    db.fail_next_transaction().unwrap();
    assert!(matches!(
        run(db.disable_user(mutation(), user_id(1))),
        Err(DbError::Storage(_))
    ));
    assert_eq!(account(&db, "admin").status, AccountStatus::Enabled);
    assert!(authenticated(&db, 1).is_some());
    assert!(authenticated(&db, 2).is_some());

    let enabled_version = account(&db, "admin").auth_version;
    for id in 3..=5 {
        assert_eq!(
            run(db.begin_password_sign_in(request(), password(), pending(id)))
                .unwrap()
                .value,
            PasswordStart::Pending
        );
    }
    run(db.disable_user(mutation(), user_id(1))).unwrap();
    let disabled = account(&db, "admin");
    assert_eq!(disabled.status, AccountStatus::Disabled);
    assert_ne!(disabled.auth_version, enabled_version);
    // Even a first-factor proof at the disabled account's current version
    // cannot establish a pending sign-in. Pre-existing continuations fail too.
    assert_eq!(
        run(db.begin_password_sign_in(request(), password(), pending(6)))
            .unwrap()
            .value,
        PasswordStart::Rejected
    );
    let denied = [
        run(db.complete_password_sign_in(
            request(),
            completion(3, pair.source(), PasswordFactor::PasswordOnly, 3),
        ))
        .unwrap()
        .value,
        run(db.complete_password_sign_in(
            request(),
            completion(4, pair.source(), totp_factor(enabled_version), 3),
        ))
        .unwrap()
        .value,
        run(db.complete_password_sign_in(
            request(),
            completion(
                5,
                pair.source(),
                PasswordFactor::RecoveryCode(RecoveryCodeHash::from_bytes([4; 32])),
                3,
            ),
        ))
        .unwrap()
        .value,
        run(db.use_passkey(
            request(),
            SignInAttempt::Prepared {
                proof: PasskeyProof {
                    user: disabled.id,
                    auth_version: disabled.auth_version,
                    key_version: run(db.get_passkey(disabled.id, &key))
                        .unwrap()
                        .unwrap()
                        .version,
                    key,
                    challenge_id: [3; 32],
                    expires_at: time(110),
                    monotonic_deadline: u64::MAX,
                    updated_state: PasskeyState::from_bytes(vec![2]),
                },
                session: session(3),
            },
        ))
        .unwrap()
        .value,
    ];
    assert_eq!(denied, [const { SignInOutcome::Rejected }; 4]);
    for id in [1, 2, 3] {
        assert!(authenticated(&db, id).is_none());
    }
    assert!(
        run(db.list_web_sessions(disabled.id, page(None, 10)))
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(account(&db, "admin"), disabled);
}

#[test]
fn d47_paused_password_attempts_audit_without_extending_the_pause() {
    let (db, clock) = claimed();
    let pair = attempt("admin@example.org", "192.0.2.1");
    let unknown = attempt("unknown", "192.0.2.1");
    for (id, expires_at) in [(2, time(1000)), (3, time(1100))] {
        let mut proof = proof(&db, pair.clone());
        proof.expires_at = expires_at;
        assert_eq!(
            run(db.begin_password_sign_in(request(), proof, pending(id)))
                .unwrap()
                .value,
            PasswordStart::Pending
        );
    }
    for remaining in [4, 3, 2, 1] {
        for attempt in [&pair, &unknown] {
            assert_eq!(
                run(db.record_password_failure(request(), attempt.clone()))
                    .unwrap()
                    .value,
                PasswordStatus::Ready { remaining },
            );
        }
    }
    let until = time(1000);
    for attempt in [&pair, &unknown] {
        assert_eq!(
            run(db.record_password_failure(request(), attempt.clone()))
                .unwrap()
                .value,
            PasswordStatus::Paused { until },
        );
    }
    clock.set(105);
    assert_eq!(
        run(db.record_password_failure(request(), pair.clone()))
            .unwrap()
            .value,
        PasswordStatus::Paused { until },
    );
    let rows = audit(&db);
    let failure = rows.last().unwrap();
    assert_eq!(failure.action, AuditAction::PasswordFailure);
    assert_eq!(failure.recorded_at, time(105));
    assert_eq!(failure.result, AuditResult::Denied);
    let sign_in = |id| {
        db.complete_password_sign_in(
            request(),
            completion(id, pair.source(), PasswordFactor::PasswordOnly, 2),
        )
    };
    assert_eq!(
        run(sign_in(3)).unwrap().value,
        SignInOutcome::PasswordPaused { until },
    );
    check_denial(
        &db,
        SignInMethod::Password,
        failure.seq.get() + 1,
        time(105),
    );
    assert!(authenticated(&db, 2).is_none());

    let waiting = sign_in(2);
    clock.set(1000);
    assert_eq!(run(waiting).unwrap().value, SignInOutcome::Rejected);
    check_denial(
        &db,
        SignInMethod::Password,
        failure.seq.get() + 2,
        time(1000),
    );
    assert_eq!(
        run(db.password_status(&pair)).unwrap(),
        PasswordStatus::Ready { remaining: 5 }
    );
    let successful = run(sign_in(3)).unwrap().value;
    assert!(
        matches!(successful, SignInOutcome::Granted(session) if session.created_at == time(1000))
    );
}

#[test]
fn op_6_visibility_and_checkpoints_survive_restart_without_sequence_gaps() {
    let (db, clock) = database();
    let consumer = SubscriberId::new("notifications").unwrap();
    let set =
        |expected, value| run(db.set_feature_flag(mutation(), Flag::Queue.into(), expected, value));
    assert_eq!(set(None, false).unwrap().seq, seq(1));
    let version = run(db.feature_flag(Flag::Queue.into()))
        .unwrap()
        .unwrap()
        .version;
    db.fail_next_transaction().unwrap();
    assert!(matches!(set(Some(version), true), Err(DbError::Storage(_))));
    assert!(!run(db.flag_snapshot()).unwrap().enabled(Flag::Queue));
    assert_eq!(log(&db).len(), 1);
    assert_eq!(audit(&db).len(), 1);
    assert_eq!(set(Some(version), true).unwrap().seq, seq(2));
    assert_eq!(run(db.append_outbox(mutation())).unwrap().seq, seq(3));
    run(db.advance_subscriber_cursor(&consumer, None, seq(1))).unwrap();
    db.fail_next_transaction().unwrap();
    assert!(matches!(
        run(db.advance_subscriber_cursor(&consumer, Some(seq(1)), seq(2))),
        Err(DbError::Storage(_))
    ));
    let db = db.crash_and_restart(clock).unwrap();
    assert!(run(db.flag_snapshot()).unwrap().enabled(Flag::Queue));
    assert_eq!(run(db.subscriber_cursor(&consumer)).unwrap(), Some(seq(1)));
    let first = run(db.read_outbox(page(Some(seq(1)), 1))).unwrap();
    assert_eq!(
        first.items[0].kind,
        OutboxKind::Change(AuditAction::FeatureFlagChanged {
            name: "queue".into(),
            enabled: true,
            version: 2
        })
    );
    assert_eq!(first.next, Some(seq(2)));
    let last = run(db.read_outbox(page(first.next, 1))).unwrap();
    assert_eq!(last.items[0].kind, OutboxKind::InvalidateInstance);
    assert_eq!(last.next, None);
    assert_eq!(audit(&db).len(), 2);
    assert!(matches!(
        run(db.read_outbox(page(Some(seq(4)), 1))),
        Err(DbError::InvalidCursor)
    ));
    let window = 1.try_into().unwrap();
    let limit = PageLimit::new(10).unwrap();
    run(db.advance_subscriber_cursor(&consumer, Some(seq(1)), seq(3))).unwrap();
    db.fail_next_transaction().unwrap();
    assert!(matches!(
        run(db.prune_outbox(std::slice::from_ref(&consumer), window, limit)),
        Err(DbError::Storage(_))
    ));
    assert_eq!(log(&db).len(), 3);
    assert_eq!(
        run(db.prune_outbox(&[consumer], window, limit)).unwrap(),
        Some(seq(2))
    );
    assert!(matches!(
        run(db.read_outbox(page(Some(seq(1)), 1))),
        Err(DbError::CursorExpired { resume_after }) if resume_after == seq(3)
    ));
    assert_eq!(run(db.read_outbox(page(Some(seq(2)), 1))).unwrap(), last);
    assert_eq!(audit(&db).len(), 2);
    assert_eq!(run(db.append_outbox(mutation())).unwrap().seq, seq(4));
}
