use crate::{SqliteDb, storage};
use braid_db::conformance::fixture_flag;
use braid_db::*;
use braid_rt::{Clock, Duration, Runtime, oneshot};
use braid_types::{
    Actor, BraidComponent, PendingPasswordId, RecoveryCodeId, RequestId, Timestamp, UserId,
    WebSessionId,
};
use rt_tokio::{Executor, TokioRuntime};
use std::{
    error::Error,
    future::poll_fn,
    net::IpAddr,
    path::Path,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicI64, AtomicU64, Ordering},
        mpsc,
    },
    task::Poll,
};

#[derive(Clone, Default)]
struct TestClock {
    wall: Arc<AtomicI64>,
    monotonic: Arc<AtomicU64>,
}

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_micros(self.wall.load(Ordering::SeqCst))
    }

    fn monotonic_micros(&self) -> u64 {
        self.monotonic.load(Ordering::SeqCst)
    }
}

impl TestClock {
    fn set(&self, seconds: i64) {
        self.wall
            .store(time(seconds).as_unix_micros(), Ordering::SeqCst);
    }
}

fn time(seconds: i64) -> Timestamp {
    Timestamp::from_unix_micros(seconds * 1_000_000)
}

fn fixture() -> (Executor, TokioRuntime, tempfile::TempDir, TestClock) {
    let executor = Executor::new().unwrap();
    let runtime = executor.handle();
    let directory = tempfile::tempdir().unwrap();
    let clock = TestClock::default();
    clock.set(100);
    (executor, runtime, directory, clock)
}

async fn open(rt: &TokioRuntime, path: &Path, clock: &TestClock) -> SqliteDb {
    SqliteDb::open_with_clock(rt, path, clock.clone())
        .await
        .unwrap()
}

fn request(n: u8) -> Request {
    Request {
        id: RequestId::from_timestamp(time(1), [n; 10]).unwrap(),
    }
}

fn user_id(n: u8) -> UserId {
    UserId::from_timestamp(time(1), [n; 10]).unwrap()
}

fn login(name: &str) -> LoginKey {
    LoginKey::new(name).unwrap()
}

fn mutation(n: u8) -> Mutation {
    Mutation {
        actor: Actor::User { user: user_id(1) },
        request: request(n),
    }
}

fn user(n: u8, name: &str, email: Option<&str>) -> NewUser {
    NewUser {
        id: user_id(n),
        username: login(name),
        email: email.map(login),
        password: PasswordHash::from_phc("prepared test password record".into()),
    }
}

fn session(n: u8) -> NewWebSession {
    NewWebSession {
        id: WebSessionId::from_timestamp(time(1), [n; 10]).unwrap(),
        hash: WebSessionHash::from_bytes([n; 32]),
        display_hint: [n; 4],
        client: WebSessionClient::new("Test browser", "192.0.2.10".parse().unwrap()),
    }
}

fn setup(n: u8) -> SetupTokenHash {
    SetupTokenHash::from_bytes([n; 32])
}

fn setup_issued(n: u8) -> IssuedCredential<SetupTokenHash> {
    IssuedCredential {
        hash: setup(n),
        display_hint: [n; 4],
    }
}

fn recovery(n: u8) -> RecoveryCodeHash {
    RecoveryCodeHash::from_bytes([n; 32])
}

fn recovery_input(n: u8) -> NewRecoveryCode {
    NewRecoveryCode {
        id: RecoveryCodeId::from_timestamp(time(1), [n; 10]).unwrap(),
        issued: IssuedCredential {
            hash: recovery(n),
            display_hint: [n; 4],
        },
    }
}

fn attempt(name: &str, address: &str) -> PasswordAttempt {
    PasswordAttempt::new(login(name), address.parse().unwrap())
}

fn proof(version: u64, expires: i64) -> PasswordProof {
    PasswordProof {
        user: user_id(1),
        auth_version: version,
        attempt: attempt("ADMIN", "192.0.2.1"),
        expires_at: time(expires),
    }
}

fn step(step: u64) -> VerifiedTotpStep {
    VerifiedTotpStep {
        step,
        valid_from: time(90),
        expires_at: time(110),
    }
}

fn page<C>(after: Option<C>, limit: u16) -> PageRequest<C> {
    PageRequest {
        after,
        limit: PageLimit::new(limit).unwrap(),
    }
}

async fn claim(db: &impl Db) {
    db.rotate_setup_token(request(1), setup_issued(1))
        .await
        .unwrap();
    let grant = db
        .create_first_admin(
            request(2),
            setup(1),
            user(1, "Admin", Some("a@example.com")),
            session(1),
        )
        .await
        .unwrap();
    assert_eq!(
        grant.value,
        WebSession::for_grant(session(1).id, time(100), [1; 4], session(1).client).unwrap()
    );
}

async fn execute_test_sql(db: &SqliteDb, sql: &'static str) {
    db.meta
        .write(move |tx| tx.execute_batch(sql).map_err(storage))
        .await
        .unwrap();
}

#[test]
fn bundled_sqlite_owns_three_wal_files_and_read_only_connections() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        assert_eq!(rusqlite::version(), "3.55.0");
        for file in [&db.meta, &db.stream, &db.search] {
            let mode: String = file.read(|tx| tx.pragma_query_value(None, "journal_mode", |row| row.get(0)).map_err(storage)).await.unwrap();
            assert_eq!(mode, "wal");
            let read_only = file
                .read(|tx| tx.execute("CREATE TABLE should_not_exist (id INTEGER)", []).map_err(storage))
                .await
                .unwrap_err();
            assert_eq!(
                read_only.source().unwrap().downcast_ref::<rusqlite::Error>().unwrap().sqlite_error_code(),
                Some(rusqlite::ErrorCode::ReadOnly)
            );
        }
        let synchronous: i64 = db.meta.write(|tx| tx.pragma_query_value(None, "synchronous", |row| row.get(0)).map_err(storage)).await.unwrap();
        assert_eq!(synchronous, 2);
        assert_eq!(db.schema_version().await.unwrap(), 4);
        for name in ["meta", "stream", "search"] {
            assert!(rt.file_len(&dir.path().join("db").join(format!("{name}.db"))).await.unwrap() > 0);
        }
        claim(&db).await;
        let row = db.meta.read(|tx| {
            tx.query_row(
                "SELECT typeof(u.id), length(u.id), typeof(s.created_at), s.created_at, i.setup_digest
                 FROM users u JOIN web_sessions s ON u.id = s.user_id CROSS JOIN settings_instance i",
                [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?, r.get::<_, Option<Vec<u8>>>(4)?)),
            ).map_err(storage)
        }).await.unwrap();
        assert_eq!(row, ("blob".into(), 16, "integer".into(), 100_000_000, None));
    });
}

#[test]
fn d48_claim_rolls_back_on_late_audit_failure_and_serializes_claimants() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let first = open(&rt, dir.path(), &clock).await;
        first.rotate_setup_token(request(1), setup_issued(1)).await.unwrap();
        drop(first);
        let db = Arc::new(open(&rt, dir.path(), &clock).await);
        let rotation = db.rotate_setup_token(request(2), setup_issued(2)).await.unwrap();
        assert!(matches!(
            db.create_first_admin(request(3), setup(1), user(3, "stale", None), session(3)).await,
            Err(DbError::AuthenticationRejected)
        ));
        execute_test_sql(&db, "CREATE TRIGGER fail_audit BEFORE INSERT ON audit BEGIN SELECT raise(ABORT, 'test audit failure'); END").await;
        assert!(matches!(
            db.create_first_admin(request(4), setup(2), user(4, "rolled-back", None), session(4)).await,
            Err(DbError::Storage(_))
        ));
        assert!(!db.is_claimed().await.unwrap());
        assert_eq!(db.setup_token_metadata().await.unwrap().unwrap().display_hint, [2; 4]);
        assert!(db.lookup_login(&login("rolled-back")).await.unwrap().is_none());
        assert!(db.lookup_web_session(session(4).id, &session(4).hash).await.unwrap().is_none());
        assert!(db.read_outbox(page(Some(rotation.seq), 10)).await.unwrap().items.is_empty());
        execute_test_sql(&db, "DROP TRIGGER fail_audit").await;

        let other = Arc::clone(&db);
        let first = rt.spawn(async move {
            other.create_first_admin(request(4), setup(2), user(4, "first", None), session(4)).await
        });
        let second = db.create_first_admin(request(5), setup(2), user(5, "second", None), session(5)).await;
        let results = [first.join().await.unwrap(), second];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(results.iter().filter(|result| matches!(result, Err(DbError::AuthenticationRejected))).count(), 1);
        assert!(db.is_claimed().await.unwrap());
        assert_eq!(db.setup_token_metadata().await.unwrap(), None);
        assert!(matches!(db.rotate_setup_token(request(6), setup_issued(3)).await, Err(DbError::Conflict)));

        let audit = db.list_audit(page(None, 10)).await.unwrap().items;
        assert_eq!(audit.len(), 3);
        assert_eq!(audit[1].actor, Actor::Braid { component: BraidComponent::Settings });
        assert_eq!(audit[2].actor, Actor::Anonymous);
        assert!(matches!(audit[2].action, AuditAction::InstanceClaimed(_)));
        assert_eq!(audit[2].seq.get(), rotation.seq.get() + 1);
    });
}

