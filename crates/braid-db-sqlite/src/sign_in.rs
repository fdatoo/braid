use crate::{accounts, effects, factors, sql, storage};
use braid_db::{
    AccountStatus, AuditAction, AuditResult, Committed, DbError, Mutation, NewWebSession, Page,
    PageRequest, PasswordAttempt, PasswordProof, PasswordStart, PasswordStatus, PasswordThrottle,
    PendingPasswordHash, RecoveryCodeHash, Request, SignInAttempt, SignInMethod, SignInOutcome,
    VerifiedTotpStep, WebSession, WebSessionHash,
};
use braid_types::{Actor, Timestamp, UserId, WebSessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params, types::Type};
use std::net::IpAddr;

pub(crate) fn password_status(
    conn: &Connection,
    now: Timestamp,
    attempt: &PasswordAttempt,
) -> Result<PasswordStatus, DbError> {
    Ok(throttle(conn, attempt)?.status(now))
}

pub(crate) fn record_password_failure(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    attempt: PasswordAttempt,
) -> Result<Committed<PasswordStatus>, DbError> {
    let status = match throttle(tx, &attempt)?.after_failure(now) {
        Ok(next) => {
            let (remaining, paused_until) = match next.stored() {
                PasswordStatus::Ready { remaining } => (Some(remaining), None),
                PasswordStatus::Paused { until } => (None, Some(until.as_unix_micros())),
            };
            tx.execute(
                "INSERT INTO password_throttles (login, source, remaining, paused_until)
                 VALUES (?1, ?2, ?3, ?4) ON CONFLICT (login, source) DO UPDATE
                 SET remaining = excluded.remaining, paused_until = excluded.paused_until",
                (
                    attempt.login().as_str(),
                    source_key(&attempt),
                    remaining,
                    paused_until,
                ),
            )
            .map_err(storage)?;
            next.stored()
        }
        Err(DbError::PasswordPaused { until }) => PasswordStatus::Paused { until },
        Err(error) => return Err(error),
    };
    effects::record(
        tx,
        Mutation {
            actor: Actor::Anonymous,
            request,
        },
        now,
        AuditAction::PasswordFailure,
        AuditResult::Denied,
        status,
    )
}

fn throttle(conn: &Connection, attempt: &PasswordAttempt) -> Result<PasswordThrottle, DbError> {
    let status = conn
        .query_row(
            "SELECT remaining, paused_until FROM password_throttles
             WHERE login = ?1 AND source = ?2",
            (attempt.login().as_str(), source_key(attempt)),
            |row| match row.get(0)? {
                Some(remaining) => Ok(PasswordStatus::Ready { remaining }),
                None => Ok(PasswordStatus::Paused {
                    until: sql::timestamp(row, 1)?,
                }),
            },
        )
        .optional()
        .map_err(storage)?;
    match status {
        Some(value) => PasswordThrottle::from_stored(value).ok_or_else(|| {
            storage(sql::invalid_column(
                0,
                Type::Integer,
                "invalid throttle state",
            ))
        }),
        None => Ok(PasswordThrottle::default()),
    }
}

fn source_key(attempt: &PasswordAttempt) -> [u8; 16] {
    match attempt.source() {
        IpAddr::V4(addr) => addr.to_ipv6_mapped().octets(),
        IpAddr::V6(addr) => addr.octets(),
    }
}

