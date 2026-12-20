use super::*;

/// A live session for another account or a different session for the same
/// account cannot substitute for the exact session bound to enrollment.
pub async fn wa_5_enrollment_session_recheck<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let clock = TestClock::new(rt);
    let db = open(clock.clone()).await;
    claim(&db).await;
    let owner = user_id(1);
    db.create_user(admin_mutation(3), new_user(2))
        .await
        .unwrap();
    for (id, user, browser, now) in [(4, 2, 2, NOW), (5, 1, 3, NOW + 1), (6, 1, 4, NOW + 1)] {
        clock.set(now);
        assert_eq!(
            start_password(&db, id, proof(user, 1, 1, now + 1))
                .await
                .unwrap()
                .value,
            PasswordStart::Pending
        );
        let granted = complete_password(
            &db,
            request(id),
            pending_presentation(id, 1),
            PasswordFactor::PasswordOnly,
            session(browser),
        )
        .await
        .unwrap();
        assert!(
            matches!(granted.value, SignInOutcome::Granted(grant) if grant.id == session_id(browser))
        );
    }
    let revoked = db
        .revoke_web_session(admin_mutation(7), session_id(1), session_id(4))
        .await
        .unwrap();
    let session_expiry = NOW + 30 * 24 * 60 * 60;
    let submit = |id, monotonic_deadline, expires_at| {
        db.enroll_totp(
            admin_mutation(8),
            owner,
            1,
            TotpEnrollment {
                session: session_id(id),
                monotonic_deadline,
                confirmed_step: VerifiedTotpStep {
                    expires_at,
                    ..totp(10)
                },
                ..enrollment()
            },
        )
    };
    for id in [2, 4, 9] {
        assert!(matches!(
            submit(id, u64::MAX, time(session_expiry + 1)).await,
            Err(DbError::AuthenticationRejected)
        ));
    }
    assert!(matches!(
        submit(3, clock.monotonic_micros(), time(session_expiry + 1)).await,
        Err(DbError::AuthenticationRejected)
    ));
    assert!(matches!(
        submit(3, u64::MAX, clock.now()).await,
        Err(DbError::AuthenticationRejected)
    ));
    // At the exact expiry of the original web session, the newer session is
    // still live. The code and draft remain valid in the writer's two clocks.
    clock.set(session_expiry);
    assert!(matches!(
        submit(1, u64::MAX, time(session_expiry + 1)).await,
        Err(DbError::AuthenticationRejected)
    ));
    assert_changes(&db, revoked.seq, vec![]).await;
    let account = db.lookup_login(&login(1)).await.unwrap().unwrap();
    assert!(account.totp.is_none());
    assert_eq!(account.user.auth_version, 1);
    assert!(
        db.list_recovery_codes(owner, page(None, 10))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    submit(3, u64::MAX, time(session_expiry + 1)).await.unwrap();
}

/// Checks owner boundaries, display metadata, cursors, and terminal states.
pub async fn wa_5_credential_lifecycle<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    credential_lifecycle_with_checkpoint(rt, open, async |_, _| ()).await;
}

