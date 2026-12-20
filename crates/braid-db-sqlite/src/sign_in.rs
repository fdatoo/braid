use crate::{accounts, effects, factors, sql, storage};
use braid_db::{
    AccountStatus, AuditAction, AuditResult, Committed, DbError, EncryptedTotpSecret, Mutation,
    NewPendingPassword, NewWebSession, Page, PageRequest, PasswordAttempt, PasswordCompletion,
    PasswordFactor, PasswordProof, PasswordStart, PasswordStatus, PasswordThrottle,
    PasswordThrottleId, PendingPasswordContext, PendingPasswordHash, PendingPasswordMetadata,
    PendingPasswordPresentation, Request, SignInAttempt, SignInMethod, SignInOutcome, User,
    WebSession, WebSessionClient, WebSessionHash,
};
use braid_types::{Actor, PendingPasswordId, Timestamp, UserId, WebSessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params, types::Type};
use std::net::IpAddr;

pub(crate) fn password_status(
    conn: &Connection,
    now: Timestamp,
    attempt: &PasswordAttempt,
) -> Result<PasswordStatus, DbError> {
    Ok(throttle(conn, attempt)?
        .map(|(_, throttle)| throttle)
        .unwrap_or_default()
        .status(now))
}

pub(crate) fn record_password_failure(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    attempt: PasswordAttempt,
) -> Result<Committed<PasswordStatus>, DbError> {
    let bucket = throttle(tx, &attempt)?;
    let mutation = Mutation {
        actor: Actor::Anonymous,
        request,
    };
    let next = match bucket
        .map(|(_, throttle)| throttle)
        .unwrap_or_default()
        .after_failure(now)
    {
        Ok(next) => next.stored(),
        Err(DbError::PasswordPaused { until }) => {
            return effects::record(
                tx,
                mutation,
                now,
                AuditAction::PasswordFailure,
                AuditResult::Denied,
                PasswordStatus::Paused { until },
            );
        }
        Err(error) => return Err(error),
    };
    let (remaining, paused_until, action, result) = match next {
        PasswordStatus::Ready { remaining } => (
            Some(remaining),
            None,
            AuditAction::PasswordFailure,
            AuditResult::Denied,
        ),
        PasswordStatus::Paused { until } => {
            let (id, _) = bucket.ok_or_else(|| {
                storage(sql::invalid_column(
                    2,
                    Type::Null,
                    "paused throttle has no audit ID",
                ))
            })?;
            (
                None,
                Some(until.as_unix_micros()),
                AuditAction::PasswordLockout(id, until),
                AuditResult::LockedOut,
            )
        }
    };
    let committed = effects::record(tx, mutation, now, action, result, next)?;
    let id = bucket.map_or(committed.seq, |(id, _)| id.position());
    tx.execute(
        "INSERT INTO password_throttles (login, source, remaining, paused_until, audit_id)
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (login, source) DO UPDATE
         SET remaining = excluded.remaining, paused_until = excluded.paused_until",
        (
            attempt.login().as_str(),
            source_key(attempt.source()),
            remaining,
            paused_until,
            id.get(),
        ),
    )
    .map_err(storage)?;
    Ok(committed)
}

fn throttle(
    conn: &Connection,
    attempt: &PasswordAttempt,
) -> Result<Option<(PasswordThrottleId, PasswordThrottle)>, DbError> {
    conn.query_row(
        "SELECT remaining, paused_until, audit_id FROM password_throttles
             WHERE login = ?1 AND source = ?2",
        (attempt.login().as_str(), source_key(attempt.source())),
        |row| {
            let status = match row.get(0)? {
                Some(remaining) => PasswordStatus::Ready { remaining },
                None => PasswordStatus::Paused {
                    until: sql::timestamp(row, 1)?,
                },
            };
            let throttle = PasswordThrottle::from_stored(status)
                .ok_or_else(|| sql::invalid_column(0, Type::Integer, "invalid throttle state"))?;
            Ok((
                PasswordThrottleId::from_position(sql::seq(row, 2)?),
                throttle,
            ))
        },
    )
    .optional()
    .map_err(storage)
}