pub(crate) fn begin_password_sign_in(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    proof: PasswordProof,
    pending: PendingPasswordHash,
) -> Result<Committed<PasswordStart>, DbError> {
    let outcome = match check_password_proof(tx, now, &proof) {
        Ok(_) => {
            let digest = pending.as_bytes();
            let now_micros = now.as_unix_micros();
            // An expired digest is available even if it is outside the batch
            // reclaimed below.
            tx.execute(
                "DELETE FROM pending_password_sign_ins WHERE digest = ?1 AND expires_at <= ?2",
                (digest, now_micros),
            )
            .map_err(storage)?;
            let inserted = tx
                .execute(
                    "INSERT INTO pending_password_sign_ins
                        (digest, user_id, auth_version, login, source, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (digest) DO NOTHING",
                    params![
                        digest,
                        proof.user.as_bytes(),
                        i64::try_from(proof.auth_version).map_err(|_| DbError::InvalidInput)?,
                        proof.attempt.login().as_str(),
                        source_key(&proof.attempt),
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
                "DELETE FROM pending_password_sign_ins WHERE digest IN (
                     SELECT digest FROM pending_password_sign_ins WHERE expires_at <= ?1
                     ORDER BY expires_at, digest LIMIT 64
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

enum Factor {
    PasswordOnly,
    Totp(VerifiedTotpStep),
    Recovery(RecoveryCodeHash),
}

pub(crate) fn create_web_session(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    proof: PasswordProof,
    session: NewWebSession,
) -> Result<Committed<SignInOutcome>, DbError> {
    audited_sign_in(
        tx,
        now,
        request,
        SignInMethod::Password,
        SignInAttempt::Prepared { proof, session },
        |proof, session| password_grant(tx, now, request, proof, session, Factor::PasswordOnly),
    )
}

pub(crate) fn redeem_totp_step(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    attempt: SignInAttempt<(PasswordProof, VerifiedTotpStep)>,
) -> Result<Committed<SignInOutcome>, DbError> {
    audited_sign_in(
        tx,
        now,
        request,
        SignInMethod::Totp,
        attempt,
        |(proof, step), session| {
            password_grant(tx, now, request, proof, session, Factor::Totp(step))
        },
    )
}

pub(crate) fn redeem_recovery_code(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    attempt: SignInAttempt<(PasswordProof, RecoveryCodeHash)>,
) -> Result<Committed<SignInOutcome>, DbError> {
    audited_sign_in(
        tx,
        now,
        request,
        SignInMethod::RecoveryCode,
        attempt,
        |(proof, code), session| {
            password_grant(tx, now, request, proof, session, Factor::Recovery(code))
        },
    )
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
    proof: PasswordProof,
    session: NewWebSession,
    factor: Factor,
) -> Result<Committed<WebSession>, DbError> {
    let last_step = check_password_proof(tx, now, &proof)?;
    match (factor, last_step) {
        (Factor::PasswordOnly, None) => {}
        (Factor::Totp(step), Some(last)) if factors::fresh_step(&step, last, now) => {
            tx.execute(
                "UPDATE credentials SET totp_step = ?2 WHERE user_id = ?1",
                (proof.user.as_bytes(), step.step.to_be_bytes()),
            )
            .map_err(storage)?;
        }
        (Factor::Recovery(code), Some(_)) => {
            let ordinal = factors::unspent_recovery(tx, proof.user, &code)?
                .ok_or(DbError::AuthenticationRejected)?;
            tx.execute(
                "UPDATE recovery_codes SET spent_at = ?3 WHERE user_id = ?1 AND ordinal = ?2",
                (proof.user.as_bytes(), ordinal, now.as_unix_micros()),
            )
            .map_err(storage)?;
        }
        _ => return Err(DbError::AuthenticationRejected),
    }
    let session = insert_session(tx, now, proof.user, session)?;
    tx.execute(
        "DELETE FROM password_throttles WHERE login = ?1 AND source = ?2",
        (proof.attempt.login().as_str(), source_key(&proof.attempt)),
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
    let grant = WebSession::for_grant(session.id, now)?;
    let inserted = tx
        .execute(
            "INSERT INTO web_sessions (id, user_id, digest, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (id) DO NOTHING",
            params![
                grant.id.as_bytes(),
                user.as_bytes(),
                session.hash.as_bytes(),
                grant.created_at.as_unix_micros(),
                grant.expires_at.as_unix_micros(),
            ],
        )
        .map_err(storage)?;
    if inserted == 0 {
        return Err(DbError::Conflict);
    }
    Ok(grant)
}

pub(crate) fn lookup_session(
    tx: &Transaction<'_>,
    now: Timestamp,
    id: WebSessionId,
    hash: WebSessionHash,
) -> Result<Option<braid_db::User>, DbError> {
    let stored = tx
        .query_row(
            "SELECT user_id, digest FROM web_sessions
             WHERE id = ?1 AND revoked_at IS NULL AND expires_at > ?2",
            (id.as_bytes(), now.as_unix_micros()),
            |row| {
                Ok((
                    sql::id(row, 0, UserId::from_bytes)?,
                    row.get::<_, [u8; 32]>(1)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    match stored {
        Some((user, digest)) if hash.ct_eq(&WebSessionHash::from_bytes(digest)) => {
            Ok(accounts::find_user(tx, user)?.filter(|user| user.status == AccountStatus::Enabled))
        }
        _ => Ok(None),
    }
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
            "SELECT id, created_at, expires_at FROM web_sessions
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
                Ok(WebSession {
                    id: sql::id(row, 0, WebSessionId::from_bytes)?,
                    created_at: sql::timestamp(row, 1)?,
                    expires_at: sql::timestamp(row, 2)?,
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
    user: UserId,
    id: WebSessionId,
) -> Result<Committed<()>, DbError> {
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