#[test]
fn ad_5_invite_collision_does_not_spend_and_one_claimant_wins() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = Arc::new(open(&rt, dir.path(), &clock).await);
        claim(&*db).await;
        let selector = InviteSelector([7; 16]);
        let hash = || InviteTokenHash::from_bytes([42; 32]);
        let issued = || IssuedCredential {
            hash: hash(),
            display_hint: [42; 4],
        };
        assert!(matches!(
            db.issue_invite(mutation(3), selector, issued(), time(100))
                .await,
            Err(DbError::InvalidInput)
        ));
        db.issue_invite(mutation(3), selector, issued(), time(120))
            .await
            .unwrap();
        assert!(matches!(
            db.redeem_invite(
                request(4),
                selector,
                InviteTokenHash::from_bytes([0; 32]),
                user(2, "wrong", None)
            )
            .await,
            Err(DbError::AuthenticationRejected)
        ));
        assert!(matches!(
            db.redeem_invite(
                request(5),
                selector,
                hash(),
                user(2, "rolled-back", Some("ADMIN"))
            )
            .await,
            Err(DbError::Conflict)
        ));
        assert!(
            db.lookup_login(&login("rolled-back"))
                .await
                .unwrap()
                .is_none()
        );
        let other = Arc::clone(&db);
        let first = rt.spawn(async move {
            other
                .redeem_invite(request(6), selector, hash(), user(2, "first", None))
                .await
        });
        let second = db
            .redeem_invite(request(7), selector, hash(), user(3, "second", None))
            .await;
        let results = [first.join().await.unwrap(), second];
        let member = results
            .iter()
            .find_map(|result| result.as_ref().ok())
            .unwrap();
        assert_eq!(member.value.role, InstanceRole::Member);
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, Err(DbError::AuthenticationRejected)))
                .count(),
            1
        );
        let audit = db.list_audit(page(None, 10)).await.unwrap().items;
        assert_eq!(audit.len(), 4);
        assert_eq!(audit[2].action, AuditAction::InviteIssued(selector));
        assert_eq!(
            audit[3].action,
            AuditAction::InviteRedeemed(selector, member.value.id)
        );
        assert_eq!(audit[3].actor, Actor::Anonymous);
    });
}

#[test]
fn ad_5_mfa_rejection_and_audit_failure_do_not_spend_factors() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = Arc::new(open(&rt, dir.path(), &clock).await);
        claim(&*db).await;
        let enrollment = |codes| TotpEnrollment {
            session: session(1).id,
            monotonic_deadline: u64::MAX,
            secret: EncryptedTotpSecret::from_ciphertext(vec![8]),
            confirmed_step: step(10),
            recovery_codes: codes,
        };
        assert!(matches!(
            db.enroll_totp(mutation(3), user_id(1), 1, enrollment(vec![recovery_input(1), recovery_input(1)])).await,
            Err(DbError::InvalidInput)
        ));
        db.enroll_totp(mutation(3), user_id(1), 1, enrollment(vec![recovery_input(1), recovery_input(2)])).await.unwrap();
        for id in 4..=7 {
            assert_eq!(db.begin_password_sign_in(request(id), proof(2, 200), pending_hash(id)).await.unwrap().value, PasswordStart::Pending);
        }
        let totp = |id, session| completion(id, proof(2, 200).attempt.source(),
            PasswordFactor::Totp { user: user_id(1), auth_version: 2, step: step(11) }, session);
        assert!(matches!(db.complete_password_sign_in(request(4), totp(4, 1)).await, Err(DbError::Conflict)));
        execute_test_sql(&db, "CREATE TRIGGER fail_audit BEFORE INSERT ON audit BEGIN SELECT raise(ABORT, 'test audit failure'); END").await;
        assert!(matches!(db.complete_password_sign_in(request(4), totp(4, 4)).await, Err(DbError::Storage(_))));
        assert!(db.lookup_web_session(session(4).id, &session(4).hash).await.unwrap().is_none());
        assert_eq!(db.list_pending_passwords(user_id(1), page(None, 10)).await.unwrap().items.len(), 4);
        execute_test_sql(&db, "DROP TRIGGER fail_audit").await;
        let other = Arc::clone(&db);
        let raced = rt.spawn(async move { other.complete_password_sign_in(request(4), totp(4, 4)).await.unwrap() });
        let result = db.complete_password_sign_in(request(5), totp(5, 5)).await.unwrap();
        let two = [raced.join().await.unwrap().value, result.value];
        assert_eq!(two.iter().filter(|result| matches!(result, SignInOutcome::Granted(_))).count(), 1);
        assert!(two.contains(&SignInOutcome::Rejected));

        let code = |id, session| completion(id, proof(2, 200).attempt.source(), PasswordFactor::RecoveryCode(recovery(1)), session);
        assert!(matches!(db.complete_password_sign_in(request(6), code(6, 1)).await, Err(DbError::Conflict)));
        assert!(matches!(db.complete_password_sign_in(request(6), code(6, 6)).await.unwrap().value, SignInOutcome::Granted(_)));
        assert_eq!(db.complete_password_sign_in(request(7), code(7, 7)).await.unwrap().value, SignInOutcome::Rejected);
        assert!(matches!(db.remove_totp(mutation(8), user_id(1), 2, TotpRemovalProof::RecoveryCode(recovery(1))).await,
            Err(DbError::AuthenticationRejected)));
        assert!(matches!(db.remove_totp(mutation(8), user_id(1), 2, TotpRemovalProof::VerifiedStep(step(11))).await,
            Err(DbError::AuthenticationRejected)));
        assert_eq!(db.begin_password_sign_in(request(9), proof(2, 200), pending_hash(9)).await.unwrap().value, PasswordStart::Pending);
        db.remove_totp(mutation(8), user_id(1), 2, TotpRemovalProof::RecoveryCode(recovery(2))).await.unwrap();
        assert!(db.lookup_login(&login("a@example.com")).await.unwrap().unwrap().totp.is_none());
        let finish = |id| completion(id, proof(3, 200).attempt.source(), PasswordFactor::PasswordOnly, 9);
        assert_eq!(db.complete_password_sign_in(request(9), finish(9)).await.unwrap().value, SignInOutcome::Rejected);
        assert_eq!(db.begin_password_sign_in(request(10), proof(3, 200), pending_hash(10)).await.unwrap().value, PasswordStart::Pending);
        assert!(matches!(db.complete_password_sign_in(request(10), finish(10)).await.unwrap().value, SignInOutcome::Granted(_)));
        let audits = db.list_audit(page(None, 20)).await.unwrap().items;
        assert_eq!(audits.len(), 16);
        for method in [SignInMethod::Totp, SignInMethod::RecoveryCode, SignInMethod::Password] {
            let denial = audits.iter().find(|entry| entry.action == AuditAction::SignInDenied(method)).unwrap();
            assert_eq!(denial.result, AuditResult::Denied);
            assert_eq!(denial.actor, Actor::Anonymous);
            let event = &db.read_outbox(page(OutboxSeq::new(denial.seq.get() - 1), 1)).await.unwrap().items[0];
            assert_eq!(event.seq, denial.seq);
            assert_eq!(event.kind, OutboxKind::Change(denial.action.clone()));
        }
    });
}

