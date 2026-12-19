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

fn accepted_row(seq: OutboxSeq, request_id: u64, user: UserId) -> AuditEntry {
    audit_row(
        seq,
        request_id,
        Actor::Anonymous,
        AuditAction::PasswordAccepted(user),
        AuditResult::Applied,
    )
}
