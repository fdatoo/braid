use super::*;

/// Checks metadata, coarse activity, and account-scoped revocation on both backends.
pub async fn wa_5_web_session_lifecycle<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    web_session_lifecycle_with_checkpoint(rt, open, async |_, _| ()).await;
}

/// Runs the web-session workload with a checkpoint after an activity update,
/// before revocation, so recovery has to preserve both client and activity.
pub async fn web_session_lifecycle_with_checkpoint<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
    checkpoint: impl AsyncFnOnce(&D, Timestamp),
) {
    let clock = TestClock::new(rt);
    let db = open(clock.clone()).await;
    db.rotate_setup_token(request(1), setup_issued(1))
        .await
        .unwrap();
    let admin = db
        .create_first_admin(request(2), setup_token(1), new_user(1), session(1))
        .await
        .unwrap()
        .value;
    let admin_client = admin.client.as_ref().unwrap();
    assert_eq!(admin_client.device_description(), "Device 1");
    assert_eq!(
        admin_client.ip_address(),
        "192.0.2.1".parse::<std::net::IpAddr>().unwrap()
    );
    assert_eq!(admin.created_at, time(NOW));
    assert_eq!(admin.last_used_at, Some(admin.created_at));
    assert_eq!(admin.expires_at, time(NOW + 30 * 24 * 60 * 60));

    let owner = user_id(2);
    let first = session_id(2);
    let current = session_id(3);
    let other = session_id(4);
    let owner_action = |id| Mutation {
        actor: Actor::User { user: owner },
        request: request(id),
    };
    db.create_user(admin_mutation(3), new_user(2))
        .await
        .unwrap();
    clock.set(NOW + 1);
    let mut grant = session(2);
    grant.client = WebSessionClient::new("Mobile browser", "192.0.2.99".parse().unwrap());
    let source = "2001:db8::2".parse().unwrap();
    let mut password = proof(2, 1, 7, NOW + 10);
    password.attempt = PasswordAttempt::new(login(2), source);
    assert_eq!(
        start_password(&db, 4, password).await.unwrap().value,
        PasswordStart::Pending
    );
    let granted = complete_password(
        &db,
        request(4),
        PendingPasswordPresentation {
            source,
            ..pending_presentation(4, 7)
        },
        PasswordFactor::PasswordOnly,
        grant,
    )
    .await
    .unwrap();
    let SignInOutcome::Granted(granted) = granted.value else {
        panic!("member sign-in was rejected");
    };
    let client = granted.client.as_ref().unwrap();
    assert_eq!(client.device_description(), "Mobile browser");
    assert_eq!(client.ip_address(), source);
    assert_eq!(granted.created_at, time(NOW + 1));
    assert_eq!(granted.last_used_at, Some(granted.created_at));
    assert_eq!(granted.expires_at, time(NOW + 1 + 30 * 24 * 60 * 60));
    assert_eq!(
        db.list_web_sessions(owner, page(None, 10))
            .await
            .unwrap()
            .items
            .as_slice(),
        std::slice::from_ref(&granted)
    );
    assert_eq!(
        db.list_web_sessions(user_id(1), page(None, 10))
            .await
            .unwrap()
            .items
            .as_slice(),
        std::slice::from_ref(&admin)
    );
    let mut head = None;
    for id in 3..=5 {
        let request_id = id + 2;
        assert_eq!(
            start_password(&db, request_id, proof(2, 1, 7, NOW + 10))
                .await
                .unwrap()
                .value,
            PasswordStart::Pending
        );
        let result = complete_password(
            &db,
            request(request_id),
            pending_presentation(request_id, 7),
            PasswordFactor::PasswordOnly,
            session(id),
        )
        .await
        .unwrap();
        assert!(matches!(result.value, SignInOutcome::Granted(_)));
        head = Some(result.seq);
    }

    let listed_first = async || {
        db.list_web_sessions(owner, page(None, 1))
            .await
            .unwrap()
            .items
            .remove(0)
    };
    let lookup = async |id, tag| db.lookup_web_session(id, &session_hash(tag)).await.unwrap();
    clock.set(NOW + 300);
    assert_eq!(lookup(first, 2).await.unwrap().id, owner);
    assert_eq!(listed_first().await, granted);
    clock.set(NOW + 301);
    assert!(lookup(first, 99).await.is_none());
    assert_eq!(
        db.lookup_web_session_with_activity(first, &session_hash(2), WebSessionActivity::Skip)
            .await
            .unwrap()
            .unwrap()
            .id,
        owner
    );
    assert_eq!(listed_first().await.last_used_at, Some(time(NOW + 1)));
    assert_eq!(lookup(first, 2).await.unwrap().id, owner);
    let touched = listed_first().await;
    assert_eq!(touched.last_used_at, Some(time(NOW + 301)));
    assert_eq!(touched.expires_at, granted.expires_at);
    assert_eq!(touched.client, granted.client);
    clock.set(NOW + 150);
    assert_eq!(lookup(first, 2).await.unwrap().id, owner);
    assert_eq!(listed_first().await, touched);
    assert!(audit_since(&db, head).await.is_empty());
    assert!(outbox_since(&db, head).await.is_empty());

    assert!(matches!(
        db.revoke_web_session(owner_action(7), current, admin.id)
            .await,
        Err(DbError::NotFound)
    ));
    assert!(matches!(
        db.revoke_other_web_sessions(owner_action(8), admin.id)
            .await,
        Err(DbError::AuthenticationRejected)
    ));
    assert!(matches!(
        db.revoke_other_web_sessions(mutation(9), current).await,
        Err(DbError::NotFound)
    ));
    assert!(outbox_since(&db, head).await.is_empty());

    checkpoint(&db, clock.now()).await;
    let single = db
        .revoke_web_session(owner_action(10), current, first)
        .await
        .unwrap();
    assert!(matches!(
        db.revoke_other_web_sessions(owner_action(11), first).await,
        Err(DbError::AuthenticationRejected)
    ));
    assert!(matches!(
        db.revoke_web_session(owner_action(12), first, other).await,
        Err(DbError::AuthenticationRejected)
    ));
    let bulk = db
        .revoke_other_web_sessions(owner_action(13), current)
        .await
        .unwrap();
    assert_eq!(bulk.value, 2);
    assert_changes(
        &db,
        head.unwrap(),
        vec![
            AuditEntry {
                recorded_at: time(NOW + 150),
                ..audit_row(
                    single.seq,
                    10,
                    Actor::User { user: owner },
                    AuditAction::WebSessionRevoked(owner, first),
                    AuditResult::Applied,
                )
            },
            AuditEntry {
                recorded_at: time(NOW + 150),
                ..audit_row(
                    bulk.seq,
                    13,
                    Actor::User { user: owner },
                    AuditAction::OtherWebSessionsRevoked(owner, current, 2),
                    AuditResult::Applied,
                )
            },
        ],
    )
    .await;

    clock.set(NOW + 1_000);
    assert!(lookup(first, 2).await.is_none());
    assert!(lookup(other, 4).await.is_none());
    assert!(lookup(session_id(5), 5).await.is_none());
    assert_eq!(lookup(current, 3).await.unwrap().id, owner);
    assert_eq!(lookup(admin.id, 1).await.unwrap().id, user_id(1));
    assert_eq!(
        db.list_web_sessions(owner, page(None, 10))
            .await
            .unwrap()
            .items
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        [current]
    );
    assert!(outbox_since(&db, Some(bulk.seq)).await.is_empty());

    // The owner's current session expires at exactly this instant.
    clock.set(NOW + 1 + 30 * 24 * 60 * 60);
    assert!(lookup(current, 3).await.is_none());
    assert!(matches!(
        db.revoke_other_web_sessions(owner_action(14), current)
            .await,
        Err(DbError::AuthenticationRejected)
    ));
    assert!(outbox_since(&db, Some(bulk.seq)).await.is_empty());
}