#[test]
fn writer_samples_after_queueing_and_accepted_work_survives_cancellation() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = Arc::new(open(&rt, dir.path(), &clock).await);
        claim(&*db).await;
        let started = db
            .begin_password_sign_in(request(3), proof(1, 101), pending_hash(3))
            .await
            .unwrap();
        assert_eq!(started.value, PasswordStart::Pending);
        let (entered, writer_is_busy) = oneshot::channel();
        let (resume, release) = mpsc::channel();
        let busy = Arc::clone(&db);
        let writer = rt.spawn(async move {
            busy.meta
                .write(move |_| {
                    entered.send(()).unwrap();
                    release.recv().map_err(storage)
                })
                .await
        });
        writer_is_busy.await.unwrap();
        // A read can finish while the writer owns BEGIN IMMEDIATE.
        assert!(db.is_claimed().await.unwrap());
        let current = session(1);
        let user = rt
            .timeout(
                Duration::from_secs(5),
                db.lookup_web_session(current.id, &current.hash),
            )
            .await
            .expect("recent sign-in must not wait on the writer")
            .unwrap()
            .unwrap();
        assert_eq!(user.id, user_id(1));

        let mut grant = pin!(db.complete_password_sign_in(
            request(3),
            completion(
                3,
                proof(1, 101).attempt.source(),
                PasswordFactor::PasswordOnly,
                3
            )
        ));
        poll_fn(|cx| {
            assert!(grant.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        let mut pending =
            pin!(db.begin_password_sign_in(request(6), proof(1, 101), pending_hash(6)));
        poll_fn(|cx| {
            assert!(pending.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        let mut revoke =
            pin!(db.revoke_pending_password(mutation(7), user_id(1), pending_hash(3).id,));
        poll_fn(|cx| {
            assert!(revoke.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        {
            let mut canceled =
                pin!(db.set_feature_flag(mutation(4), fixture_flag("queued"), None, true));
            poll_fn(|cx| {
                assert!(canceled.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
        }
        clock.set(101);
        resume.send(()).unwrap();
        writer.join().await.unwrap().unwrap();
        assert_eq!(grant.await.unwrap().value, SignInOutcome::Rejected);
        assert_eq!(pending.await.unwrap().value, PasswordStart::Rejected);
        assert!(matches!(revoke.await, Err(DbError::NotFound)));
        assert_eq!(pending_count(&db).await, 1);
        assert!(
            db.list_pending_passwords(user_id(1), page(None, 1))
                .await
                .unwrap()
                .items
                .is_empty()
        );
        db.append_outbox(mutation(5)).await.unwrap();
        assert_eq!(
            db.feature_flag(fixture_flag("queued")).await.unwrap(),
            Some(Versioned {
                version: 1,
                value: true
            })
        );
        let audits = db
            .list_audit(page(Some(started.seq), 10))
            .await
            .unwrap()
            .items;
        assert_eq!(audits[0].recorded_at, time(101));
        assert_eq!(
            audits[0].action,
            AuditAction::SignInDenied(SignInMethod::Password)
        );
        assert_eq!(
            audits[1].action,
            AuditAction::SignInDenied(SignInMethod::Password)
        );
        assert_eq!(
            audits[2].action,
            AuditAction::FeatureFlagChanged {
                name: "queued".into(),
                enabled: true,
                version: 1
            }
        );
    });
}

#[test]
fn ad_5_queued_enrollment_expires_despite_wall_clock_rollback() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = Arc::new(open(&rt, dir.path(), &clock).await);
        claim(&*db).await;
        let owner = user_id(1);
        let (entered, writer_is_busy) = oneshot::channel();
        let (resume, release) = mpsc::channel();
        let busy = Arc::clone(&db);
        let writer = rt.spawn(async move {
            busy.meta
                .write(move |_| {
                    entered.send(()).unwrap();
                    release.recv().map_err(storage)
                })
                .await
        });
        writer_is_busy.await.unwrap();

        let enrollment = |deadline| TotpEnrollment {
            session: session(1).id,
            monotonic_deadline: deadline,
            secret: EncryptedTotpSecret::from_ciphertext(vec![8]),
            confirmed_step: step(10),
            recovery_codes: vec![recovery_input(1)],
        };
        clock.set(101);
        clock.monotonic.store(9, Ordering::SeqCst);
        assert!(enrollment(10).is_timely_at(clock.now(), clock.monotonic_micros()));
        let mut pending = pin!(db.enroll_totp(mutation(3), owner, 1, enrollment(10)));
        poll_fn(|cx| {
            assert!(pending.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        clock.set(100);
        clock.monotonic.store(10, Ordering::SeqCst);
        assert!(enrollment(10).confirmed_step.is_valid_at(clock.now()));
        resume.send(()).unwrap();
        writer.join().await.unwrap().unwrap();

        assert!(matches!(
            pending.await,
            Err(DbError::AuthenticationRejected)
        ));
        let login = db.lookup_login(&login("admin")).await.unwrap().unwrap();
        assert!(login.totp.is_none());
        assert_eq!(login.user.auth_version, 1);
        assert!(
            db.list_recovery_codes(owner, page(None, 10))
                .await
                .unwrap()
                .items
                .is_empty()
        );
        assert_eq!(db.list_audit(page(None, 10)).await.unwrap().items.len(), 2);
        assert_eq!(db.read_outbox(page(None, 10)).await.unwrap().items.len(), 2);
        db.enroll_totp(mutation(4), owner, 1, enrollment(11))
            .await
            .unwrap();
    });
}

#[test]
fn wa_5_stale_activity_cannot_update_a_revoked_or_newer_session() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        let current = session(1);
        clock.set(700);
        assert!(
            db.lookup_web_session(current.id, &current.hash)
                .await
                .unwrap()
                .is_some()
        );

        // Simulate delayed delivery of an observation from before the newer use.
        db.write(move |tx, now| {
            crate::sign_in::touch_session(tx, now, current.id, Some(time(100)), time(400))
        })
        .await
        .unwrap();
        let newest = db
            .list_web_sessions(user_id(1), page(None, 1))
            .await
            .unwrap();
        assert_eq!(newest.items[0].last_used_at, Some(time(700)));

        // Simulate an observation that was due but got to the writer after revocation.
        clock.set(1_001);
        db.revoke_web_session(mutation(3), current.id, current.id)
            .await
            .unwrap();
        db.write(move |tx, now| {
            crate::sign_in::touch_session(tx, now, current.id, Some(time(700)), time(1_000))
        })
        .await
        .unwrap();
        let last_used = db
            .meta
            .read(move |tx| {
                tx.query_row(
                    "SELECT last_used_at FROM web_sessions WHERE id = ?1",
                    [current.id.as_bytes()],
                    |row| crate::sql::timestamp(row, 0),
                )
                .map_err(storage)
            })
            .await
            .unwrap();
        assert_eq!(last_used, time(700));
        assert!(
            db.lookup_web_session(current.id, &current.hash)
                .await
                .unwrap()
                .is_none()
        );
    });
}

#[test]
fn wa_5_bulk_web_session_revoke_rolls_back_on_audit_failure() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        let current = session(1).id;
        let other = session(3);
        let proof = proof(1, 110);
        let source = proof.attempt.source();
        assert_eq!(
            db.begin_password_sign_in(request(3), proof, pending_hash(3))
                .await
                .unwrap()
                .value,
            PasswordStart::Pending
        );
        assert!(matches!(
            db.complete_password_sign_in(request(3), completion(3, source, PasswordFactor::PasswordOnly, 3))
                .await.unwrap().value,
            SignInOutcome::Granted(_)
        ));
        let before = db.read_outbox(page(None, 10)).await.unwrap();
        execute_test_sql(&db, "CREATE TRIGGER fail_audit BEFORE INSERT ON audit BEGIN SELECT raise(ABORT, 'test audit failure'); END").await;
        assert!(matches!(
            db.revoke_other_web_sessions(mutation(4), current).await,
            Err(DbError::Storage(_))
        ));
        assert_eq!(db.read_outbox(page(None, 10)).await.unwrap(), before);
        assert!(db.lookup_web_session(other.id, &other.hash).await.unwrap().is_some());
    });
}

#[test]
fn password_denial_rolls_back_outbox_when_audit_insert_fails() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        execute_test_sql(&db, "CREATE TRIGGER fail_audit BEFORE INSERT ON audit BEGIN SELECT raise(ABORT, 'test audit failure'); END").await;
        assert!(matches!(db.record_password_denial(request(1)).await, Err(DbError::Storage(_))));
        assert!(db.list_audit(page(None, 10)).await.unwrap().items.is_empty());
        assert!(db.read_outbox(page(None, 10)).await.unwrap().items.is_empty());
        execute_test_sql(&db, "DROP TRIGGER fail_audit").await;

        let committed = db.record_password_denial(request(2)).await.unwrap();
        assert_eq!(committed.seq.get(), 1);
        assert!(!db.is_claimed().await.unwrap());
        assert_eq!(db.list_audit(page(None, 10)).await.unwrap().items.len(), 1);
        assert_eq!(db.read_outbox(page(None, 10)).await.unwrap().items.len(), 1);
    });
}

