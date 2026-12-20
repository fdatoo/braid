use super::*;
use AuditAction::*;
use AuditResult::{Applied, Denied};

/// Enumerates the M0 privileged writes and checks their complete committed
/// audit and outbox records against explicit expectations on each adapter.
pub async fn m0_privileged_operations_audit<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let clock = TestClock::new(rt);
    let db = open(clock.clone()).await;
    let admin = user_id(1);
    let member = user_id(2);
    let admin_actor = Actor::User { user: admin };
    let member_actor = Actor::User { user: member };
    let anonymous = Actor::Anonymous;
    let mut history = History {
        clock,
        rows: Vec::new(),
        requests: 0,
    };

    let req = history.request();
    history.applied(
        db.rotate_setup_token(req, setup_issued(1)).await,
        mutation(0).actor,
        SetupTokenRotated,
    );
    let req = history.request();
    history.applied(
        db.rotate_setup_token(req, setup_issued(2)).await,
        mutation(0).actor,
        SetupTokenRotated,
    );
    let setup = db.setup_token_metadata().await.unwrap().unwrap();
    assert!(matches!(
        db.create_first_admin(history.request(), setup_token(1), new_user(1), session(1))
            .await,
        Err(DbError::AuthenticationRejected)
    ));
    assert!(!db.is_claimed().await.unwrap());
    assert_eq!(db.setup_token_metadata().await.unwrap(), Some(setup));
    let req = history.request();
    history.applied(
        db.create_first_admin(req, setup_token(2), new_user(1), session(1))
            .await,
        anonymous.clone(),
        InstanceClaimed(admin),
    );
    assert!(db.setup_token_metadata().await.unwrap().is_none());
    let edit = history.mutation(&admin_actor);
    history.applied(
        db.create_user(edit, new_user(2)).await,
        admin_actor.clone(),
        UserCreated(member),
    );
    let selector = InviteSelector([3; 16]);
    let edit = history.mutation(&admin_actor);
    history.applied(
        db.issue_invite(edit, selector, invite_issued(3), time(NOW + 100))
            .await,
        admin_actor.clone(),
        InviteIssued(selector),
    );
    let req = history.request();
    history.applied(
        db.redeem_invite(req, selector, invite_token(3), new_user(3))
            .await,
        anonymous.clone(),
        InviteRedeemed(selector, user_id(3)),
    );
    let revoked = InviteSelector([4; 16]);
    let expired = InviteSelector([5; 16]);
    let edit = history.mutation(&admin_actor);
    history.applied(
        db.issue_invite(edit, revoked, invite_issued(4), time(NOW + 100))
            .await,
        admin_actor.clone(),
        InviteIssued(revoked),
    );
    let edit = history.mutation(&admin_actor);
    history.applied(
        db.revoke_invite(edit, revoked).await,
        admin_actor.clone(),
        InviteRevoked(revoked),
    );
    let edit = history.mutation(&admin_actor);
    history.applied(
        db.issue_invite(edit, expired, invite_issued(5), history.next_time())
            .await,
        admin_actor.clone(),
        InviteIssued(expired),
    );
    for selector in [expired, revoked] {
        assert!(matches!(
            db.revoke_invite(history.mutation(&admin_actor), selector)
                .await,
            Err(DbError::NotFound)
        ));
    }
    assert!(
        db.list_invites(page(None, 10))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(matches!(
        db.redeem_invite(history.request(), revoked, invite_token(4), new_user(4))
            .await,
        Err(DbError::AuthenticationRejected)
    ));
    assert!(db.lookup_login(&login(4)).await.unwrap().is_none());

    let version = async || {
        db.lookup_login(&login(2))
            .await
            .unwrap()
            .unwrap()
            .user
            .auth_version
    };
    let password_proof = |version, source| proof(2, version, source, NOW + 100);
    let locked = attempt(2, 1);
    let mut bucket = None;
    for remaining in (0..5).rev() {
        let req = history.request();
        let committed = db
            .record_password_failure(req, locked.clone())
            .await
            .unwrap();
        let id = *bucket.get_or_insert_with(|| PasswordThrottleId::from_position(committed.seq));
        if remaining == 0 {
            let until = time(NOW + history.requests as i64 + 900);
            assert_eq!(committed.value, PasswordStatus::Paused { until });
            history.record(
                committed.seq,
                anonymous.clone(),
                PasswordLockout(id, until),
                AuditResult::LockedOut,
            );
        } else {
            assert_eq!(committed.value, PasswordStatus::Ready { remaining });
            history.record(committed.seq, anonymous.clone(), PasswordFailure, Denied);
        }
    }
    let pause = db.password_status(&locked).await.unwrap();
    let req = history.request();
    let denial = db.record_password_denial(req).await.unwrap();
    history.denied(denial.seq, SignInMethod::Password);
    let req = history.request();
    let paused = db
        .begin_password_sign_in(req, password_proof(version().await, 1), pending_input(2, 2))
        .await
        .unwrap();
    assert!(matches!(paused.value, PasswordStart::PasswordPaused { .. }));
    history.denied(paused.seq, SignInMethod::Password);
    assert_eq!(db.password_status(&locked).await.unwrap(), pause);
    assert!(
        db.lookup_web_session(session_id(2), &session_hash(2))
            .await
            .unwrap()
            .is_none()
    );

    let req = history.request();
    let pending = history.applied(
        db.begin_password_sign_in(req, password_proof(version().await, 2), pending_input(7, 7))
            .await,
        anonymous.clone(),
        PasswordAccepted(member),
    );
    assert_eq!(pending, PasswordStart::Pending);
    let pending = pending_input(7, 7).id;
    assert!(matches!(
        db.revoke_pending_password(history.mutation(&admin_actor), admin, pending)
            .await,
        Err(DbError::NotFound)
    ));
    let edit = history.mutation(&member_actor);
    history.applied(
        db.revoke_pending_password(edit, member, pending).await,
        member_actor.clone(),
        PendingPasswordRevoked(member, pending),
    );
    assert!(matches!(
        db.revoke_pending_password(history.mutation(&member_actor), member, pending)
            .await,
        Err(DbError::NotFound)
    ));
    let req = history.request();
    let expiring = PasswordProof {
        expires_at: history.next_time(),
        ..password_proof(version().await, 2)
    };
    assert_eq!(
        history.applied(
            db.begin_password_sign_in(req, expiring, pending_input(8, 8),)
                .await,
            anonymous.clone(),
            PasswordAccepted(member),
        ),
        PasswordStart::Pending
    );
    assert!(matches!(
        db.revoke_pending_password(
            history.mutation(&member_actor),
            member,
            pending_input(8, 8).id
        )
        .await,
        Err(DbError::NotFound)
    ));
    assert!(
        db.list_pending_passwords(member, page(None, 10))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    for id in [2, 6] {
        let grant = history
            .sign_in(
                &db,
                password_proof(version().await, 2),
                PasswordFactor::PasswordOnly,
                id,
            )
            .await;
        history.granted(grant, member, id);
    }
    let edit = history.mutation(&member_actor);
    history.applied(
        db.revoke_web_session(edit, session_id(6), session_id(2))
            .await,
        member_actor.clone(),
        WebSessionRevoked(member, session_id(2)),
    );
    assert!(
        db.lookup_web_session(session_id(2), &session_hash(2))
            .await
            .unwrap()
            .is_none()
    );

    let edit = history.mutation(&member_actor);
    history.applied(
        db.set_password(edit, member, version().await, password(20))
            .await,
        member_actor.clone(),
        PasswordSet(member),
    );
    let step = |n| VerifiedTotpStep {
        expires_at: time(NOW + 100),
        ..totp(n)
    };
    let enrollment = || {
        let mut draft = enrollment();
        draft.session = session_id(6);
        draft.confirmed_step = step(10);
        draft.recovery_codes.push(recovery_input(3));
        draft
    };
    let auth_version = version().await;
    for draft in [
        TotpEnrollment {
            session: session_id(2),
            ..enrollment()
        },
        TotpEnrollment {
            monotonic_deadline: 0,
            ..enrollment()
        },
    ] {
        assert!(matches!(
            db.enroll_totp(history.mutation(&member_actor), member, auth_version, draft)
                .await,
            Err(DbError::AuthenticationRejected)
        ));
        assert_eq!(version().await, auth_version);
        assert!(
            db.list_recovery_codes(member, page(None, 10))
                .await
                .unwrap()
                .items
                .is_empty()
        );
    }
    let edit = history.mutation(&member_actor);
    history.applied(
        db.enroll_totp(edit, member, auth_version, enrollment())
            .await,
        member_actor.clone(),
        TotpEnrolled(member),
    );
    let factor = |auth_version| PasswordFactor::Totp {
        user: member,
        auth_version,
        step: step(11),
    };
    let v = version().await;
    let grant = history
        .sign_in(&db, password_proof(v, 2), factor(v), 3)
        .await;
    history.granted(grant, member, 3);
    let replay = history
        .sign_in(&db, password_proof(v, 2), factor(v), 4)
        .await
        .unwrap();
    assert_eq!(replay.value, SignInOutcome::Rejected);
    history.denied(replay.seq, SignInMethod::Totp);

    let code = |id| PasswordFactor::RecoveryCode(recovery(id));
    let grant = history
        .sign_in(&db, password_proof(version().await, 2), code(1), 4)
        .await;
    history.granted(grant, member, 4);
    let replay = history
        .sign_in(&db, password_proof(version().await, 2), code(1), 5)
        .await
        .unwrap();
    assert_eq!(replay.value, SignInOutcome::Rejected);
    history.denied(replay.seq, SignInMethod::RecoveryCode);
    let code = recovery_input(3).id;
    assert!(matches!(
        db.revoke_recovery_code(history.mutation(&admin_actor), admin, code)
            .await,
        Err(DbError::NotFound)
    ));
    let edit = history.mutation(&member_actor);
    history.applied(
        db.revoke_recovery_code(edit, member, code).await,
        member_actor.clone(),
        RecoveryCodeRevoked(member, code),
    );
    for code in [code, recovery_input(1).id] {
        assert!(matches!(
            db.revoke_recovery_code(history.mutation(&member_actor), member, code)
                .await,
            Err(DbError::NotFound)
        ));
    }
    let revoked_code = history
        .sign_in(
            &db,
            password_proof(version().await, 2),
            PasswordFactor::RecoveryCode(recovery(3)),
            5,
        )
        .await
        .unwrap();
    assert_eq!(revoked_code.value, SignInOutcome::Rejected);
    history.denied(revoked_code.seq, SignInMethod::RecoveryCode);
    let edit = history.mutation(&member_actor);
    history.applied(
        db.remove_totp(
            edit,
            member,
            version().await,
            TotpRemovalProof::RecoveryCode(recovery(2)),
        )
        .await,
        member_actor.clone(),
        TotpRemoved(member),
    );

    let key = PasskeyId::from_bytes(vec![1]);
    let state = || PasskeyState::from_bytes(vec![2]);
    let edit = history.mutation(&member_actor);
    history.applied(
        db.register_passkey(
            edit,
            member,
            version().await,
            PasskeyRegistration {
                id: key.clone(),
                name: PasskeyName::new("Security key").unwrap(),
                state: state(),
                session: session_id(6),
                expires_at: time(NOW + 100),
                monotonic_deadline: u64::MAX,
            },
        )
        .await,
        member_actor.clone(),
        PasskeyRegistered(member),
    );
    let edit = history.mutation(&member_actor);
    history.applied(
        db.rename_passkey(edit, member, &key, PasskeyName::new("Desk key").unwrap())
            .await,
        member_actor.clone(),
        PasskeyRenamed(member),
    );
    let req = history.request();
    let stored = db.get_passkey(member, &key).await.unwrap().unwrap();
    history.granted(
        db.use_passkey(
            req,
            SignInAttempt::Prepared {
                proof: PasskeyProof {
                    user: member,
                    auth_version: version().await,
                    key: key.clone(),
                    key_version: stored.version,
                    challenge_id: [4; 32],
                    monotonic_deadline: u64::MAX,
                    expires_at: time(NOW + 100),
                    updated_state: state(),
                },
                session: session(5),
            },
        )
        .await,
        member,
        5,
    );
    let req = history.request();
    let rejected = db.use_passkey(req, SignInAttempt::Rejected).await.unwrap();
    assert_eq!(rejected.value, SignInOutcome::Rejected);
    history.denied(rejected.seq, SignInMethod::Passkey);
    let regression = db
        .record_passkey_counter_regression(history.request())
        .await
        .unwrap();
    history.record(
        regression.seq,
        Actor::Anonymous,
        PasskeyCounterRegression,
        Denied,
    );
    let edit = history.mutation(&member_actor);
    history.applied(
        db.revoke_other_web_sessions(edit, session_id(5)).await,
        member_actor.clone(),
        OtherWebSessionsRevoked(member, session_id(5), 3),
    );
    assert!(matches!(
        db.set_instance_settings(
            history.mutation(&member_actor),
            session_id(5),
            None,
            settings(1),
        )
        .await,
        Err(DbError::AuthenticationRejected)
    ));
    assert!(db.instance_settings().await.unwrap().is_none());
    let edit = history.mutation(&member_actor);
    history.applied(
        db.remove_passkey(edit, member, &key).await,
        member_actor,
        PasskeyRemoved(member),
    );
    let edit = history.mutation(&admin_actor);
    history.applied(
        db.disable_user(edit, member).await,
        admin_actor.clone(),
        UserDisabled(member),
    );
    assert!(
        db.list_web_sessions(member, page(None, 10))
            .await
            .unwrap()
            .items
            .is_empty()
    );

    let edit = history.mutation(&admin_actor);
    history.applied(
        db.set_instance_settings(edit, session_id(1), None, settings(1))
            .await,
        admin_actor.clone(),
        InstanceSettingsSet,
    );
    let edit = history.mutation(&admin_actor);
    history.applied(
        db.set_feature_flag(edit, Flag::Queue.into(), None, true)
            .await,
        admin_actor,
        FeatureFlagChanged {
            name: "queue".into(),
            enabled: true,
            version: 1,
        },
    );
    let before = db.instance_settings().await.unwrap().unwrap();
    let rejected = db
        .set_instance_settings(admin_mutation(100), session_id(1), None, settings(2))
        .await;
    assert!(matches!(rejected, Err(DbError::Conflict)));
    // A valid version does not bypass the writer's live admin-session check.
    for (actor, current) in [
        (admin_mutation(101), session_id(5)),
        (
            Mutation {
                actor: Actor::User { user: member },
                request: request(102),
            },
            session_id(5),
        ),
    ] {
        assert!(matches!(
            db.set_instance_settings(actor, current, Some(before.version), settings(2))
                .await,
            Err(DbError::AuthenticationRejected)
        ));
    }
    assert_eq!(db.instance_settings().await.unwrap(), Some(before));

    let actual = audit_since(&db, None).await;
    assert_eq!(actual, history.rows);
    assert_eq!(actual[0].principal(), None);
    assert_eq!(actual[1].principal(), None);
    // The actor's principal is not the account created by the operation.
    assert_eq!(actual[3].principal(), Some(admin));
    // TOTP and recovery rejections have a successful grant between them.
    // A page with room for one item must look past it to find the next match.
    let totp = actual
        .iter()
        .find(|entry| entry.action == SignInDenied(SignInMethod::Totp))
        .unwrap();
    let recovery = actual
        .iter()
        .find(|entry| entry.action == SignInDenied(SignInMethod::RecoveryCode))
        .unwrap();
    let filter = AuditFilter {
        result: Some(Denied),
        from: Some(totp.recorded_at),
        before: Some(Timestamp::from_unix_micros(
            recovery.recorded_at.as_unix_micros() + 1,
        )),
        ..AuditFilter::default()
    };
    let first = db.list_filtered_audit(page(None, 1), filter).await.unwrap();
    assert_eq!(first.items, std::slice::from_ref(totp));
    assert_eq!(first.next, Some(totp.seq));
    let last = db
        .list_filtered_audit(page(first.next, 1), filter)
        .await
        .unwrap();
    assert_eq!(last.items, std::slice::from_ref(recovery));
    assert_eq!(last.next, None);
    let exact = db
        .list_filtered_audit(
            page(None, 1),
            AuditFilter {
                request_id: Some(recovery.request.id),
                ..filter
            },
        )
        .await
        .unwrap();
    assert_eq!(exact, last);

    let events: Vec<_> = history
        .rows
        .into_iter()
        .map(|entry| OutboxEvent {
            seq: entry.seq,
            actor: entry.actor,
            kind: OutboxKind::Change(entry.action),
        })
        .collect();
    assert_eq!(outbox_since(&db, None).await, events);
}

/// A bucket survives an expired pause, but a successful sign-in clears it.
/// Distinct pairs have distinct audit IDs even when request IDs are shared.
pub async fn d47_password_lockout_audit<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let clock = TestClock::new(rt);
    let db = open(clock.clone()).await;
    claim(&db).await;
    let pair = attempt(1, 1);
    let other_pair = attempt(1, 2);
    let pause = async |pair: &PasswordAttempt, at| {
        let until = time(at + 900);
        // Same request correlation for both pairs must not alias them.
        for _ in 0..4 {
            db.record_password_failure(request(21), pair.clone())
                .await
                .unwrap();
        }
        let outcome = db
            .record_password_failure(request(22), pair.clone())
            .await
            .unwrap();
        assert_eq!(outcome.value, PasswordStatus::Paused { until });
        let audit = db
            .list_filtered_audit(
                page(OutboxSeq::new(outcome.seq.get() - 1), 1),
                AuditFilter {
                    result: Some(AuditResult::LockedOut),
                    ..AuditFilter::default()
                },
            )
            .await
            .unwrap();
        let entry = &audit.items[0];
        assert_eq!(entry.seq, outcome.seq);
        assert_eq!(entry.result, AuditResult::LockedOut);
        assert_eq!(entry.actor, Actor::Anonymous);
        assert_eq!(entry.request, request(22));
        assert_eq!(entry.recorded_at, time(at));
        let PasswordLockout(id, deadline) = entry.action else {
            panic!("missing lockout action")
        };
        assert_eq!(deadline, until);
        id
    };
    let first = pause(&pair, NOW).await;
    let other = pause(&other_pair, NOW).await;
    assert_ne!(first, other);
    let during = db
        .record_password_failure(request(23), pair.clone())
        .await
        .unwrap();
    let denial = &db
        .list_audit(page(OutboxSeq::new(during.seq.get() - 1), 1))
        .await
        .unwrap()
        .items[0];
    assert_eq!(
        (denial.action.clone(), denial.result),
        (PasswordFailure, Denied)
    );
    clock.set(NOW + 900);
    assert_eq!(pause(&pair, NOW + 900).await, first);
    clock.set(NOW + 1800);
    assert_eq!(
        start_password(&db, 24, proof(1, 1, 1, NOW + 1801))
            .await
            .unwrap()
            .value,
        PasswordStart::Pending
    );
    assert!(matches!(
        complete_password(
            &db,
            request(25),
            pending_presentation(24, 1),
            PasswordFactor::PasswordOnly,
            session(2)
        )
        .await
        .unwrap()
        .value,
        SignInOutcome::Granted(_)
    ));
    assert_ne!(pause(&pair, NOW + 1800).await, first);
}