/// Runs the same lifecycle workload with a checkpoint before revoking an
/// enrolled recovery code, after its owner and display hint were checked.
pub async fn credential_lifecycle_with_checkpoint<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
    checkpoint: impl AsyncFnOnce(&D, Timestamp),
) {
    let clock = TestClock::new(rt);
    let db = open(clock.clone()).await;
    assert_eq!(db.setup_token_metadata().await.unwrap(), None);
    assert!(matches!(
        db.check_setup_token(&setup_token(1)).await,
        Err(DbError::AuthenticationRejected)
    ));
    db.rotate_setup_token(request(1), setup_issued(1))
        .await
        .unwrap();
    db.check_setup_token(&setup_token(1)).await.unwrap();
    clock.set(NOW + 1);
    db.rotate_setup_token(request(2), setup_issued(2))
        .await
        .unwrap();
    assert!(matches!(
        db.check_setup_token(&setup_token(1)).await,
        Err(DbError::AuthenticationRejected)
    ));
    db.check_setup_token(&setup_token(2)).await.unwrap();
    assert_eq!(
        db.setup_token_metadata().await.unwrap(),
        Some(SetupTokenMetadata {
            display_hint: [2; 4],
            rotated_at: time(NOW + 1),
        })
    );
    assert!(matches!(
        db.create_first_admin(request(3), setup_token(1), new_user(1), session(1))
            .await,
        Err(DbError::AuthenticationRejected)
    ));
    let grant = db
        .create_first_admin(request(4), setup_token(2), new_user(1), session(1))
        .await
        .unwrap();
    let expiry = NOW + 1 + 30 * 24 * 60 * 60;
    assert_eq!(
        grant.value,
        WebSession {
            id: session_id(1),
            display_hint: [1; 4],
            created_at: time(NOW + 1),
            expires_at: time(expiry),
            last_used_at: Some(time(NOW + 1)),
            client: Some(session(1).client),
        }
    );
    let last_live = Timestamp::from_unix_micros(time(expiry).as_unix_micros() - 1);
    clock.set_time(last_live);
    assert_eq!(
        db.lookup_web_session(session_id(1), &session_hash(1))
            .await
            .unwrap(),
        Some(User {
            id: user_id(1),
            username: login(1),
            email: Some(alias(1)),
            role: InstanceRole::Admin,
            status: AccountStatus::Enabled,
            auth_version: 1,
        })
    );
    clock.set(expiry);
    assert_eq!(
        db.lookup_web_session(session_id(1), &session_hash(1))
            .await
            .unwrap(),
        None
    );
    clock.set(NOW);
    assert_eq!(db.setup_token_metadata().await.unwrap(), None);
    assert!(matches!(
        db.check_setup_token(&setup_token(2)).await,
        Err(DbError::NotFound)
    ));
    assert_eq!(
        db.list_web_sessions(user_id(1), page(None, 1))
            .await
            .unwrap()
            .items,
        [WebSession {
            last_used_at: Some(last_live),
            ..grant.value
        }]
    );
    db.create_user(admin_mutation(5), new_user(2))
        .await
        .unwrap();

    let first = InviteSelector([1; 16]);
    let second = InviteSelector([2; 16]);
    for (id, selector, until) in [(6, second, NOW + 2), (7, first, NOW + 3)] {
        db.issue_invite(
            admin_mutation(id),
            selector,
            invite_issued(id as u8),
            time(until),
        )
        .await
        .unwrap();
    }
    let invites = db.list_invites(page(None, 1)).await.unwrap();
    assert_eq!(invites.next, Some(first));
    assert_eq!(
        invites.items,
        [InviteMetadata {
            selector: first,
            display_hint: [7; 4],
            expires_at: time(NOW + 3)
        }]
    );
    assert_eq!(
        db.list_invites(page(invites.next, 1)).await.unwrap().items[0].selector,
        second
    );
    clock.set(NOW + 2);
    assert!(matches!(
        db.revoke_invite(admin_mutation(8), second).await,
        Err(DbError::NotFound)
    ));
    assert_eq!(
        db.list_invites(page(None, 2)).await.unwrap().items,
        invites.items
    );
    clock.set(NOW);

    let owner = user_id(1);
    let other = user_id(2);
    let mut repeated_id = recovery_input(2);
    repeated_id.id = recovery_input(1).id;
    let mut repeated_digest = recovery_input(2);
    repeated_digest.issued.hash = recovery(1);
    for duplicate in [repeated_id, repeated_digest] {
        assert!(matches!(
            db.enroll_totp(
                admin_mutation(9),
                owner,
                1,
                TotpEnrollment {
                    recovery_codes: vec![recovery_input(1), duplicate],
                    ..enrollment()
                },
            )
            .await,
            Err(DbError::InvalidInput)
        ));
    }
    db.enroll_totp(admin_mutation(9), owner, 1, enrollment())
        .await
        .unwrap();
    let code = recovery_input(1).id;
    let codes = db.list_recovery_codes(owner, page(None, 1)).await.unwrap();
    assert_eq!(
        codes.items,
        [RecoveryCodeMetadata {
            id: code,
            display_hint: [1; 4]
        }]
    );
    assert_eq!(codes.next, Some(code));
    assert!(
        db.list_recovery_codes(other, page(None, 2))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(matches!(
        db.revoke_recovery_code(admin_mutation(10), other, code)
            .await,
        Err(DbError::NotFound)
    ));
    checkpoint(&db, clock.now()).await;
    let revoked = db
        .revoke_recovery_code(admin_mutation(11), owner, code)
        .await
        .unwrap();
    assert_changes(
        &db,
        seq(revoked.seq.get() - 1),
        vec![audit_row(
            revoked.seq,
            11,
            Actor::User { user: owner },
            AuditAction::RecoveryCodeRevoked(owner, code),
            AuditResult::Applied,
        )],
    )
    .await;
    assert_eq!(
        db.list_recovery_codes(owner, page(None, 2))
            .await
            .unwrap()
            .items,
        db.list_recovery_codes(owner, page(Some(code), 2))
            .await
            .unwrap()
            .items
    );
    assert_eq!(
        start_password(&db, 21, proof(1, 2, 1, NOW + 20))
            .await
            .unwrap()
            .value,
        PasswordStart::Pending
    );
    for (request_id, code_tag) in [(12, 1), (20, 0)] {
        let denial = complete_password(
            &db,
            request(request_id),
            pending_presentation(21, 1),
            PasswordFactor::RecoveryCode(recovery(code_tag)),
            session(request_id),
        )
        .await
        .unwrap();
        assert_eq!(denial.value, SignInOutcome::Rejected);
    }

    for (id, user, version, expiry) in [
        (13, 1, 2, NOW + 20),
        (14, 1, 2, NOW + 30),
        (15, 2, 1, NOW + 10),
    ] {
        let started = db
            .begin_password_sign_in(
                request(id),
                proof(user, version, 1, expiry),
                pending_input(id, id as u8),
            )
            .await
            .unwrap();
        assert_eq!(started.value, PasswordStart::Pending);
    }
    let id = pending_input(13, 13).id;
    let listed = db
        .list_pending_passwords(owner, page(None, 1))
        .await
        .unwrap();
    assert_eq!(listed.next, Some(id));
    assert_eq!(
        listed.items,
        [PendingPasswordMetadata {
            id,
            display_hint: [13; 4],
            expires_at: time(NOW + 20),
        }]
    );
    assert!(matches!(
        db.begin_password_sign_in(request(21), proof(1, 2, 1, NOW + 20), pending_input(13, 21))
            .await,
        Err(DbError::Conflict)
    ));
    assert_eq!(
        db.list_pending_passwords(other, page(None, 9))
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    assert!(matches!(
        db.revoke_pending_password(admin_mutation(16), other, id)
            .await,
        Err(DbError::NotFound)
    ));
    let revoked = db
        .revoke_pending_password(admin_mutation(17), owner, id)
        .await
        .unwrap();
    assert_changes(
        &db,
        seq(revoked.seq.get() - 1),
        vec![audit_row(
            revoked.seq,
            17,
            Actor::User { user: owner },
            AuditAction::PendingPasswordRevoked(owner, id),
            AuditResult::Applied,
        )],
    )
    .await;
    assert!(matches!(
        db.revoke_pending_password(admin_mutation(18), owner, id)
            .await,
        Err(DbError::NotFound)
    ));
    assert!(matches!(
        db.begin_password_sign_in(request(22), proof(1, 2, 1, NOW + 20), pending_input(22, 13))
            .await,
        Err(DbError::Conflict)
    ));
    assert_eq!(
        db.list_pending_passwords(owner, page(None, 9))
            .await
            .unwrap()
            .items[0]
            .id,
        pending_input(14, 14).id
    );
    db.set_password(admin_mutation(19), owner, 2, password(19))
        .await
        .unwrap();
    assert!(
        db.list_pending_passwords(owner, page(None, 9))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    clock.set(NOW + 10);
    assert!(
        db.list_pending_passwords(other, page(None, 9))
            .await
            .unwrap()
            .items
            .is_empty()
    );
}

/// Runs concurrent revoke and redeem calls for each consumable kind. A
/// conflicting grant before the race must leave the credential available.
pub async fn ad_5_revoke_races_with_redemption<D: Db + 'static>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let db = Arc::new(open(TestClock::new(rt)).await);
    claim(db.as_ref()).await;
    let selector = InviteSelector([3; 16]);
    let issued = db
        .issue_invite(
            admin_mutation(3),
            selector,
            invite_issued(3),
            time(NOW + 30),
        )
        .await
        .unwrap();
    assert!(matches!(
        db.redeem_invite(request(4), selector, invite_token(3), new_user(1))
            .await,
        Err(DbError::Conflict)
    ));
    assert_eq!(db.list_invites(page(None, 1)).await.unwrap().items.len(), 1);
    let results = start_together(
        rt,
        [true, false].map(|revoke| {
            let db = db.clone();
            async move {
                if revoke {
                    db.revoke_invite(admin_mutation(5), selector)
                        .await
                        .map(|commit| commit.seq)
                } else {
                    db.redeem_invite(request(6), selector, invite_token(3), new_user(6))
                        .await
                        .map(|commit| commit.seq)
                }
            }
        }),
    )
    .await;
    let winner = match results.as_slice() {
        [Ok(seq), Err(DbError::AuthenticationRejected)] => audit_row(
            *seq,
            5,
            Actor::User { user: user_id(1) },
            AuditAction::InviteRevoked(selector),
            AuditResult::Applied,
        ),
        [Err(DbError::NotFound), Ok(seq)] => audit_row(
            *seq,
            6,
            Actor::Anonymous,
            AuditAction::InviteRedeemed(selector, user_id(6)),
            AuditResult::Applied,
        ),
        _ => panic!("invite race did not have exactly one winner: {results:?}"),
    };
    assert_eq!(
        db.lookup_login(&login(6)).await.unwrap().is_some(),
        winner.request == request(6)
    );
    assert_changes(db.as_ref(), issued.seq, vec![winner]).await;
    assert!(
        db.list_invites(page(None, 1))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(matches!(
        db.issue_invite(
            admin_mutation(7),
            selector,
            invite_issued(3),
            time(NOW + 30)
        )
        .await,
        Err(DbError::Conflict)
    ));

    let user = user_id(1);
    db.enroll_totp(admin_mutation(8), user, 1, enrollment())
        .await
        .unwrap();
    let anchor = start_password(db.as_ref(), 9, proof(1, 2, 1, NOW + 20))
        .await
        .unwrap();
    assert_eq!(anchor.value, PasswordStart::Pending);
    let code = recovery_input(1).id;
    assert!(matches!(
        complete_password(
            db.as_ref(),
            request(9),
            pending_presentation(9, 1),
            PasswordFactor::RecoveryCode(recovery(1)),
            session(1)
        )
        .await,
        Err(DbError::Conflict)
    ));
    assert_eq!(
        db.list_recovery_codes(user, page(None, 1))
            .await
            .unwrap()
            .items[0]
            .id,
        code
    );
    let results = start_together(
        rt,
        [true, false].map(|revoke| {
            let db = db.clone();
            async move {
                if revoke {
                    db.revoke_recovery_code(admin_mutation(10), user, code)
                        .await
                        .map(|commit| (commit.seq, None))
                } else {
                    complete_password(
                        db.as_ref(),
                        request(11),
                        pending_presentation(9, 1),
                        PasswordFactor::RecoveryCode(recovery(1)),
                        session(11),
                    )
                    .await
                    .map(|commit| (commit.seq, Some(commit.value)))
                }
            }
        }),
    )
    .await;
    let mut won_session = false;
    let rows = match results.as_slice() {
        [
            Ok((revoke, None)),
            Ok((redeem, Some(SignInOutcome::Rejected))),
        ] => vec![
            audit_row(
                *revoke,
                10,
                Actor::User { user },
                AuditAction::RecoveryCodeRevoked(user, code),
                AuditResult::Applied,
            ),
            denied_row(*redeem, 11, SignInMethod::RecoveryCode),
        ],
        [
            Err(DbError::NotFound),
            Ok((seq, Some(SignInOutcome::Granted(session)))),
        ] => {
            assert_eq!(session.id, session_id(11));
            won_session = true;
            vec![audit_row(
                *seq,
                11,
                Actor::User { user },
                AuditAction::SignedIn(user, session.id),
                AuditResult::Applied,
            )]
        }
        _ => panic!("recovery race did not have exactly one winner: {results:?}"),
    };
    assert_eq!(
        db.lookup_web_session(session_id(11), &session_hash(11))
            .await
            .unwrap()
            .is_some(),
        won_session
    );
    assert_eq!(
        db.list_recovery_codes(user, page(None, 2))
            .await
            .unwrap()
            .items,
        [RecoveryCodeMetadata {
            id: recovery_input(2).id,
            display_hint: [2; 4]
        }]
    );
    assert_changes(db.as_ref(), anchor.seq, rows).await;
}