fn pending_hash(n: u8) -> NewPendingPassword {
    // Keep fixture selectors ordered by n, outside UUIDv7's reserved bits.
    let mut entropy = [0; 10];
    entropy[9] = n;
    NewPendingPassword {
        id: PendingPasswordId::from_timestamp(time(1), entropy).unwrap(),
        issued: IssuedCredential {
            hash: PendingPasswordHash::from_bytes([n; 32]),
            display_hint: [n; 4],
        },
    }
}

fn completion(
    id: u8,
    source: IpAddr,
    factor: PasswordFactor,
    session_number: u8,
) -> SignInAttempt<PasswordCompletion> {
    let pending = pending_hash(id);
    SignInAttempt::Prepared {
        proof: PasswordCompletion {
            pending: PendingPasswordPresentation {
                id: pending.id,
                hash: pending.issued.hash,
                source,
            },
            factor,
        },
        session: session(session_number),
    }
}

async fn pending_count(db: &SqliteDb) -> u32 {
    db.meta
        .read(|tx| {
            tx.query_row(
                "SELECT count(*) FROM pending_password_sign_ins",
                [],
                |row| row.get(0),
            )
            .map_err(storage)
        })
        .await
        .unwrap()
}

#[test]
fn wa_5_pending_completion_rechecks_login_ownership() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        db.create_user(mutation(3), user(2, "member", None)).await.unwrap();
        let proof = proof(1, 120);
        let source = proof.attempt.source();
        let issued = db.begin_password_sign_in(request(4), proof, pending_hash(4)).await.unwrap();
        assert_eq!(issued.value, PasswordStart::Pending);
        let pending = pending_hash(4);
        let presented = PendingPasswordPresentation { id: pending.id, hash: pending.issued.hash, source };
        assert!(db.lookup_pending_password(&presented).await.unwrap().is_some());
        // Change only the login mapping, so neither a disabled account nor a
        // changed auth version can mask a missing ownership check.
        execute_test_sql(&db, "UPDATE login_keys SET user_id = (SELECT id FROM users WHERE username = 'member') WHERE login = 'admin'").await;
        assert!(db.lookup_pending_password(&presented).await.unwrap().is_none());
        let rejected = db.complete_password_sign_in(request(5), completion(4, source, PasswordFactor::PasswordOnly, 5))
            .await.unwrap();
        assert_eq!(rejected.value, SignInOutcome::Rejected);
        assert!(db.lookup_web_session(session(5).id, &session(5).hash).await.unwrap().is_none());
        execute_test_sql(&db, "UPDATE login_keys SET user_id = (SELECT id FROM users WHERE username = 'admin') WHERE login = 'admin'").await;
        let retried = db.complete_password_sign_in(request(6), completion(4, source, PasswordFactor::PasswordOnly, 5))
            .await.unwrap();
        assert!(matches!(retried.value, SignInOutcome::Granted(_)));
    });
}

#[test]
fn wa_5_lifecycle_writes_roll_back_with_audit_and_outbox() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        let owner = user_id(1);
        let selector = InviteSelector([7; 16]);
        let invite_hash = || InviteTokenHash::from_bytes([7; 32]);
        db.issue_invite(mutation(3), selector, IssuedCredential {
            hash: invite_hash(), display_hint: [7; 4],
        }, time(120)).await.unwrap();
        db.enroll_totp(mutation(4), owner, 1, TotpEnrollment {
            session: session(1).id,
            monotonic_deadline: u64::MAX,
            secret: EncryptedTotpSecret::from_ciphertext(vec![8]),
            confirmed_step: step(10),
            recovery_codes: vec![recovery_input(1)],
        }).await.unwrap();
        assert_eq!(db.begin_password_sign_in(request(4), proof(2, 120), pending_hash(4)).await.unwrap().value, PasswordStart::Pending);
        let anchor = db.begin_password_sign_in(request(5), proof(2, 120), pending_hash(5)).await.unwrap();
        let code = recovery_input(1).id;
        let pending = pending_hash(5).id;

        execute_test_sql(&db, "CREATE TRIGGER fail_audit BEFORE INSERT ON audit BEGIN SELECT raise(ABORT, 'test audit failure'); END").await;
        assert!(matches!(db.revoke_invite(mutation(6), selector).await, Err(DbError::Storage(_))));
        assert!(matches!(db.revoke_recovery_code(mutation(7), owner, code).await, Err(DbError::Storage(_))));
        assert!(matches!(db.revoke_pending_password(mutation(8), owner, pending).await, Err(DbError::Storage(_))));
        assert!(matches!(
            db.redeem_invite(request(9), selector, invite_hash(), user(2, "member", None)).await,
            Err(DbError::Storage(_))
        ));
        let redeem_code = || completion(4, proof(2, 120).attempt.source(), PasswordFactor::RecoveryCode(recovery(1)), 10);
        assert!(matches!(
            db.complete_password_sign_in(request(10), redeem_code()).await,
            Err(DbError::Storage(_))
        ));

        drop(db);
        let db = open(&rt, dir.path(), &clock).await;
        assert!(db.read_outbox(page(Some(anchor.seq), 10)).await.unwrap().items.is_empty());
        assert!(db.list_audit(page(Some(anchor.seq), 10)).await.unwrap().items.is_empty());
        assert!(db.lookup_login(&login("member")).await.unwrap().is_none());
        assert!(db.lookup_web_session(session(10).id, &session(10).hash).await.unwrap().is_none());
        assert_eq!(db.list_invites(page(None, 1)).await.unwrap().items[0].selector, selector);
        assert_eq!(db.list_recovery_codes(owner, page(None, 1)).await.unwrap().items[0].id, code);
        let listed = db.list_pending_passwords(owner, page(None, 2)).await.unwrap();
        assert_eq!(listed.items.iter().map(|row| row.id).collect::<Vec<_>>(), [pending_hash(4).id, pending]);
        execute_test_sql(&db, "DROP TRIGGER fail_audit").await;
        db.redeem_invite(request(9), selector, invite_hash(), user(2, "member", None)).await.unwrap();
        assert!(matches!(
            db.complete_password_sign_in(request(10), redeem_code()).await.unwrap().value,
            SignInOutcome::Granted(_)
        ));
        db.revoke_pending_password(mutation(8), owner, pending).await.unwrap();
        assert!(db.list_pending_passwords(owner, page(None, 1)).await.unwrap().items.is_empty());
    });
}