struct History {
    clock: TestClock,
    rows: Vec<AuditEntry>,
    requests: u64,
}

impl History {
    async fn sign_in(
        &mut self,
        db: &impl Db,
        proof: PasswordProof,
        factor: PasswordFactor,
        session_number: u64,
    ) -> Result<Committed<SignInOutcome>, DbError> {
        let user = proof.user;
        let source = proof.attempt.source();
        self.request();
        let id = self.requests;
        let started = start_password(db, id, proof).await;
        assert_eq!(
            self.applied(started, Actor::Anonymous, PasswordAccepted(user)),
            PasswordStart::Pending
        );
        let mut pending = pending_presentation(id, 2);
        pending.source = source;
        complete_password(db, self.request(), pending, factor, session(session_number)).await
    }

    fn next_time(&self) -> Timestamp {
        time(NOW + self.requests as i64 + 1)
    }

    fn request(&mut self) -> Request {
        self.clock.set(NOW + self.requests as i64 + 1);
        self.requests += 1;
        request(self.requests)
    }

    fn mutation(&mut self, actor: &Actor) -> Mutation {
        Mutation {
            actor: actor.clone(),
            request: self.request(),
        }
    }

    fn applied<T>(
        &mut self,
        outcome: Result<Committed<T>, DbError>,
        actor: Actor,
        action: AuditAction,
    ) -> T {
        let committed = outcome.unwrap();
        self.record(committed.seq, actor, action, Applied);
        committed.value
    }

    fn granted(
        &mut self,
        outcome: Result<Committed<SignInOutcome>, DbError>,
        user: UserId,
        id: u64,
    ) {
        let granted = self.applied(
            outcome,
            Actor::User { user },
            SignedIn(user, session_id(id)),
        );
        assert!(matches!(granted, SignInOutcome::Granted(session) if session.id == session_id(id)));
    }

    fn denied(&mut self, seq: OutboxSeq, method: SignInMethod) {
        self.record(seq, Actor::Anonymous, SignInDenied(method), Denied);
    }

    fn record(
        &mut self,
        committed: OutboxSeq,
        actor: Actor,
        action: AuditAction,
        result: AuditResult,
    ) {
        let expected = self.rows.len() as i64 + 1;
        assert_eq!(committed, seq(expected));
        let mut row = audit_row(committed, self.requests, actor, action, result);
        row.recorded_at = time(NOW + self.requests as i64);
        self.rows.push(row);
    }
}
