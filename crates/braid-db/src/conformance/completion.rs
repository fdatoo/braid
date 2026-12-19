use super::*;

/// The same credential-dependent checks protect both the MFA lookup and the
/// writer. Each rejection leaves the pending credential and factors unchanged.
pub async fn wa_5_pending_completion_checks<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let clock = TestClock::new(rt);
    let db = open(clock.clone()).await;
    claim(&db).await;
    let user = user_id(1);
    db.enroll_totp(admin_mutation(3), user, 1, enrollment())
        .await
        .unwrap();
    for id in 10..=13 {
        assert_eq!(
            start_password(&db, id, proof(1, 2, 1, NOW + 30))
                .await
                .unwrap()
                .value,
            PasswordStart::Pending
        );
    }
    let exact = pending_presentation(10, 1);
    let found = db.lookup_pending_password(&exact).await.unwrap().unwrap();
    assert_eq!((found.user, found.auth_version), (user, 2));
    assert_eq!(found.totp.unwrap().as_ciphertext(), [1, 2, 3]);
    let mapped = PendingPasswordPresentation {
        source: "::ffff:192.0.2.1".parse().unwrap(),
        ..pending_presentation(10, 1)
    };
    assert!(db.lookup_pending_password(&mapped).await.unwrap().is_some());
    let wrong_digest = PendingPasswordPresentation {
        hash: PendingPasswordHash::from_bytes([0xf0; 32]),
        ..pending_presentation(10, 1)
    };
    for bad in [
        wrong_digest,
        pending_presentation(10, 2),
        pending_presentation(90, 1),
    ] {
        assert_lookup_and_completion_rejected(&db, bad, 2).await;
    }
    for factor in [
        PasswordFactor::PasswordOnly,
        totp_factor(2, 2, 11),
        totp_factor(1, 1, 11),
    ] {
        let result = complete_password(
            &db,
            request(30),
            pending_presentation(10, 1),
            factor,
            session(30),
        )
        .await
        .unwrap();
        assert_eq!(result.value, SignInOutcome::Rejected);
    }
    assert!(db.lookup_pending_password(&exact).await.unwrap().is_some());
    db.revoke_pending_password(admin_mutation(31), user, pending_presentation(11, 1).id)
        .await
        .unwrap();
    assert_lookup_and_completion_rejected(&db, pending_presentation(11, 1), 2).await;
    clock.set(NOW + 30);
    assert_lookup_and_completion_rejected(&db, pending_presentation(12, 1), 2).await;
    clock.set(NOW);

    let pair = attempt(1, 1);
    let mut status = PasswordStatus::Ready { remaining: 5 };
    for id in 40..45 {
        status = db
            .record_password_failure(request(id), pair.clone())
            .await
            .unwrap()
            .value;
    }
    let PasswordStatus::Paused { until } = status else {
        panic!("fifth failure did not pause the pair");
    };
    let before_pause_denial = db
        .list_pending_passwords(user, page(None, 10))
        .await
        .unwrap();
    assert!(db.lookup_pending_password(&exact).await.unwrap().is_none());
    let result = complete_password(&db, request(45), exact, totp_factor(1, 2, 11), session(45))
        .await
        .unwrap();
    assert_eq!(result.value, SignInOutcome::PasswordPaused { until });
    assert_eq!(db.password_status(&pair).await.unwrap(), status);
    assert_eq!(
        db.list_pending_passwords(user, page(None, 10))
            .await
            .unwrap(),
        before_pause_denial
    );

    // The first-factor check must still bind the same live account settings.
    start_password(&db, 50, proof(1, 2, 2, NOW + 30))
        .await
        .unwrap();
    db.set_password(admin_mutation(51), user, 2, password(51))
        .await
        .unwrap();
    assert_lookup_and_completion_rejected(&db, pending_presentation(50, 2), 2).await;
    start_password(&db, 52, proof(1, 3, 2, NOW + 30))
        .await
        .unwrap();
    db.disable_user(admin_mutation(53), user).await.unwrap();
    assert_lookup_and_completion_rejected(&db, pending_presentation(52, 2), 3).await;
    let disabled = db.lookup_login(&login(1)).await.unwrap().unwrap().user;
    assert_eq!(disabled.status, AccountStatus::Disabled);
    assert_eq!(
        start_password(&db, 54, proof(1, disabled.auth_version, 2, NOW + 30))
            .await
            .unwrap()
            .value,
        PasswordStart::Rejected
    );
    assert!(
        db.list_web_sessions(user, page(None, 10))
            .await
            .unwrap()
            .items
            .is_empty()
    );
}