#[test]
fn beginning_password_sign_in_is_atomic_and_never_grants_or_clears_throttle() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        let pair = attempt("admin", "192.0.2.1");
        let failure = db.record_password_failure(request(3), pair.clone()).await.unwrap();
        execute_test_sql(&db, "CREATE TRIGGER fail_audit BEFORE INSERT ON audit BEGIN SELECT raise(ABORT, 'test audit failure'); END").await;
        assert!(matches!(
            db.begin_password_sign_in(request(4), proof(1, 110), pending_hash(4)).await,
            Err(DbError::Storage(_))
        ));
        assert_eq!(pending_count(&db).await, 0);
        assert!(db.read_outbox(page(Some(failure.seq), 10)).await.unwrap().items.is_empty());
        execute_test_sql(&db, "DROP TRIGGER fail_audit").await;

        let accepted = db.begin_password_sign_in(request(4), proof(1, 110), pending_hash(4)).await.unwrap();
        assert_eq!(accepted.value, PasswordStart::Pending);
        assert_eq!(db.password_status(&pair).await.unwrap(), PasswordStatus::Ready { remaining: 4 });
        assert!(matches!(
            db.begin_password_sign_in(request(5), proof(1, 110), pending_hash(4)).await,
            Err(DbError::Conflict)
        ));
        assert_eq!(pending_count(&db).await, 1);
        let saved = db
            .meta
            .read(|tx| {
                tx.query_row(
                    "SELECT digest, user_id, auth_version, login, source, expires_at
                     FROM pending_password_sign_ins",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, [u8; 32]>(0)?,
                            row.get::<_, [u8; 16]>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, [u8; 16]>(4)?,
                            row.get::<_, i64>(5)?,
                        ))
                    },
                )
                .map_err(storage)
            })
            .await
            .unwrap();
        assert_eq!(
            saved,
            (
                [4; 32],
                *user_id(1).as_bytes(),
                1,
                "admin".into(),
                "::ffff:192.0.2.1".parse::<std::net::Ipv6Addr>().unwrap().octets(),
                time(110).as_unix_micros()
            )
        );
        let only_session = db.list_web_sessions(user_id(1), page(None, 10)).await.unwrap();
        assert_eq!(only_session.items.iter().map(|grant| grant.id).collect::<Vec<_>>(), [session(1).id]);
        assert!(db.lookup_web_session(session(1).id, &WebSessionHash::from_bytes([4; 32])).await.unwrap().is_none());
        let audit = db.list_audit(page(Some(failure.seq), 10)).await.unwrap().items;
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].seq, accepted.seq);
        assert_eq!(audit[0].action, AuditAction::PasswordAccepted(user_id(1)));
        assert_eq!(audit[0].actor, Actor::Anonymous);
        assert_eq!(audit[0].result, AuditResult::Applied);
        let event = &db.read_outbox(page(Some(failure.seq), 10)).await.unwrap().items[0];
        assert_eq!(event.seq, accepted.seq);
        assert_eq!(event.kind, OutboxKind::Change(audit[0].action.clone()));

        drop(db);
        let db = open(&rt, dir.path(), &clock).await;
        assert!(matches!(
            db.begin_password_sign_in(request(5), proof(1, 110), pending_hash(4)).await,
            Err(DbError::Conflict)
        ));
        for _ in 0..4 {
            db.record_password_failure(request(6), pair.clone()).await.unwrap();
        }
        let denied = db.begin_password_sign_in(request(7), proof(1, 110), pending_hash(7)).await.unwrap();
        assert_eq!(denied.value, PasswordStart::PasswordPaused { until: time(1000) });
        assert_eq!(pending_count(&db).await, 1);
        assert_eq!(db.list_audit(page(OutboxSeq::new(denied.seq.get() - 1), 1)).await.unwrap().items[0].action,
            AuditAction::SignInDenied(SignInMethod::Password));

        clock.set(1000);
        db.enroll_totp(mutation(8), user_id(1), 1, TotpEnrollment {
            session: session(1).id,
            monotonic_deadline: u64::MAX,
            secret: EncryptedTotpSecret::from_ciphertext(vec![10]),
            confirmed_step: VerifiedTotpStep { step: 33, valid_from: time(1000), expires_at: time(1020) },
            recovery_codes: vec![recovery_input(1)],
        }).await.unwrap();
        let stale = db.begin_password_sign_in(request(9), proof(1, 1100), pending_hash(9)).await.unwrap();
        assert_eq!(stale.value, PasswordStart::Rejected);
        let current = db.begin_password_sign_in(request(10), proof(2, 1100), pending_hash(10)).await.unwrap();
        assert_eq!(current.value, PasswordStart::Pending);
        assert_eq!(pending_count(&db).await, 1);
        assert_eq!(db.list_web_sessions(user_id(1), page(None, 10)).await.unwrap().items, only_session.items);
    });
}

#[test]
fn successful_pending_insert_prunes_expired_rows_in_bounded_batches() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        for n in 1..=70 {
            db.begin_password_sign_in(request(n), proof(1, 101), pending_hash(n))
                .await
                .unwrap();
        }
        assert_eq!(pending_count(&db).await, 70);
        clock.set(101);
        db.begin_password_sign_in(request(71), proof(1, 110), pending_hash(71))
            .await
            .unwrap();
        assert_eq!(pending_count(&db).await, 7);

        execute_test_sql(&db, "CREATE TRIGGER fail_audit BEFORE INSERT ON audit BEGIN SELECT raise(ABORT, 'test audit failure'); END").await;
        assert!(matches!(
            db.begin_password_sign_in(request(72), proof(1, 110), pending_hash(70)).await,
            Err(DbError::Storage(_))
        ));
        assert_eq!(pending_count(&db).await, 7);
        clock.set(100);
        assert!(matches!(
            db.begin_password_sign_in(request(72), proof(1, 110), pending_hash(70)).await,
            Err(DbError::Conflict)
        ));
        execute_test_sql(&db, "DROP TRIGGER fail_audit").await;

        clock.set(101);
        db.begin_password_sign_in(request(72), proof(1, 110), pending_hash(70))
            .await
            .unwrap();
        assert_eq!(pending_count(&db).await, 2);
    });
}

#[test]
fn ad_5_removed_passkey_retains_only_its_version_and_rejects_stale_proofs_after_restart() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        let owner = user_id(1);
        let key = PasskeyId::from_bytes(vec![42]);
        db.register_passkey(
            mutation(3),
            owner,
            1,
            passkey_registration(key.clone(), 1, 1, 200),
        )
        .await
        .unwrap();
        let original = db.get_passkey(owner, &key).await.unwrap().unwrap();
        assert_eq!(original.version, 1);
        let assertion = |account_version, key_version| SignInAttempt::Prepared {
            proof: PasskeyProof {
                user: owner,
                auth_version: account_version,
                key: key.clone(),
                key_version,
                challenge_id: [5; 32],
                expires_at: time(200),
                monotonic_deadline: u64::MAX,
                updated_state: PasskeyState::from_bytes(vec![3]),
            },
            session: session(5),
        };
        db.remove_passkey(mutation(4), owner, &key).await.unwrap();
        assert_eq!(
            db.meta
                .read(|tx| {
                    tx.query_row(
                        "SELECT id, version, user_id, state, name, created_at, last_used_at FROM passkeys",
                        [],
                        |row| {
                            Ok((
                                row.get::<_, Vec<u8>>(0)?,
                                row.get::<_, i64>(1)?,
                                row.get::<_, Option<Vec<u8>>>(2)?,
                                row.get::<_, Option<Vec<u8>>>(3)?,
                                row.get::<_, Option<String>>(4)?,
                                row.get::<_, Option<i64>>(5)?,
                                row.get::<_, Option<i64>>(6)?,
                            ))
                        },
                    )
                    .map_err(storage)
                })
                .await
                .unwrap(),
            (key.as_bytes().to_vec(), 1, None, None, None, None, None)
        );
        drop(db);
        let db = open(&rt, dir.path(), &clock).await;
        assert!(db.get_passkey(owner, &key).await.unwrap().is_none());
        assert!(
            db.list_passkeys(owner, page(None, 10))
                .await
                .unwrap()
                .items
                .is_empty()
        );
        db.register_passkey(
            mutation(5),
            owner,
            3,
            passkey_registration(key.clone(), 2, 1, 200),
        )
        .await
        .unwrap();
        let replacement = db.get_passkey(owner, &key).await.unwrap().unwrap();
        assert_eq!(replacement.version, original.version + 1);
        assert_eq!(
            db.use_passkey(
                request(6),
                assertion(original.auth_version, original.version)
            )
            .await
            .unwrap()
            .value,
            SignInOutcome::Rejected
        );
        // Hold the owner version current to exercise the independent key fence.
        assert_eq!(
            db.use_passkey(
                request(7),
                assertion(replacement.auth_version, original.version)
            )
            .await
            .unwrap()
            .value,
            SignInOutcome::Rejected
        );
        assert!(
            db.lookup_web_session(session(5).id, &session(5).hash)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            db.get_passkey(owner, &key)
                .await
                .unwrap()
                .unwrap()
                .state
                .as_bytes(),
            [2]
        );
        assert!(matches!(
            db.use_passkey(
                request(8),
                assertion(replacement.auth_version, replacement.version)
            )
            .await
            .unwrap()
            .value,
            SignInOutcome::Granted(_)
        ));
        assert_eq!(
            db.get_passkey(owner, &key).await.unwrap().unwrap().version,
            replacement.version + 1
        );
    });
}

