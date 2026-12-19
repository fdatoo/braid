use super::*;

const CONTENDERS: [u64; 4] = [10, 11, 12, 13];

/// AD-5: the same challenge cannot grant twice even with assertions from
/// different keys, where comparing the key version alone cannot detect replay.
pub async fn ad_5_competing_passkey_challenge<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let db = Arc::new(open(TestClock::new(rt)).await);
    claim(db.as_ref()).await;
    let owner = user_id(1);
    let make_key = |n| PasskeyId::from_bytes(vec![n]);
    let registration = |n, expires_at, monotonic_deadline| PasskeyRegistration {
        id: make_key(n),
        name: PasskeyName::new("Hardware key").unwrap(),
        state: PasskeyState::from_bytes(vec![0]),
        session: session_id(1),
        expires_at,
        monotonic_deadline,
    };
    for (wall, monotonic) in [(time(NOW), u64::MAX), (time(NOW + 30), 0)] {
        assert!(matches!(
            db.register_passkey(
                admin_mutation(3),
                owner,
                1,
                registration(1, wall, monotonic)
            )
            .await,
            Err(DbError::AuthenticationRejected)
        ));
    }
    for n in [1, 2] {
        db.register_passkey(
            admin_mutation(2 + u64::from(n)),
            owner,
            u64::from(n),
            registration(n, time(NOW + 30), u64::MAX),
        )
        .await
        .unwrap();
    }
    let mut tasks = Vec::new();
    for n in [1, 2] {
        let key = make_key(n);
        let before = db.get_passkey(owner, &key).await.unwrap().unwrap();
        let attempt = move |monotonic_deadline, id| SignInAttempt::Prepared {
            proof: PasskeyProof {
                user: owner,
                auth_version: before.auth_version,
                key: key.clone(),
                key_version: before.version,
                challenge_id: [9; 32],
                expires_at: time(NOW + 30),
                monotonic_deadline,
                updated_state: PasskeyState::from_bytes(vec![n]),
            },
            session: session(id),
        };
        assert_eq!(
            db.use_passkey(request(5), attempt(0, 5))
                .await
                .unwrap()
                .value,
            SignInOutcome::Rejected,
        );
        let db = db.clone();
        tasks.push(async move {
            let id = u64::from(n) + 10;
            let result = db
                .use_passkey(request(id), attempt(u64::MAX, id))
                .await
                .unwrap();
            (n, id, result)
        });
    }
    let mut grants = 0;
    for (n, id, commit) in start_together(rt, tasks).await {
        let live = db
            .lookup_web_session(session_id(id), &session_hash(id))
            .await
            .unwrap();
        let key = db.get_passkey(owner, &make_key(n)).await.unwrap().unwrap();
        let page = db.list_passkeys(owner, page(None, 10)).await.unwrap();
        let metadata = page.items.iter().find(|item| item.id == key.id).unwrap();
        assert_eq!(metadata.created_at, time(NOW));
        match commit.value {
            SignInOutcome::Granted(session) => {
                grants += 1;
                assert_eq!(session.id, session_id(id));
                assert_eq!(live.unwrap().id, owner);
                assert_eq!(key.state.as_bytes(), [n]);
                assert_eq!(metadata.last_used_at, Some(time(NOW)));
            }
            SignInOutcome::Rejected => {
                assert!(live.is_none());
                assert_eq!(key.state.as_bytes(), [0]);
                assert_eq!(metadata.last_used_at, None);
            }
            other => panic!("unexpected sign-in: {other:?}"),
        }
    }
    assert_eq!(grants, 1);
}

/// AD-5: only one concurrent grant may spend the same TOTP step. Stale or
/// expired proofs and a conflicting session ID must not spend it.
pub async fn ad_5_concurrent_totp_step<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let clock = TestClock::new(rt);
    race_factor(rt, open(clock.clone()).await, &clock, Factor::Totp).await;
}