fn source_key(source: IpAddr) -> [u8; 16] {
    match source.to_canonical() {
        IpAddr::V4(addr) => addr.to_ipv6_mapped().octets(),
        IpAddr::V6(addr) => addr.octets(),
    }
}

pub(crate) fn begin_password_sign_in(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    proof: PasswordProof,
    pending: NewPendingPassword,
) -> Result<Committed<PasswordStart>, DbError> {
    let outcome = match check_password_proof(tx, now, &proof) {
        Ok(_) => {
            let selector = pending.id.as_bytes();
            let digest = pending.issued.hash.as_bytes();
            let now_micros = now.as_unix_micros();
            // Neither unique key is reserved by an expired row, even outside
            // the batch reclaimed below. The savepoint rolls this back if
            // either key still conflicts with an unexpired row.
            tx.execute(
                "DELETE FROM pending_password_sign_ins
                 WHERE (id = ?1 OR digest = ?2) AND expires_at <= ?3",
                (selector, digest, now_micros),
            )
            .map_err(storage)?;
            let inserted = tx
                .execute(
                    "INSERT INTO pending_password_sign_ins
                        (id, digest, display_hint, user_id, auth_version, login, source, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT DO NOTHING",
                    params![
                        selector,
                        digest,
                        pending.issued.display_hint,
                        proof.user.as_bytes(),
                        i64::try_from(proof.auth_version).map_err(|_| DbError::InvalidInput)?,
                        proof.attempt.login().as_str(),
                        source_key(proof.attempt.source()),
                        proof.expires_at.as_unix_micros(),
                    ],
                )
                .map_err(storage)?;
            if inserted == 0 {
                return Err(DbError::Conflict);
            }
            // Do bounded cleanup on successful starts. This prunes only
            // expired rows and avoids an independent writer or timer.
            tx.execute(
                "DELETE FROM pending_password_sign_ins WHERE id IN (
                     SELECT id FROM pending_password_sign_ins WHERE expires_at <= ?1
                     ORDER BY expires_at, id LIMIT 64
                 )",
                [now_micros],
            )
            .map_err(storage)?;
            return effects::applied(
                tx,
                Mutation {
                    actor: Actor::Anonymous,
                    request,
                },
                now,
                AuditAction::PasswordAccepted(proof.user),
                PasswordStart::Pending,
            );
        }
        Err(DbError::AuthenticationRejected) => PasswordStart::Rejected,
        Err(DbError::PasswordPaused { until }) => PasswordStart::PasswordPaused { until },
        Err(error) => return Err(error),
    };
    record_denial(tx, now, request, SignInMethod::Password, outcome)
}

pub(crate) fn list_pending_passwords(
    tx: &Transaction<'_>,
    now: Timestamp,
    owner: UserId,
    page: PageRequest<PendingPasswordId>,
) -> Result<Page<PendingPasswordMetadata, PendingPasswordId>, DbError> {
    let account = accounts::require_user(tx, owner)?;
    if account.status == AccountStatus::Disabled {
        return Ok(Page {
            items: Vec::new(),
            next: None,
        });
    }
    let mut stmt = tx
        .prepare(
            "SELECT p.id, p.display_hint, p.expires_at FROM pending_password_sign_ins AS p
         JOIN login_keys AS k ON k.login = p.login AND k.user_id = p.user_id
         WHERE p.user_id = ?1 AND p.id > ?2 AND p.revoked_at IS NULL
             AND p.expires_at > ?3 AND p.auth_version = ?4
         ORDER BY p.id LIMIT ?5",
        )
        .map_err(storage)?;
    let after = page.after.as_ref().map_or(&[][..], |id| &id.as_bytes()[..]);
    let items = stmt
        .query_map(
            (
                owner.as_bytes(),
                after,
                now.as_unix_micros(),
                i64::try_from(account.auth_version).map_err(storage)?,
                sql::limit_plus_one(page.limit),
            ),
            |row| {
                Ok(PendingPasswordMetadata {
                    id: sql::id(row, 0, PendingPasswordId::from_bytes)?,
                    display_hint: row.get(1)?,
                    expires_at: sql::timestamp(row, 2)?,
                })
            },
        )
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    Ok(sql::page(items, page.limit, |pending| pending.id))
}