fn passkey_registration(
    key: PasskeyId,
    slot: u8,
    session_slot: u8,
    expiry: i64,
) -> PasskeyRegistration {
    PasskeyRegistration {
        id: key,
        name: PasskeyName::new("Hardware key").unwrap(),
        state: PasskeyState::from_bytes(vec![slot]),
        session: session(session_slot).id,
        expires_at: time(expiry),
        monotonic_deadline: u64::MAX,
    }
}

#[test]
fn ad_5_retired_challenges_stay_expired_after_restart_and_clock_rollback() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        let key = PasskeyId::from_bytes(vec![1]);
        db.register_passkey(mutation(3), user_id(1), 1, passkey_registration(key.clone(), 1, 1, 110)).await.unwrap();
        let grant = async |db: &SqliteDb, id, challenge, expiry| {
            let stored = db.get_passkey(user_id(1), &key).await.unwrap().unwrap();
            db.use_passkey(request(id), SignInAttempt::Prepared {
                proof: PasskeyProof {
                    user: user_id(1), auth_version: stored.auth_version, key: key.clone(),
                    key_version: stored.version, challenge_id: [challenge; 32],
                    expires_at: time(expiry), monotonic_deadline: u64::MAX,
                    updated_state: PasskeyState::from_bytes(vec![id]),
                },
                session: session(id),
            }).await.unwrap().value
        };
        assert!(matches!(grant(&db, 4, 4, 110).await, SignInOutcome::Granted(_)));
        clock.set(110);
        assert!(matches!(grant(&db, 5, 5, 120).await, SignInOutcome::Granted(_)));
        db.close().await.unwrap();
        let conn = rusqlite::Connection::open(dir.path().join("db/meta.db")).unwrap();
        let remaining: Vec<u8> = conn.query_row(
            "SELECT id FROM spent_passkey_challenges WHERE (SELECT count(*) FROM spent_passkey_challenges) = 1",
            [], |row| row.get(0)).unwrap();
        assert_eq!(remaining, [5; 32]);
        drop(conn);
        clock.set(100);
        let db = open(&rt, dir.path(), &clock).await;
        assert_eq!(grant(&db, 6, 4, 110).await, SignInOutcome::Rejected);
        assert_eq!(grant(&db, 6, 5, 120).await, SignInOutcome::Rejected);
        assert!(matches!(grant(&db, 6, 6, 111).await, SignInOutcome::Granted(_)));
    });
}

#[test]
fn ad_5_queued_passkey_grant_expires_despite_wall_clock_rollback() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = Arc::new(open(&rt, dir.path(), &clock).await);
        claim(&*db).await;
        let owner = user_id(1);
        let id = PasskeyId::from_bytes(vec![42]);
        db.register_passkey(
            mutation(3),
            owner,
            1,
            passkey_registration(id.clone(), 1, 1, 110),
        )
        .await
        .unwrap();
        let before = db.get_passkey(owner, &id).await.unwrap().unwrap();
        let assertion = |monotonic_deadline| SignInAttempt::Prepared {
            proof: PasskeyProof {
                user: owner,
                auth_version: before.auth_version,
                key: id.clone(),
                key_version: before.version,
                challenge_id: [4; 32],
                expires_at: time(110),
                monotonic_deadline,
                updated_state: PasskeyState::from_bytes(vec![2]),
            },
            session: session(4),
        };
        let (entered, writer_is_busy) = oneshot::channel();
        let (resume, release) = mpsc::channel();
        let blocked = db.clone();
        let writer = rt.spawn(async move {
            blocked
                .meta
                .write(move |_| {
                    entered.send(()).unwrap();
                    release.recv().map_err(storage)
                })
                .await
        });
        writer_is_busy.await.unwrap();

        clock.set(101);
        clock.monotonic.store(9, Ordering::SeqCst);
        let mut pending = pin!(db.use_passkey(request(4), assertion(10)));
        poll_fn(|cx| {
            assert!(pending.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        clock.set(100);
        clock.monotonic.store(10, Ordering::SeqCst);
        resume.send(()).unwrap();
        writer.join().await.unwrap().unwrap();

        assert_eq!(pending.await.unwrap().value, SignInOutcome::Rejected);
        assert!(
            db.lookup_web_session(session(4).id, &session(4).hash)
                .await
                .unwrap()
                .is_none()
        );
        let unchanged = db.get_passkey(owner, &id).await.unwrap().unwrap();
        assert_eq!(unchanged.state.as_bytes(), [1]);
        assert_eq!(unchanged.version, before.version);
        assert_eq!(
            db.list_passkeys(owner, page(None, 10)).await.unwrap().items[0].last_used_at,
            None
        );
        // A denial does not spend the prepared challenge.
        assert!(matches!(
            db.use_passkey(request(5), assertion(11))
                .await
                .unwrap()
                .value,
            SignInOutcome::Granted(_)
        ));
    });
}