/// AD-5: only one concurrent grant may spend the same recovery code. A
/// committed denial is not a successful sign-in.
pub async fn ad_5_concurrent_recovery_code<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let clock = TestClock::new(rt);
    race_factor(rt, open(clock.clone()).await, &clock, Factor::Recovery).await;
}

/// AD-5: concurrent redemption of one invite creates exactly one member,
/// with one matching audit/outbox pair and no accounts for losing calls.
pub async fn ad_5_concurrent_invite<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let db = Arc::new(open(TestClock::new(rt)).await);
    claim(db.as_ref()).await;
    let selector = InviteSelector([1; 16]);
    let issued = db
        .issue_invite(
            admin_mutation(3),
            selector,
            invite_issued(1),
            time(NOW + 30),
        )
        .await
        .unwrap();
    assert!(matches!(
        db.redeem_invite(request(4), selector, invite_token(1), new_user(1))
            .await,
        Err(DbError::Conflict)
    ));
    assert!(matches!(
        db.redeem_invite(request(5), selector, invite_token(2), new_user(5))
            .await,
        Err(DbError::AuthenticationRejected)
    ));
    let history = start_together(
        rt,
        CONTENDERS.map(|id| {
            let db = db.clone();
            async move {
                let result = db
                    .redeem_invite(request(id), selector, invite_token(1), new_user(id))
                    .await;
                (id, result)
            }
        }),
    )
    .await;

    let mut grants = Vec::new();
    for (id, result) in history {
        let stored = db.lookup_login(&login(id)).await.unwrap();
        match result {
            Ok(commit) => {
                assert_eq!(commit.value.id, user_id(id));
                assert_eq!(commit.value.username, login(id));
                assert_eq!(commit.value.email, Some(alias(id)));
                assert_eq!(commit.value.role, InstanceRole::Member);
                assert_eq!(commit.value.status, AccountStatus::Enabled);
                assert_eq!(stored.unwrap().user, commit.value);
                grants.push(audit_row(
                    commit.seq,
                    id,
                    Actor::Anonymous,
                    AuditAction::InviteRedeemed(selector, user_id(id)),
                    AuditResult::Applied,
                ));
            }
            Err(DbError::AuthenticationRejected) => {
                assert!(stored.is_none(), "losing call created an account");
                assert!(db.lookup_login(&alias(id)).await.unwrap().is_none());
            }
            other => panic!("unexpected invite outcome: {other:?}"),
        }
    }
    assert_eq!(grants.len(), 1, "expected exactly one redemption");
    assert_changes(db.as_ref(), issued.seq, grants).await;
}

#[derive(Clone, Copy)]
enum Factor {
    Totp,
    Recovery,
}

impl Factor {
    fn method(self) -> SignInMethod {
        match self {
            Self::Totp => SignInMethod::Totp,
            Self::Recovery => SignInMethod::RecoveryCode,
        }
    }

    fn evidence(self, version: u64) -> PasswordFactor {
        match self {
            Self::Totp => totp_factor(1, version, 11),
            Self::Recovery => PasswordFactor::RecoveryCode(recovery(1)),
        }
    }
}