pub(crate) fn revoke_pending_password(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    owner: UserId,
    id: PendingPasswordId,
) -> Result<Committed<()>, DbError> {
    let revoked = tx
        .execute(
            "UPDATE pending_password_sign_ins SET revoked_at = ?3
             WHERE id = ?1 AND user_id = ?2 AND revoked_at IS NULL AND expires_at > ?3",
            (id.as_bytes(), owner.as_bytes(), now.as_unix_micros()),
        )
        .map_err(storage)?;
    if revoked == 0 {
        return Err(DbError::NotFound);
    }
    effects::applied(
        tx,
        mutation,
        now,
        AuditAction::PendingPasswordRevoked(owner, id),
        (),
    )
}

pub(crate) fn lookup_pending_password(
    tx: &Transaction<'_>,
    now: Timestamp,
    presented: &PendingPasswordPresentation,
) -> Result<Option<PendingPasswordContext>, DbError> {
    let proof = match checked_pending_password(tx, now, presented) {
        Ok((proof, _)) => proof,
        Err(DbError::AuthenticationRejected | DbError::PasswordPaused { .. }) => return Ok(None),
        Err(other) => return Err(other),
    };
    let totp = tx
        .query_row(
            "SELECT totp_secret FROM credentials WHERE user_id = ?1",
            [proof.user.as_bytes()],
            |row| {
                Ok(row
                    .get::<_, Option<Vec<u8>>>(0)?
                    .map(EncryptedTotpSecret::from_ciphertext))
            },
        )
        .map_err(storage)?;
    Ok(Some(PendingPasswordContext {
        user: proof.user,
        auth_version: proof.auth_version,
        totp,
    }))
}

fn checked_pending_password(
    tx: &Transaction<'_>,
    now: Timestamp,
    presented: &PendingPasswordPresentation,
) -> Result<(PasswordProof, Option<u64>), DbError> {
    let proof = tx
        .query_row(
            "SELECT digest, source, user_id, auth_version, login, expires_at
         FROM pending_password_sign_ins
         WHERE id = ?1 AND revoked_at IS NULL AND expires_at > ?2",
            (presented.id.as_bytes(), now.as_unix_micros()),
            |row| {
                let stored = PendingPasswordHash::from_bytes(row.get(0)?);
                let source: [u8; 16] = row.get(1)?;
                if !stored.ct_eq(&presented.hash) || source != source_key(presented.source) {
                    return Ok(None);
                }
                Ok(Some(PasswordProof {
                    user: sql::id(row, 2, UserId::from_bytes)?,
                    auth_version: sql::version(row, 3)?,
                    attempt: PasswordAttempt::new(
                        accounts::stored_login(row.get_ref(4)?.as_str()?, 4)?,
                        presented.source,
                    ),
                    expires_at: sql::timestamp(row, 5)?,
                }))
            },
        )
        .optional()
        .map_err(storage)?
        .flatten()
        .ok_or(DbError::AuthenticationRejected)?;
    let last_step = check_password_proof(tx, now, &proof)?;
    Ok((proof, last_step))
}

pub(crate) fn complete_password_sign_in(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    attempt: SignInAttempt<PasswordCompletion>,
) -> Result<Committed<SignInOutcome>, DbError> {
    let method = match &attempt {
        SignInAttempt::Prepared { proof, .. } => proof.factor.method(),
        SignInAttempt::Rejected => SignInMethod::Password,
    };
    audited_sign_in(tx, now, request, method, attempt, |proof, session| {
        password_grant(tx, now, request, proof, session)
    })
}

