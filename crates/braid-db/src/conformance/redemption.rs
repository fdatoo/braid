use super::*;

const CONTENDERS: [u64; 4] = [10, 11, 12, 13];

/// AD-5: only one concurrent grant may spend the same TOTP step. Stale or
/// expired proofs and a conflicting session ID must not spend it.
pub async fn ad_5_concurrent_totp_step<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    race_factor(rt, open(TestClock::new(rt)).await, Factor::Totp).await;
}

/// AD-5: only one concurrent grant may spend the same recovery code. A
/// committed denial is not a successful sign-in.
pub async fn ad_5_concurrent_recovery_code<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    race_factor(rt, open(TestClock::new(rt)).await, Factor::Recovery).await;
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
        .issue_invite(admin_mutation(3), selector, invite_token(1), time(NOW + 30))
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
    let history = race_calls(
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
    for call in history {
        let (id, result) = call.value;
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

async fn claim(db: &impl Db) {
    db.rotate_setup_token(request(1), setup_token(1))
        .await
        .unwrap();
    db.create_first_admin(request(2), setup_token(1), new_user(1), session(1))
        .await
        .unwrap();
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

    async fn redeem(
        self,
        db: &impl Db,
        request: Request,
        proof: PasswordProof,
        session: NewWebSession,
    ) -> Result<Committed<SignInOutcome>, DbError> {
        match self {
            Self::Totp => {
                db.redeem_totp_step(
                    request,
                    SignInAttempt::Prepared {
                        proof: (proof, totp(11)),
                        session,
                    },
                )
                .await
            }
            Self::Recovery => {
                db.redeem_recovery_code(
                    request,
                    SignInAttempt::Prepared {
                        proof: (proof, recovery(1)),
                        session,
                    },
                )
                .await
            }
        }
    }
}

async fn race_factor<D: Db + 'static>(rt: &impl Runtime, db: D, factor: Factor) {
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
    let stale = proof(1, version().await, 1, NOW + 30);
    db.set_password(
        admin_mutation(4),
        user_id(1),
        stale.auth_version,
        password(4),
    )
    .await
    .unwrap();
    let current = version().await;
    let bucket = attempt(1, 1);
    let anchor = db
        .record_password_failure(request(5), bucket.clone())
        .await
        .unwrap();
    assert_eq!(anchor.value, PasswordStatus::Ready { remaining: 4 });

    let mut rows = Vec::new();
    for (id, invalid) in [(6, stale), (7, proof(1, current, 1, NOW))] {
        let denied = factor
            .redeem(db.as_ref(), request(id), invalid, session(id))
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
        factor
            .redeem(
                db.as_ref(),
                request(8),
                proof(1, current, 1, NOW + 30),
                session(1),
            )
            .await,
        Err(DbError::Conflict)
    ));
    assert_eq!(db.password_status(&bucket).await.unwrap(), anchor.value);
    assert_changes(db.as_ref(), anchor.seq, rows.clone()).await;

    let history = race_calls(
        rt,
        CONTENDERS.map(|id| {
            let db = db.clone();
            async move {
                let commit = factor
                    .redeem(
                        db.as_ref(),
                        request(id),
                        proof(1, current, 1, NOW + 30),
                        session(id),
                    )
                    .await;
                (id, commit)
            }
        }),
    )
    .await;

    let mut granted = Vec::new();
    for call in history {
        let (id, commit) = call.value;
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