async fn race_factor<D: Db + 'static>(rt: &impl Runtime, db: D, clock: &TestClock, factor: Factor) {
    let db = Arc::new(db);
    claim(db.as_ref()).await;
    let version = async || {
        db.lookup_login(&login(1))
            .await
            .unwrap()
            .unwrap()
            .user
            .auth_version
    };
    db.enroll_totp(admin_mutation(3), user_id(1), version().await, enrollment())
        .await
        .unwrap();
    let stale = version().await;
    assert_eq!(
        start_password(db.as_ref(), 100, proof(1, stale, 1, NOW + 30))
            .await
            .unwrap()
            .value,
        PasswordStart::Pending
    );
    db.set_password(admin_mutation(4), user_id(1), stale, password(4))
        .await
        .unwrap();
    let current = version().await;
    clock.set(NOW - 1);
    assert_eq!(
        start_password(db.as_ref(), 101, proof(1, current, 1, NOW))
            .await
            .unwrap()
            .value,
        PasswordStart::Pending
    );
    clock.set(NOW);
    // Use distinct continuations so only reuse of the factor can block a
    // contender, not reuse of its pending password.
    for id in CONTENDERS {
        assert_eq!(
            start_password(db.as_ref(), id, proof(1, current, 1, NOW + 30))
                .await
                .unwrap()
                .value,
            PasswordStart::Pending
        );
    }
    let bucket = attempt(1, 1);
    let anchor = db
        .record_password_failure(request(5), bucket.clone())
        .await
        .unwrap();
    assert_eq!(anchor.value, PasswordStatus::Ready { remaining: 4 });

    let mut rows = Vec::new();
    for (id, invalid, version) in [(6, 100, stale), (7, 101, current)] {
        let denied = complete_password(
            db.as_ref(),
            request(id),
            pending_presentation(invalid, 1),
            factor.evidence(version),
            session(id),
        )
        .await
        .unwrap();
        assert_eq!(denied.value, SignInOutcome::Rejected);
        assert!(
            db.lookup_web_session(session_id(id), &session_hash(id))
                .await
                .unwrap()
                .is_none()
        );
        rows.push(denied_row(denied.seq, id, factor.method()));
    }
    assert!(matches!(
        complete_password(
            db.as_ref(),
            request(8),
            pending_presentation(CONTENDERS[0], 1),
            factor.evidence(current),
            session(1),
        )
        .await,
        Err(DbError::Conflict)
    ));
    assert_eq!(db.password_status(&bucket).await.unwrap(), anchor.value);
    assert_changes(db.as_ref(), anchor.seq, rows.clone()).await;

    let history = start_together(
        rt,
        CONTENDERS.map(|id| {
            let db = db.clone();
            async move {
                let commit = complete_password(
                    db.as_ref(),
                    request(id),
                    pending_presentation(id, 1),
                    factor.evidence(current),
                    session(id),
                )
                .await;
                (id, commit)
            }
        }),
    )
    .await;

    let mut granted = Vec::new();
    for (id, commit) in history {
        let commit = commit.unwrap();
        let owner = db
            .lookup_web_session(session_id(id), &session_hash(id))
            .await
            .unwrap();
        match commit.value {
            SignInOutcome::Granted(active) => {
                assert_eq!(active.id, session_id(id));
                assert_eq!(active.created_at, time(NOW));
                assert_eq!(active.expires_at, time(NOW + 30 * 24 * 60 * 60));
                assert_eq!(owner.unwrap().id, user_id(1));
                granted.push((commit.seq, active.id));
                rows.push(audit_row(
                    commit.seq,
                    id,
                    Actor::User { user: user_id(1) },
                    AuditAction::SignedIn(user_id(1), active.id),
                    AuditResult::Applied,
                ));
            }
            SignInOutcome::Rejected => {
                assert!(owner.is_none(), "denial created a session");
                rows.push(denied_row(commit.seq, id, factor.method()));
            }
            other => panic!("unexpected factor outcome: {other:?}"),
        }
    }
    assert_eq!(granted.len(), 1, "expected exactly one Granted outcome");
    let (winning_seq, winning_session) = granted[0];
    assert_eq!(winning_seq.get(), anchor.seq.get() + 3);
    let sessions = db
        .list_web_sessions(user_id(1), page(None, 10))
        .await
        .unwrap();
    let ids: Vec<_> = sessions.items.iter().map(|session| session.id).collect();
    assert_eq!(ids, [session_id(1), winning_session]);
    assert_eq!(sessions.next, None);
    assert_eq!(
        db.password_status(&bucket).await.unwrap(),
        PasswordStatus::Ready { remaining: 5 }
    );
    assert_changes(db.as_ref(), anchor.seq, rows).await;
}