#[test]
fn ad_5_passkey_challenge_is_durable_and_ad_6_disabled_accounts_stay_disabled() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        db.create_user(mutation(3), user(2, "other", None))
            .await
            .unwrap();
        let key = PasskeyId::from_bytes(vec![]);
        db.register_passkey(
            mutation(4),
            user_id(1),
            1,
            passkey_registration(key.clone(), 1, 1, 110),
        )
        .await
        .unwrap();
        assert!(matches!(
            db.register_passkey(
                mutation(5),
                user_id(2),
                1,
                passkey_registration(key.clone(), 2, 1, 110),
            )
            .await,
            Err(DbError::AuthenticationRejected)
        ));
        let mut other_proof = proof(1, 200);
        other_proof.user = user_id(2);
        other_proof.attempt = attempt("other", "192.0.2.1");
        let source = other_proof.attempt.source();
        assert_eq!(
            db.begin_password_sign_in(request(5), other_proof, pending_hash(2))
                .await
                .unwrap()
                .value,
            PasswordStart::Pending
        );
        assert!(matches!(
            db.complete_password_sign_in(
                request(5),
                completion(2, source, PasswordFactor::PasswordOnly, 2),
            )
            .await
            .unwrap()
            .value,
            SignInOutcome::Granted(_)
        ));
        assert!(matches!(
            db.register_passkey(
                mutation(5),
                user_id(2),
                1,
                passkey_registration(key.clone(), 2, 2, 110),
            )
            .await,
            Err(DbError::Conflict)
        ));
        assert!(db.get_passkey(user_id(2), &key).await.unwrap().is_none());
        assert!(matches!(
            db.remove_passkey(mutation(6), user_id(2), &key).await,
            Err(DbError::NotFound)
        ));
        db.register_passkey(
            mutation(7),
            user_id(1),
            2,
            passkey_registration(PasskeyId::from_bytes(vec![0]), 3, 1, 110),
        )
        .await
        .unwrap();
        let first_page = db.list_passkeys(user_id(1), page(None, 1)).await.unwrap();
        assert_eq!(first_page.items[0].id, key);
        let next = db
            .list_passkeys(user_id(1), page(first_page.next, 1))
            .await
            .unwrap();
        assert_eq!(next.items[0].id.as_bytes(), [0]);
        assert!(next.next.is_none());
        let first = &db.get_passkey(user_id(1), &key).await.unwrap().unwrap();
        let use_key = |stored: &Passkey, n, challenge| SignInAttempt::Prepared {
            proof: PasskeyProof {
                user: user_id(1),
                auth_version: stored.auth_version,
                key: key.clone(),
                key_version: stored.version,
                challenge_id: [challenge; 32],
                expires_at: time(110),
                monotonic_deadline: u64::MAX,
                updated_state: PasskeyState::from_bytes(vec![4]),
            },
            session: session(n),
        };
        assert!(matches!(
            db.use_passkey(request(8), use_key(first, 1, 4)).await,
            Err(DbError::Conflict)
        ));
        assert!(matches!(
            db.use_passkey(request(8), use_key(first, 8, 4))
                .await
                .unwrap()
                .value,
            SignInOutcome::Granted(_)
        ));
        drop(db);
        clock.set(95);
        let db = open(&rt, dir.path(), &clock).await;
        let current = db.get_passkey(user_id(1), &key).await.unwrap().unwrap();
        assert_eq!(current.state.as_bytes(), [4]);
        assert_ne!(current.version, first.version);
        assert_eq!(
            db.use_passkey(request(9), use_key(&current, 9, 4))
                .await
                .unwrap()
                .value,
            SignInOutcome::Rejected
        );
        db.remove_passkey(mutation(10), user_id(1), &key)
            .await
            .unwrap();
        db.register_passkey(
            mutation(11),
            user_id(1),
            4,
            passkey_registration(key.clone(), 5, 1, 110),
        )
        .await
        .unwrap();
        let replacement = db.get_passkey(user_id(1), &key).await.unwrap().unwrap();
        assert!(replacement.version > current.version);

        assert!(matches!(
            db.revoke_web_session(mutation(12), session(2).id, session(8).id)
                .await,
            Err(DbError::AuthenticationRejected)
        ));
        assert_eq!(
            db.begin_password_sign_in(
                request(12),
                proof(replacement.auth_version, 200),
                pending_hash(15)
            )
            .await
            .unwrap()
            .value,
            PasswordStart::Pending
        );
        db.disable_user(mutation(13), user_id(1)).await.unwrap();
        assert!(
            db.lookup_web_session(session(8).id, &session(8).hash)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            db.list_web_sessions(user_id(1), page(None, 1))
                .await
                .unwrap()
                .items
                .is_empty()
        );
        let disabled = db.get_passkey(user_id(1), &key).await.unwrap().unwrap();
        assert_eq!(
            db.use_passkey(request(14), use_key(&disabled, 14, 5))
                .await
                .unwrap()
                .value,
            SignInOutcome::Rejected
        );
        assert_eq!(
            db.complete_password_sign_in(
                request(15),
                completion(
                    15,
                    proof(disabled.auth_version, 200).attempt.source(),
                    PasswordFactor::PasswordOnly,
                    15
                )
            )
            .await
            .unwrap()
            .value,
            SignInOutcome::Rejected
        );
        assert_eq!(
            db.begin_password_sign_in(
                request(16),
                proof(disabled.auth_version, 200),
                pending_hash(16)
            )
            .await
            .unwrap()
            .value,
            PasswordStart::Rejected
        );
        assert_eq!(
            db.lookup_login(&login("Admin"))
                .await
                .unwrap()
                .unwrap()
                .user
                .status,
            AccountStatus::Disabled
        );
    });
}

#[test]
fn d47_paused_pairs_record_denials_without_extending_or_locking_other_pairs() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        let admin = attempt("admin", "192.0.2.1");
        let unknown = attempt("unknown", "192.0.2.1");
        let other = PasswordProof { attempt: attempt("admin", "192.0.2.2"), ..proof(1, 1200) };
        let other_source = other.attempt.source();
        assert_eq!(db.begin_password_sign_in(request(6), proof(1, 1200), pending_hash(6)).await.unwrap().value, PasswordStart::Pending);
        assert_eq!(db.begin_password_sign_in(request(7), other, pending_hash(7)).await.unwrap().value, PasswordStart::Pending);
        for key in [&admin, &unknown] {
            for remaining in [4, 3, 2, 1] {
                assert_eq!(db.record_password_failure(request(3), key.clone()).await.unwrap().value, PasswordStatus::Ready { remaining });
            }
            assert_eq!(db.record_password_failure(request(4), key.clone()).await.unwrap().value, PasswordStatus::Paused { until: time(1000) });
        }
        clock.set(999);
        assert_eq!(db.record_password_failure(request(5), attempt("ADMIN", "::ffff:192.0.2.1")).await.unwrap().value, PasswordStatus::Paused { until: time(1000) });
        assert_eq!(db.complete_password_sign_in(request(6), completion(6, admin.source(), PasswordFactor::PasswordOnly, 6)).await.unwrap().value, SignInOutcome::PasswordPaused { until: time(1000) });
        assert!(matches!(db.complete_password_sign_in(request(7), completion(7, other_source, PasswordFactor::PasswordOnly, 7)).await.unwrap().value, SignInOutcome::Granted(_)));
        assert_eq!(db.password_status(&admin).await.unwrap(), PasswordStatus::Paused { until: time(1000) });
        clock.set(1000);
        assert_eq!(db.password_status(&admin).await.unwrap(), PasswordStatus::Ready { remaining: 5 });
        let audits = db.list_audit(page(None, 50)).await.unwrap().items;
        assert_eq!(audits.iter().filter(|entry| entry.action == AuditAction::PasswordFailure).count(), 9);
        assert_eq!(audits.iter().filter(|entry| entry.result == AuditResult::LockedOut).count(), 2);
        assert!(audits.iter().filter(|entry| entry.action == AuditAction::PasswordFailure).all(|entry| entry.actor == Actor::Anonymous && entry.result == AuditResult::Denied));
    });
}

#[test]
fn d47_lockout_rolls_back_audit_and_outbox_when_throttle_write_fails() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        let pair = attempt("account", "192.0.2.1");
        for _ in 0..4 {
            db.record_password_failure(request(1), pair.clone())
                .await
                .unwrap();
        }
        execute_test_sql(
            &db,
            "CREATE TRIGGER fail_pause BEFORE UPDATE ON password_throttles \
             BEGIN SELECT raise(ABORT, 'test throttle failure'); END",
        )
        .await;
        assert!(matches!(
            db.record_password_failure(request(2), pair.clone()).await,
            Err(DbError::Storage(_))
        ));
        assert_eq!(
            db.password_status(&pair).await.unwrap(),
            PasswordStatus::Ready { remaining: 1 }
        );
        assert_eq!(db.list_audit(page(None, 10)).await.unwrap().items.len(), 4);
        assert_eq!(db.read_outbox(page(None, 10)).await.unwrap().items.len(), 4);
        execute_test_sql(&db, "DROP TRIGGER fail_pause").await;
        let retried = db.record_password_failure(request(3), pair).await.unwrap();
        let audits = db
            .list_audit(page(OutboxSeq::new(retried.seq.get() - 1), 1))
            .await
            .unwrap();
        assert_eq!(audits.items[0].result, AuditResult::LockedOut);
        assert_eq!(audits.items[0].request, request(3));
    });
}