// Only a pure precondition rejection may be converted to a committed denial.
// The grants below perform all such checks before changing persistent state.
pub(crate) fn audited_sign_in<P>(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    method: SignInMethod,
    attempt: SignInAttempt<P>,
    grant: impl FnOnce(P, NewWebSession) -> Result<Committed<WebSession>, DbError>,
) -> Result<Committed<SignInOutcome>, DbError> {
    let outcome = match attempt {
        SignInAttempt::Prepared { proof, session } => match grant(proof, session) {
            Ok(granted) => {
                return Ok(Committed {
                    seq: granted.seq,
                    value: SignInOutcome::Granted(granted.value),
                });
            }
            Err(DbError::PasswordPaused { until }) => SignInOutcome::PasswordPaused { until },
            Err(DbError::AuthenticationRejected) => SignInOutcome::Rejected,
            Err(other) => return Err(other),
        },
        SignInAttempt::Rejected => SignInOutcome::Rejected,
    };
    record_denial(tx, now, request, method, outcome)
}

pub(crate) fn record_denial<T>(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    method: SignInMethod,
    outcome: T,
) -> Result<Committed<T>, DbError> {
    effects::record(
        tx,
        Mutation {
            actor: Actor::Anonymous,
            request,
        },
        now,
        AuditAction::SignInDenied(method),
        AuditResult::Denied,
        outcome,
    )
}

fn password_grant(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    completion: PasswordCompletion,
    mut session: NewWebSession,
) -> Result<Committed<WebSession>, DbError> {
    let PasswordCompletion { pending, factor } = completion;
    let (proof, last_step) = checked_pending_password(tx, now, &pending)?;
    match (factor, last_step) {
        (PasswordFactor::PasswordOnly, None) => {}
        (
            PasswordFactor::Totp {
                user,
                auth_version,
                step,
            },
            Some(last),
        ) if user == proof.user
            && auth_version == proof.auth_version
            && factors::fresh_step(&step, last, now) =>
        {
            tx.execute(
                "UPDATE credentials SET totp_step = ?2 WHERE user_id = ?1",
                (proof.user.as_bytes(), step.step.to_be_bytes()),
            )
            .map_err(storage)?;
        }
        (PasswordFactor::RecoveryCode(code), Some(_)) => {
            let id = factors::unspent_recovery(tx, proof.user, &code)?
                .ok_or(DbError::AuthenticationRejected)?;
            if !factors::retire_recovery_code(tx, now, proof.user, id)? {
                return Err(DbError::Conflict);
            }
        }
        _ => return Err(DbError::AuthenticationRejected),
    }
    session.client = session.client.with_verified_source(proof.attempt.source());
    let session = insert_session(tx, now, proof.user, session)?;
    // Keep both pending keys reserved through expiry, just as on revocation.
    let consumed = tx
        .execute(
            "UPDATE pending_password_sign_ins SET revoked_at = ?2
         WHERE id = ?1 AND revoked_at IS NULL",
            (pending.id.as_bytes(), now.as_unix_micros()),
        )
        .map_err(storage)?;
    if consumed != 1 {
        return Err(DbError::Conflict);
    }
    tx.execute(
        "DELETE FROM password_throttles WHERE login = ?1 AND source = ?2",
        (
            proof.attempt.login().as_str(),
            source_key(proof.attempt.source()),
        ),
    )
    .map_err(storage)?;
    record_grant(tx, now, request, proof.user, session)
}

