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
            pending_input(id, tag),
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

/// A selector or digest can be reused at its exact expiry, independently
/// of the other key and of bounded cleanup. Unexpired rows reserve both.
pub async fn pending_password_expired_key_reuse<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    for (backlog, reuse_selector, reuse_digest) in [
        (false, false, true),
        (true, false, true),
        (true, true, false),
        (true, true, true),
    ] {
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
        let start = |request_id, selector, tag, until| {
            db.begin_password_sign_in(
                request(request_id),
                proof(1, version, 1, until),
                pending_input(selector, tag),
            )
        };

        let expires = NOW + 30;
        let tag: u8 = if backlog { 72 } else { 2 };
        for other in 1..tag {
            assert_eq!(
                start(u64::from(other) + 2, other.into(), other, expires)
                    .await
                    .unwrap()
                    .value,
                PasswordStart::Pending
            );
        }
        let original = start(u64::from(tag) + 2, tag.into(), tag, expires)
            .await
            .unwrap();
        assert_eq!(original.value, PasswordStart::Pending);
        // Use two distinct expired rows when testing both keys at once.
        let selector = if reuse_selector {
            u64::from(tag - 1)
        } else {
            101
        };
        let digest = if reuse_digest { tag } else { 101 };
        assert!(matches!(
            start(101, selector, digest, expires + 10).await,
            Err(DbError::Conflict)
        ));
        clock.set(expires);
        let anchor = if backlog {
            // One unrelated start reclaims only 64 rows in SQLite. The
            // selectors and digests under test sort beyond that batch.
            let unrelated = start(100, 100, 100, expires + 10).await.unwrap();
            assert_eq!(unrelated.value, PasswordStart::Pending);
            unrelated.seq
        } else {
            original.seq
        };

        let replacement = start(101, selector, digest, expires + 10)
            .await
            .expect("expired selector and digest are reusable");
        assert_eq!(replacement.value, PasswordStart::Pending);
        assert!(matches!(
            start(102, 102, digest, expires + 20).await,
            Err(DbError::Conflict)
        ));
        assert!(matches!(
            start(103, selector, 103, expires + 20).await,
            Err(DbError::Conflict)
        ));
        let mut entry = accepted_row(replacement.seq, 101, user);
        entry.recorded_at = time(expires);
        assert_changes(&db, anchor, vec![entry]).await;
    }
    assert_mixed_key_conflicts(rt, open).await;
}

async fn assert_mixed_key_conflicts<D: Db>(rt: &impl Runtime, open: impl AsyncFn(TestClock) -> D) {
    let clock = TestClock::new(rt);
    let db = open(clock.clone()).await;
    claim(&db).await;
    let expires = NOW + 30;
    let start = |request_id, selector, digest, until| {
        db.begin_password_sign_in(
            request(request_id),
            proof(1, 1, 1, until),
            pending_input(selector, digest),
        )
    };
    assert_eq!(
        start(3, 1, 1, expires).await.unwrap().value,
        PasswordStart::Pending
    );
    let live = start(4, 2, 2, expires + 30).await.unwrap();
    assert_eq!(live.value, PasswordStart::Pending);
    let owner = user_id(1);
    let list = async || {
        db.list_pending_passwords(owner, page(None, 10))
            .await
            .unwrap()
    };
    let before = list().await;
    assert_eq!(before.items.len(), 2);

    clock.set(expires);
    // In each request one key is unreserved, but the other key is still live.
    assert!(matches!(
        start(5, 1, 2, expires + 30).await,
        Err(DbError::Conflict)
    ));
    assert!(matches!(
        start(6, 2, 1, expires + 30).await,
        Err(DbError::Conflict)
    ));
    assert_changes(&db, live.seq, vec![]).await;
    assert_eq!(list().await.items, before.items[1..]);

    // At the earlier time, the original expired row must still be there.
    // A conflict must roll back even the deletion staged for key reuse.
    clock.set(expires - 1);
    assert_eq!(list().await, before);
}

/// Expired continuations cannot be revoked, whether cleanup has removed
/// them or left them in a backlog. Unexpired continuations still revoke.
pub async fn pending_password_expired_revocation<D: Db>(
    rt: &impl Runtime,
    open: impl AsyncFn(TestClock) -> D,
) {
    let clock = TestClock::new(rt);
    let db = open(clock.clone()).await;
    claim(&db).await;
    let expires = NOW + 30;
    let start = |tag: u8, until| {
        db.begin_password_sign_in(
            request(u64::from(tag) + 2),
            proof(1, 1, 1, until),
            pending_input(tag.into(), tag),
        )
    };
    for tag in 1..=65 {
        assert_eq!(
            start(tag, expires).await.unwrap().value,
            PasswordStart::Pending
        );
    }
    let anchor = start(66, expires).await.unwrap();
    assert_eq!(anchor.value, PasswordStart::Pending);
    let owner = user_id(1);
    let expired = pending_input(66, 66).id;
    let revoke = |request_id, id| db.revoke_pending_password(admin_mutation(request_id), owner, id);

    clock.set(expires);
    assert!(matches!(revoke(69, expired).await, Err(DbError::NotFound)));
    clock.set(expires + 1);
    assert!(matches!(revoke(70, expired).await, Err(DbError::NotFound)));
    assert_changes(&db, anchor.seq, vec![]).await;
    clock.set(expires - 1);
    let last = db
        .list_pending_passwords(owner, page(Some(pending_input(65, 65).id), 10))
        .await
        .unwrap();
    assert_eq!(last.items.len(), 1);
    assert_eq!(last.items[0].id, expired);
    clock.set(expires + 1);

    // One successful start cleans up at most 64 rows in SQLite. Selector
    // 66 sorts after that batch, but must behave as absent on both adapters.
    let live = start(100, expires + 30).await.unwrap();
    assert_eq!(live.value, PasswordStart::Pending);
    assert!(matches!(revoke(103, expired).await, Err(DbError::NotFound)));
    let live_id = pending_input(100, 100).id;
    let revoked = revoke(104, live_id).await.unwrap();
    assert!(matches!(revoke(105, live_id).await, Err(DbError::NotFound)));
    assert!(
        db.list_pending_passwords(owner, page(None, 10))
            .await
            .unwrap()
            .items
            .is_empty()
    );

    let mut accepted = accepted_row(live.seq, 102, owner);
    accepted.recorded_at = time(expires + 1);
    let mut audit = audit_row(
        revoked.seq,
        104,
        Actor::User { user: owner },
        AuditAction::PendingPasswordRevoked(owner, live_id),
        AuditResult::Applied,
    );
    audit.recorded_at = time(expires + 1);
    assert_changes(&db, anchor.seq, vec![accepted, audit]).await;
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