#[test]
fn d48_settings_roll_back_on_audit_failure_and_recheck_revocation() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        claim(&db).await;
        let settings = InstanceSettings {
            public_url: "https://forge.example".into(),
            ssh_host: "ssh.forge.example".into(),
            ssh_port: 22.try_into().unwrap(),
            content_origin: Some("https://files.example".into()),
        };
        let current = session(1).id;
        let before = db.outbox_head().await.unwrap();
        execute_test_sql(&db, "CREATE TRIGGER fail_settings_audit BEFORE INSERT ON audit BEGIN SELECT raise(ABORT, 'test audit failure'); END").await;
        assert!(matches!(
            db.set_instance_settings(mutation(3), current, None, settings.clone()).await,
            Err(DbError::Storage(_))
        ));
        assert!(db.instance_settings().await.unwrap().is_none());
        assert_eq!(db.outbox_head().await.unwrap(), before);
        assert!(db.list_audit(page(before, 10)).await.unwrap().items.is_empty());
        execute_test_sql(&db, "DROP TRIGGER fail_settings_audit").await;
        let saved = db.set_instance_settings(mutation(4), current, None, settings.clone()).await.unwrap();
        db.revoke_web_session(mutation(5), current, current).await.unwrap();
        let head = db.outbox_head().await.unwrap();
        assert!(matches!(
            db.set_instance_settings(mutation(6), current, Some(saved.value), settings.clone()).await,
            Err(DbError::AuthenticationRejected)
        ));
        assert_eq!(db.outbox_head().await.unwrap(), head);
        db.close().await.unwrap();

        let reopened = open(&rt, dir.path(), &clock).await;
        assert_eq!(reopened.instance_settings().await.unwrap(), Some(Versioned { version: 1, value: settings }));
        let audit = reopened.list_audit(page(before, 10)).await.unwrap();
        assert_eq!(audit.items.len(), 2);
        assert_eq!(audit.items[0].seq, saved.seq);
        assert_eq!(audit.items[0].action, AuditAction::InstanceSettingsSet);
        assert_eq!(audit.items[0].request, request(4));
    });
}

#[test]
fn op_6_flag_cas_and_outbox_checkpoints_survive_restart_and_pruning() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        let settings = InstanceSettings {
            public_url: "https://forge.example".into(),
            ssh_host: "ssh.forge.example".into(),
            ssh_port: 22.try_into().unwrap(),
            content_origin: None,
        };
        assert!(db.instance_settings().await.unwrap().is_none());
        claim(&db).await;
        let claimed = db.outbox_head().await.unwrap();
        let initial = db.set_instance_settings(mutation(1), session(1).id, None, settings.clone()).await.unwrap();
        let queue = Flag::Queue;
        let enabled = db.set_feature_flag(mutation(2), queue.into(), None, true).await.unwrap();
        assert!(matches!(db.set_feature_flag(mutation(3), queue.into(), None, false).await, Err(DbError::Conflict)));
        let off = db.set_feature_flag(mutation(4), queue.into(), Some(enabled.value), false).await.unwrap();
        let page_one = db.read_outbox(page(claimed, 2)).await.unwrap();
        assert_eq!(page_one.items.iter().map(|event| event.seq).collect::<Vec<_>>(), [initial.seq, enabled.seq]);
        assert_eq!(page_one.next, Some(enabled.seq));
        assert_eq!(db.read_outbox(page(page_one.next, 2)).await.unwrap().items[0].seq, off.seq);

        let subscriber = SubscriberId::new("indexer").unwrap();
        db.advance_subscriber_cursor(&subscriber, None, off.seq).await.unwrap();
        assert!(matches!(db.advance_subscriber_cursor(&subscriber, Some(off.seq), enabled.seq).await, Err(DbError::Conflict)));
        assert!(matches!(db.advance_subscriber_cursor(&subscriber, Some(off.seq), OutboxSeq::new(off.seq.get() + 1).unwrap()).await, Err(DbError::InvalidCursor)));
        db.advance_subscriber_cursor(&subscriber, Some(off.seq), off.seq).await.unwrap();
        execute_test_sql(&db, "CREATE TRIGGER reject_floor_update BEFORE UPDATE ON outbox_retention
            BEGIN SELECT RAISE(ABORT, 'test prune failure'); END;").await;
        let prune = async |db: &SqliteDb| {
            db.prune_outbox(std::slice::from_ref(&subscriber), 1.try_into().unwrap(), PageLimit::new(10).unwrap()).await
        };
        assert!(matches!(prune(&db).await, Err(DbError::Storage(_))));
        assert_eq!(db.read_outbox(page(claimed, 2)).await.unwrap(), page_one);
        execute_test_sql(&db, "DROP TRIGGER reject_floor_update;").await;
        assert_eq!(
            prune(&db).await.unwrap(),
            Some(enabled.seq)
        );
        drop(db);
        let db = open(&rt, dir.path(), &clock).await;
        assert_eq!(db.subscriber_cursor(&subscriber).await.unwrap(), Some(off.seq));
        assert_eq!(db.flag_snapshot().await.unwrap().override_for(queue), Some(Versioned { version: off.value, value: false }));
        assert_eq!(db.instance_settings().await.unwrap(), Some(Versioned { version: initial.value, value: settings }));
        assert!(matches!(db.read_outbox(page(None, 10)).await, Err(DbError::CursorExpired { resume_after }) if resume_after == off.seq));
        assert_eq!(db.read_outbox(page(Some(enabled.seq), 10)).await.unwrap().items[0].seq, off.seq);
        assert!(db.read_outbox(page(Some(off.seq), 10)).await.unwrap().items.is_empty());
        let audit = db.list_audit(page(None, 10)).await.unwrap();
        assert_eq!(audit.items.len(), 5);
        assert_eq!(audit.items[4].action, AuditAction::FeatureFlagChanged { name: "queue".into(), enabled: false, version: off.value });
        let next = db.append_outbox(mutation(5)).await.unwrap();
        assert_eq!(next.seq.get(), off.seq.get() + 1);
    });
}

#[test]
fn op_6_flag_snapshot_does_not_treat_failed_reads_as_defaults() {
    let (executor, rt, dir, clock) = fixture();
    executor.block_on(async {
        let db = open(&rt, dir.path(), &clock).await;
        assert!(!db.flag_snapshot().await.unwrap().enabled(Flag::Queue));
        execute_test_sql(&db, "DROP TABLE feature_flags").await;
        assert!(matches!(db.flag_snapshot().await, Err(DbError::Storage(_))));
    });
}

#[test]
fn abrupt_process_exit_recovers_commits_but_not_partial_transactions() {
    let (executor, rt, dir, clock) = fixture();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::sqlite_crash_child", "--ignored"])
        .env("BRAID_SQLITE_CRASH_DIRECTORY", dir.path())
        .output()
        .unwrap();
    assert_eq!(
        status.status.code(),
        Some(91),
        "{}",
        String::from_utf8_lossy(&status.stdout)
    );
    executor.block_on(async {
        assert!(
            rt.file_len(&dir.path().join("db/meta.db-wal"))
                .await
                .unwrap()
                > 0
        );
        let db = open(&rt, dir.path(), &clock).await;
        assert!(db.is_claimed().await.unwrap());
        assert!(
            db.lookup_web_session(session(1).id, &session(1).hash)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            db.feature_flag(fixture_flag("interrupted")).await.unwrap(),
            None
        );
        assert_eq!(db.list_audit(page(None, 10)).await.unwrap().items.len(), 2);
        assert_eq!(db.read_outbox(page(None, 10)).await.unwrap().items.len(), 2);
    });
}

#[test]
#[ignore = "subprocess fixture, invoked by abrupt_process_exit_recovers_commits_but_not_partial_transactions"]
fn sqlite_crash_child() {
    let path = std::env::var_os("BRAID_SQLITE_CRASH_DIRECTORY").unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let clock = TestClock::default();
    clock.set(100);
    executor.block_on(async {
        let db = open(&rt, Path::new(&path), &clock).await;
        claim(&db).await;
        let result: Result<(), DbError> = db
            .meta
            .write(|tx| {
                crate::settings::set_feature_flag(
                    tx,
                    time(101),
                    mutation(3),
                    fixture_flag("interrupted"),
                    None,
                    true,
                )?;
                // Exit without closing connections or running transaction guards.
                std::process::exit(91);
            })
            .await;
        panic!("crash fixture failed before exit: {result:?}");
    });
}