async fn assert_lookup_and_completion_rejected(
    db: &impl Db,
    pending: PendingPasswordPresentation,
    version: u64,
) {
    assert!(
        db.lookup_pending_password(&pending)
            .await
            .unwrap()
            .is_none()
    );
    let denied = complete_password(
        db,
        request(99),
        pending,
        totp_factor(1, version, 11),
        session(99),
    )
    .await
    .unwrap();
    assert_eq!(denied.value, SignInOutcome::Rejected);
    assert!(
        db.lookup_web_session(session_id(99), &session_hash(99))
            .await
            .unwrap()
            .is_none()
    );
}

/// AD-5: one pending proof grants at most one session, even when competing
/// requests have independently valid factors. Revocation races with the grant
/// on the same row; a losing attempt never spends its factor.
pub async fn ad_5_pending_completion_races<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let db = Arc::new(open(TestClock::new(rt)).await);
    claim(db.as_ref()).await;
    let user = user_id(1);
    db.enroll_totp(admin_mutation(3), user, 1, enrollment())
        .await
        .unwrap();
    let pending = |id| pending_presentation(id, 1);
    let proof = || proof(1, 2, 1, NOW + 30);
    let factor = |use_totp| {
        if use_totp {
            totp_factor(1, 2, 11)
        } else {
            PasswordFactor::RecoveryCode(recovery(1))
        }
    };
    let started = start_password(db.as_ref(), 4, proof()).await.unwrap();
    let results = start_together(
        rt,
        [true, false].map(|use_totp| {
            let db = db.clone();
            async move {
                let id = if use_totp { 5 } else { 6 };
                let commit = complete_password(
                    db.as_ref(),
                    request(id),
                    pending(4),
                    factor(use_totp),
                    session(id),
                )
                .await
                .unwrap();
                (id, use_totp, commit)
            }
        }),
    )
    .await;
    let mut winner = None;
    let mut audit = Vec::new();
    for (id, use_totp, commit) in results {
        let stored = db
            .lookup_web_session(session_id(id), &session_hash(id))
            .await
            .unwrap();
        match commit.value {
            SignInOutcome::Granted(session) => {
                assert!(
                    winner.replace(use_totp).is_none(),
                    "one continuation granted twice"
                );
                assert_eq!(stored.unwrap().id, user);
                audit.push(audit_row(
                    commit.seq,
                    id,
                    Actor::User { user },
                    AuditAction::SignedIn(user, session.id),
                    AuditResult::Applied,
                ));
            }
            SignInOutcome::Rejected => {
                assert!(stored.is_none());
                audit.push(denied_row(commit.seq, id, factor(use_totp).method()));
            }
            other => panic!("unexpected completion outcome: {other:?}"),
        }
    }
    assert_changes(db.as_ref(), started.seq, audit).await;
    assert!(
        db.lookup_pending_password(&pending(4))
            .await
            .unwrap()
            .is_none()
    );
    start_password(db.as_ref(), 7, proof()).await.unwrap();
    let retry = complete_password(
        db.as_ref(),
        request(8),
        pending(7),
        factor(!winner.unwrap()),
        session(8),
    )
    .await
    .unwrap();
    assert!(
        matches!(retry.value, SignInOutcome::Granted(_)),
        "losing attempt spent its factor"
    );

    let anchor = start_password(db.as_ref(), 9, proof()).await.unwrap();
    let results = start_together(
        rt,
        [true, false].map(|revoke| {
            let db = db.clone();
            async move {
                if revoke {
                    db.revoke_pending_password(admin_mutation(10), user, pending(9).id)
                        .await
                        .map(|commit| (commit.seq, None))
                } else {
                    complete_password(
                        db.as_ref(),
                        request(11),
                        pending(9),
                        totp_factor(1, 2, 12),
                        session(11),
                    )
                    .await
                    .map(|commit| (commit.seq, Some(commit.value)))
                }
            }
        }),
    )
    .await;
    let (granted, rows) = match results.as_slice() {
        [
            Ok((revoked, None)),
            Ok((denied, Some(SignInOutcome::Rejected))),
        ] => (
            false,
            vec![
                audit_row(
                    *revoked,
                    10,
                    Actor::User { user },
                    AuditAction::PendingPasswordRevoked(user, pending(9).id),
                    AuditResult::Applied,
                ),
                denied_row(*denied, 11, SignInMethod::Totp),
            ],
        ),
        [
            Err(DbError::NotFound),
            Ok((seq, Some(SignInOutcome::Granted(session)))),
        ] => (
            true,
            vec![audit_row(
                *seq,
                11,
                Actor::User { user },
                AuditAction::SignedIn(user, session.id),
                AuditResult::Applied,
            )],
        ),
        other => panic!("revocation and completion did not have one winner: {other:?}"),
    };
    assert_changes(db.as_ref(), anchor.seq, rows).await;
    assert_eq!(
        db.lookup_web_session(session_id(11), &session_hash(11))
            .await
            .unwrap()
            .is_some(),
        granted
    );
    assert!(
        db.lookup_pending_password(&pending(9))
            .await
            .unwrap()
            .is_none()
    );
}
