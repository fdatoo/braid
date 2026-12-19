use super::*;

/// Checks that accepting a password creates only a pending sign-in, not a
/// session. A duplicate pending digest conflicts without side effects; a
/// stale proof commits an anonymous denial but does not reserve its digest.
pub async fn pending_password_sign_in<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let db = open(TestClock::new(rt)).await;
    claim(&db).await;
    let user = user_id(1);
    let account = async || db.lookup_login(&login(1)).await.unwrap().unwrap().user;
    let version = account().await.auth_version;
    // Password acceptance remains pending even on an account without TOTP.
    let sessions = async || db.list_web_sessions(user, page(None, 10)).await.unwrap();
    let initial_sessions = sessions().await;
    let bucket = attempt(1, 1);
    let failure = db
        .record_password_failure(request(3), bucket.clone())
        .await
        .unwrap();

    let begin = |id, version, tag| {
        db.begin_password_sign_in(
            request(id),
            proof(1, version, 1, NOW + 30),
            PendingPasswordHash::from_bytes([tag; 32]),
        )
    };
    let accepted = begin(4, version, 1).await.unwrap();
    assert_eq!(accepted.value, PasswordStart::Pending);
    assert!(matches!(begin(5, version, 1).await, Err(DbError::Conflict)));
    assert_eq!(sessions().await, initial_sessions);
    assert_eq!(account().await.auth_version, version);
    assert_eq!(db.password_status(&bucket).await.unwrap(), failure.value);

    let changed = db
        .set_password(admin_mutation(6), user, version, password(6))
        .await
        .unwrap();
    let denied = begin(7, version, 2).await.unwrap();
    assert_eq!(denied.value, PasswordStart::Rejected);
    assert_eq!(sessions().await, initial_sessions);
    assert_eq!(db.password_status(&bucket).await.unwrap(), failure.value);

    let live = account().await.auth_version;
    let retry = begin(8, live, 2).await.unwrap();
    assert_eq!(retry.value, PasswordStart::Pending);
    assert_eq!(sessions().await, initial_sessions);
    assert_eq!(account().await.auth_version, live);
    assert_eq!(db.password_status(&bucket).await.unwrap(), failure.value);

    assert_changes(
        &db,
        failure.seq,
        vec![
            accepted_row(accepted.seq, 4, user),
            audit_row(
                changed.seq,
                6,
                Actor::User { user },
                AuditAction::PasswordSet(user),
                AuditResult::Applied,
            ),
            denied_row(denied.seq, 7, SignInMethod::Password),
            accepted_row(retry.seq, 8, user),
        ],
    )
    .await;
}

/// A digest can be reused at its exact expiry even if cleanup has not yet
/// reached the expired proof. Once replaced, the digest is reserved again.
pub async fn pending_password_expired_digest_reuse<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    for backlog in [false, true] {
        let clock = TestClock::new(rt);
        let db = open(clock.clone()).await;
        claim(&db).await;
        let user = user_id(1);
        let version = db
            .lookup_login(&login(1))
            .await
            .unwrap()
            .unwrap()
            .user
            .auth_version;
        let start = |id, tag, until| {
            db.begin_password_sign_in(
                request(id),
                proof(1, version, 1, until),
                PendingPasswordHash::from_bytes([tag; 32]),
            )
        };

        let expires = NOW + 30;
        let tag = if backlog { 70 } else { 1 };
        for other in 1..tag {
            assert_eq!(
                start(u64::from(other) + 2, other, expires)
                    .await
                    .unwrap()
                    .value,
                PasswordStart::Pending
            );
        }
        let original = start(u64::from(tag) + 2, tag, expires).await.unwrap();
        assert_eq!(original.value, PasswordStart::Pending);
        clock.set(expires);
        let anchor = if backlog {
            // One unrelated start can leave some of the 70 expired rows in
            // SQLite. The largest fixture digest is still in that backlog.
            let unrelated = start(100, 99, expires + 10).await.unwrap();
            assert_eq!(unrelated.value, PasswordStart::Pending);
            unrelated.seq
        } else {
            original.seq
        };

        let replacement = start(101, tag, expires + 10)
            .await
            .expect("expired digest is reusable");
        assert_eq!(replacement.value, PasswordStart::Pending);
        assert!(matches!(
            start(102, tag, expires + 20).await,
            Err(DbError::Conflict)
        ));
        let mut entry = accepted_row(replacement.seq, 101, user);
        entry.recorded_at = time(expires);
        assert_changes(&db, anchor, vec![entry]).await;
    }
}

fn accepted_row(seq: OutboxSeq, request_id: u64, user: UserId) -> AuditEntry {
    audit_row(
        seq,
        request_id,
        Actor::Anonymous,
        AuditAction::PasswordAccepted(user),
        AuditResult::Applied,
    )
}

/// Records an already decided denial across a pause deadline without
/// changing either throttle, the account, or its sessions.
pub async fn record_password_denial<D: Db>(rt: &impl Runtime, open: impl AsyncFn(TestClock) -> D) {
    let clock = TestClock::new(rt);
    let db = open(clock.clone()).await;
    claim(&db).await;
    let user = user_id(1);
    let account = async || db.lookup_login(&login(1)).await.unwrap().unwrap().user;
    let sessions = async || db.list_web_sessions(user, page(None, 10)).await.unwrap();
    let initial = (account().await, sessions().await);

    let another_pair = attempt(1, 2);
    let other_status = db
        .record_password_failure(request(3), another_pair.clone())
        .await
        .unwrap()
        .value;
    let pair = attempt(1, 1);
    for id in 4..8 {
        db.record_password_failure(request(id), pair.clone())
            .await
            .unwrap();
    }
    let pause = db
        .record_password_failure(request(8), pair.clone())
        .await
        .unwrap();
    let deadline = NOW + 15 * 60;
    let paused = PasswordStatus::Paused {
        until: time(deadline),
    };
    assert_eq!(pause.value, paused);

    clock.set(deadline - 1);
    assert_eq!(db.password_status(&pair).await.unwrap(), paused);
    let denial = db.record_password_denial(request(9));
    clock.set(deadline);
    let committed = denial.await.unwrap();
    assert_eq!(
        db.password_status(&pair).await.unwrap(),
        PasswordStatus::Ready { remaining: 5 }
    );
    assert_eq!(
        db.password_status(&another_pair).await.unwrap(),
        other_status
    );
    assert_eq!((account().await, sessions().await), initial);

    // Reading at the earlier time distinguishes an untouched expired pause
    // from a cleared or overwritten bucket that is also ready at the deadline.
    clock.set(deadline - 1);
    assert_eq!(db.password_status(&pair).await.unwrap(), paused);
    let mut audit = denied_row(committed.seq, 9, SignInMethod::Password);
    audit.recorded_at = time(deadline);
    assert_changes(&db, pause.seq, vec![audit]).await;
}