fn check_password_proof(
    tx: &Transaction<'_>,
    now: Timestamp,
    proof: &PasswordProof,
) -> Result<Option<u64>, DbError> {
    if now >= proof.expires_at {
        return Err(DbError::AuthenticationRejected);
    }
    let subject = tx
        .query_row(
            "SELECT u.auth_version, c.totp_step FROM login_keys AS k
             JOIN users AS u ON u.id = k.user_id
             JOIN credentials AS c ON c.user_id = u.id
             WHERE k.login = ?1 AND u.id = ?2 AND u.disabled = 0",
            (proof.attempt.login().as_str(), proof.user.as_bytes()),
            |row| {
                Ok((
                    sql::version(row, 0)?,
                    row.get::<_, Option<[u8; 8]>>(1)?.map(u64::from_be_bytes),
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    let Some((version, last_step)) = subject else {
        return Err(DbError::AuthenticationRejected);
    };
    if version != proof.auth_version {
        return Err(DbError::AuthenticationRejected);
    }
    if let PasswordStatus::Paused { until } = password_status(tx, now, &proof.attempt)? {
        return Err(DbError::PasswordPaused { until });
    }
    Ok(last_step)
}

pub(crate) fn record_grant(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    user: UserId,
    session: WebSession,
) -> Result<Committed<WebSession>, DbError> {
    effects::applied(
        tx,
        Mutation {
            actor: Actor::User { user },
            request,
        },
        now,
        AuditAction::SignedIn(user, session.id),
        session,
    )
}

pub(crate) fn insert_session(
    tx: &Transaction<'_>,
    now: Timestamp,
    user: UserId,
    session: NewWebSession,
) -> Result<WebSession, DbError> {
    let expires_at = WebSession::expiry_for_grant(now)?;
    let inserted = tx
        .execute(
            "INSERT INTO web_sessions (
                 id, user_id, digest, created_at, expires_at, display_hint,
                 last_used_at, device_description, ip_address
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?4, ?7, ?8) ON CONFLICT (id) DO NOTHING",
            params![
                session.id.as_bytes(),
                user.as_bytes(),
                session.hash.as_bytes(),
                now.as_unix_micros(),
                expires_at.as_unix_micros(),
                session.display_hint,
                session.client.device_description(),
                session.client.ip_address().to_string(),
            ],
        )
        .map_err(storage)?;
    if inserted == 0 {
        return Err(DbError::Conflict);
    }
    Ok(WebSession {
        id: session.id,
        display_hint: session.display_hint,
        created_at: now,
        expires_at,
        last_used_at: Some(now),
        client: Some(session.client),
    })
}

pub(crate) fn lookup_session(
    tx: &Transaction<'_>,
    now: Timestamp,
    id: WebSessionId,
    hash: WebSessionHash,
) -> Result<Option<(User, Timestamp, Option<Timestamp>)>, DbError> {
    let stored = tx
        .query_row(
            "SELECT user_id, digest, created_at, last_used_at FROM web_sessions
             WHERE id = ?1 AND revoked_at IS NULL AND expires_at > ?2",
            (id.as_bytes(), now.as_unix_micros()),
            |row| {
                Ok((
                    sql::id(row, 0, UserId::from_bytes)?,
                    row.get::<_, [u8; 32]>(1)?,
                    sql::timestamp(row, 2)?,
                    sql::optional_timestamp(row, 3)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    match stored {
        Some((user, digest, created_at, last_used_at))
            if hash.ct_eq(&WebSessionHash::from_bytes(digest)) =>
        {
            Ok(accounts::find_user(tx, user)?
                .filter(|user| user.status == AccountStatus::Enabled)
                .map(|user| (user, created_at, last_used_at)))
        }
        _ => Ok(None),
    }
}

pub(crate) fn touch_session(
    tx: &Transaction<'_>,
    now: Timestamp,
    id: WebSessionId,
    last_used_at: Option<Timestamp>,
    observed_at: Timestamp,
) -> Result<(), DbError> {
    if observed_at > now {
        return Ok(());
    }
    // Compare with the lookup snapshot so a queued touch cannot overwrite a
    // newer observation or apply after the credential has lost authority.
    tx.execute(
        "UPDATE web_sessions SET last_used_at = ?3
         WHERE id = ?1 AND last_used_at IS ?2 AND revoked_at IS NULL
         AND created_at <= ?3 AND expires_at > ?4
         AND EXISTS (SELECT 1 FROM users WHERE users.id = web_sessions.user_id AND disabled = 0)",
        (
            id.as_bytes(),
            last_used_at.map(Timestamp::as_unix_micros),
            observed_at.as_unix_micros(),
            now.as_unix_micros(),
        ),
    )
    .map_err(storage)?;
    Ok(())
}

pub(crate) fn list_sessions(
    tx: &Transaction<'_>,
    now: Timestamp,
    user: UserId,
    page: PageRequest<WebSessionId>,
) -> Result<Page<WebSession, WebSessionId>, DbError> {
    accounts::require_user(tx, user)?;
    let mut stmt = tx
        .prepare(
            "SELECT id, created_at, expires_at, display_hint, last_used_at,
                    device_description, ip_address FROM web_sessions
             WHERE user_id = ?1 AND id > ?2 AND revoked_at IS NULL AND expires_at > ?3
             ORDER BY id LIMIT ?4",
        )
        .map_err(storage)?;
    let after = page.after.as_ref().map_or(&[][..], |id| &id.as_bytes()[..]);
    let items = stmt
        .query_map(
            (
                user.as_bytes(),
                after,
                now.as_unix_micros(),
                sql::limit_plus_one(page.limit),
            ),
            |row| {
                let client = match (
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ) {
                    (None, None) => None,
                    (Some(description), Some(ip)) => {
                        let ip = ip.parse().map_err(|_| {
                            sql::invalid_column(6, Type::Text, "invalid web session IP address")
                        })?;
                        Some(WebSessionClient::new(&description, ip))
                    }
                    _ => {
                        return Err(sql::invalid_column(
                            6,
                            Type::Null,
                            "incomplete web session client",
                        ));
                    }
                };
                Ok(WebSession {
                    id: sql::id(row, 0, WebSessionId::from_bytes)?,
                    created_at: sql::timestamp(row, 1)?,
                    expires_at: sql::timestamp(row, 2)?,
                    display_hint: row.get(3)?,
                    last_used_at: sql::optional_timestamp(row, 4)?,
                    client,
                })
            },
        )
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    Ok(sql::page(items, page.limit, |session| session.id))
}

pub(crate) fn revoke_session(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    current: WebSessionId,
    id: WebSessionId,
) -> Result<Committed<()>, DbError> {
    let user = session_owner(tx, now, &mutation.actor, current)?;
    let revoked = tx
        .execute(
            "UPDATE web_sessions SET revoked_at = ?3
             WHERE id = ?1 AND user_id = ?2 AND revoked_at IS NULL",
            (id.as_bytes(), user.as_bytes(), now.as_unix_micros()),
        )
        .map_err(storage)?;
    if revoked == 0 {
        return Err(DbError::NotFound);
    }
    effects::applied(
        tx,
        mutation,
        now,
        AuditAction::WebSessionRevoked(user, id),
        (),
    )
}

pub(crate) fn revoke_other_sessions(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    current: WebSessionId,
) -> Result<Committed<u64>, DbError> {
    let user = session_owner(tx, now, &mutation.actor, current)?;
    let revoked = tx
        .execute(
            "UPDATE web_sessions SET revoked_at = ?3
             WHERE user_id = ?1 AND id != ?2 AND revoked_at IS NULL",
            (user.as_bytes(), current.as_bytes(), now.as_unix_micros()),
        )
        .map_err(storage)? as u64;
    effects::applied(
        tx,
        mutation,
        now,
        AuditAction::OtherWebSessionsRevoked(user, current, revoked),
        revoked,
    )
}

pub(crate) fn session_owner(
    tx: &Transaction<'_>,
    now: Timestamp,
    actor: &Actor,
    current: WebSessionId,
) -> Result<UserId, DbError> {
    let Actor::User { user } = *actor else {
        return Err(DbError::NotFound);
    };
    let live: bool = tx
        .query_row(
            "SELECT EXISTS (
             SELECT 1 FROM web_sessions s JOIN users u ON u.id = s.user_id
             WHERE s.id = ?1 AND u.id = ?2 AND s.revoked_at IS NULL AND s.expires_at > ?3
             AND u.disabled = 0
         )",
            (current.as_bytes(), user.as_bytes(), now.as_unix_micros()),
            |row| row.get(0),
        )
        .map_err(storage)?;
    live.then_some(user).ok_or(DbError::AuthenticationRejected)
}
