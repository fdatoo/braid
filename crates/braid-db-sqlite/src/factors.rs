use crate::{accounts, effects, sign_in, sql, storage};
use braid_db::{
    AccountStatus, AuditAction, Committed, DbError, Mutation, Page, PageRequest, Passkey,
    PasskeyId, PasskeyMetadata, PasskeyName, PasskeyProof, PasskeyRegistration, PasskeyState,
    RecoveryCodeHash, RecoveryCodeMetadata, Request, SignInAttempt, SignInMethod, SignInOutcome,
    TotpEnrollment, TotpRemovalProof, VerifiedTotpStep,
};
use braid_types::{RecoveryCodeId, Timestamp, UserId, WebSessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

pub(crate) fn enroll_totp(
    tx: &Transaction<'_>,
    now: Timestamp,
    monotonic_micros: u64,
    mutation: Mutation,
    user: UserId,
    expected_version: u64,
    enrollment: TotpEnrollment,
) -> Result<Committed<()>, DbError> {
    let account = accounts::require_user(tx, user)?;
    accounts::check_version(&account, expected_version)?;
    if account.status == AccountStatus::Disabled || totp_step(tx, user)?.is_some() {
        return Err(DbError::Conflict);
    }
    if !enrollment.is_timely_at(now, monotonic_micros) {
        return Err(DbError::AuthenticationRejected);
    }
    if !enrollment_session_is_live(tx, now, user, enrollment.session)? {
        return Err(DbError::AuthenticationRejected);
    }
    let codes = enrollment.recovery_codes;
    let mut duplicate = false;
    for (idx, code) in codes.iter().enumerate() {
        for prior in &codes[..idx] {
            duplicate |= code.id == prior.id;
            duplicate |= code.issued.hash.ct_eq(&prior.issued.hash);
        }
    }
    if codes.is_empty() || duplicate {
        return Err(DbError::InvalidInput);
    }
    tx.execute(
        "UPDATE credentials SET totp_secret = ?2, totp_step = ?3 WHERE user_id = ?1",
        (
            user.as_bytes(),
            enrollment.secret.as_ciphertext(),
            enrollment.confirmed_step.step.to_be_bytes(),
        ),
    )
    .map_err(storage)?;
    let mut insert = tx
        .prepare(
            "INSERT INTO recovery_codes (user_id, id, digest, display_hint)
             VALUES (?1, ?2, ?3, ?4)",
        )
        .map_err(storage)?;
    for code in codes {
        insert
            .execute((
                user.as_bytes(),
                code.id.as_bytes(),
                code.issued.hash.as_bytes(),
                code.issued.display_hint,
            ))
            .map_err(storage)?;
    }
    accounts::bump_auth_version(tx, &account)?;
    effects::applied(tx, mutation, now, AuditAction::TotpEnrolled(user), ())
}

pub(crate) fn list_recovery_codes(
    tx: &Transaction<'_>,
    owner: UserId,
    page: PageRequest<RecoveryCodeId>,
) -> Result<Page<RecoveryCodeMetadata, RecoveryCodeId>, DbError> {
    accounts::require_user(tx, owner)?;
    let mut stmt = tx
        .prepare(
            "SELECT id, display_hint FROM recovery_codes
         WHERE user_id = ?1 AND id > ?2 AND retired_at IS NULL
         ORDER BY id LIMIT ?3",
        )
        .map_err(storage)?;
    let after = page.after.as_ref().map_or(&[][..], |id| &id.as_bytes()[..]);
    let items = stmt
        .query_map(
            (owner.as_bytes(), after, sql::limit_plus_one(page.limit)),
            |row| {
                Ok(RecoveryCodeMetadata {
                    id: sql::id(row, 0, RecoveryCodeId::from_bytes)?,
                    display_hint: row.get(1)?,
                })
            },
        )
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    Ok(sql::page(items, page.limit, |code| code.id))
}

pub(crate) fn revoke_recovery_code(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    owner: UserId,
    id: RecoveryCodeId,
) -> Result<Committed<()>, DbError> {
    if !retire_recovery_code(tx, now, owner, id)? {
        return Err(DbError::NotFound);
    }
    effects::applied(
        tx,
        mutation,
        now,
        AuditAction::RecoveryCodeRevoked(owner, id),
        (),
    )
}

pub(crate) fn retire_recovery_code(
    tx: &Transaction<'_>,
    now: Timestamp,
    user: UserId,
    id: RecoveryCodeId,
) -> Result<bool, DbError> {
    tx.execute(
        "UPDATE recovery_codes SET retired_at = ?3, digest = NULL
         WHERE user_id = ?1 AND id = ?2 AND retired_at IS NULL",
        (user.as_bytes(), id.as_bytes(), now.as_unix_micros()),
    )
    .map(|changed| changed == 1)
    .map_err(storage)
}

pub(crate) fn remove_totp(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    user: UserId,
    expected_version: u64,
    proof: TotpRemovalProof,
) -> Result<Committed<()>, DbError> {
    let account = accounts::require_user(tx, user)?;
    accounts::check_version(&account, expected_version)?;
    let last_step = totp_step(tx, user)?.ok_or(DbError::NotFound)?;
    if account.status == AccountStatus::Disabled {
        return Err(DbError::AuthenticationRejected);
    }
    let verified = match proof {
        TotpRemovalProof::VerifiedStep(step) => fresh_step(&step, last_step, now),
        TotpRemovalProof::RecoveryCode(code) => unspent_recovery(tx, user, &code)?.is_some(),
    };
    if !verified {
        return Err(DbError::AuthenticationRejected);
    }
    // Deleting the entire set spends the proof and leaves no old factor to use.
    tx.execute(
        "UPDATE credentials SET totp_secret = NULL, totp_step = NULL WHERE user_id = ?1",
        [user.as_bytes()],
    )
    .map_err(storage)?;
    tx.execute(
        "DELETE FROM recovery_codes WHERE user_id = ?1",
        [user.as_bytes()],
    )
    .map_err(storage)?;
    accounts::bump_auth_version(tx, &account)?;
    effects::applied(tx, mutation, now, AuditAction::TotpRemoved(user), ())
}

pub(crate) fn fresh_step(step: &VerifiedTotpStep, last_step: u64, now: Timestamp) -> bool {
    step.step > last_step && step.is_valid_at(now)
}

fn totp_step(conn: &Connection, user: UserId) -> Result<Option<u64>, DbError> {
    conn.query_row(
        "SELECT totp_step FROM credentials WHERE user_id = ?1",
        [user.as_bytes()],
        |row| Ok(row.get::<_, Option<[u8; 8]>>(0)?.map(u64::from_be_bytes)),
    )
    .map_err(storage)
}

pub(crate) fn unspent_recovery(
    conn: &Connection,
    user: UserId,
    code: &RecoveryCodeHash,
) -> Result<Option<RecoveryCodeId>, DbError> {
    let mut select = conn
        .prepare("SELECT id, digest FROM recovery_codes WHERE user_id = ?1")
        .map_err(storage)?;
    let mut rows = select.query([user.as_bytes()]).map_err(storage)?;
    let mut matched = None;
    // Retired slots use a dummy digest to keep the scan independent of spends.
    // The dummy cannot match, even if the presented digest consists of zeros.
    while let Some(row) = rows.next().map_err(storage)? {
        let digest: Option<[u8; 32]> = row.get(1).map_err(storage)?;
        let stored = RecoveryCodeHash::from_bytes(digest.unwrap_or_default());
        if code.ct_eq(&stored) & digest.is_some() {
            matched = Some(sql::id(row, 0, RecoveryCodeId::from_bytes).map_err(storage)?);
        }
    }
    Ok(matched)
}

fn enrollment_session_is_live(
    tx: &Transaction<'_>,
    now: Timestamp,
    user: UserId,
    session: WebSessionId,
) -> Result<bool, DbError> {
    tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM web_sessions
         WHERE id = ?1 AND user_id = ?2 AND revoked_at IS NULL AND expires_at > ?3)",
        (session.as_bytes(), user.as_bytes(), now.as_unix_micros()),
        |row| row.get(0),
    )
    .map_err(storage)
}

pub(crate) fn register_passkey(
    tx: &Transaction<'_>,
    now: Timestamp,
    monotonic_micros: u64,
    mutation: Mutation,
    user: UserId,
    expected_version: u64,
    registration: PasskeyRegistration,
) -> Result<Committed<()>, DbError> {
    let account = accounts::require_user(tx, user)?;
    accounts::check_version(&account, expected_version)?;
    if account.status == AccountStatus::Disabled {
        return Err(DbError::Conflict);
    }
    if registration.expires_at <= now
        || registration.monotonic_deadline <= monotonic_micros
        || !enrollment_session_is_live(tx, now, user, registration.session)?
    {
        return Err(DbError::AuthenticationRejected);
    }
    let prior = tx
        .query_row(
            "SELECT version, user_id IS NOT NULL FROM passkeys WHERE id = ?1",
            [registration.id.as_bytes()],
            |row| Ok((sql::version(row, 0)?, row.get::<_, bool>(1)?)),
        )
        .optional()
        .map_err(storage)?;
    if prior.is_some_and(|(_, active)| active) {
        return Err(DbError::Conflict);
    }
    let version = sql::increment_version(prior.map(|(version, _)| version))?;
    tx.execute(
        "INSERT INTO passkeys (id, user_id, version, state, name, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (id) DO UPDATE SET user_id = excluded.user_id,
                                       version = excluded.version,
                                       state = excluded.state,
                                       name = excluded.name,
                                       created_at = excluded.created_at",
        (
            registration.id.as_bytes(),
            user.as_bytes(),
            version,
            registration.state.as_bytes(),
            registration.name.as_str(),
            now.as_unix_micros(),
        ),
    )
    .map_err(storage)?;
    accounts::bump_auth_version(tx, &account)?;
    effects::applied(tx, mutation, now, AuditAction::PasskeyRegistered(user), ())
}

pub(crate) fn rename_passkey(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    user: UserId,
    key: PasskeyId,
    name: PasskeyName,
) -> Result<Committed<()>, DbError> {
    let updated = tx
        .execute(
            "UPDATE passkeys SET name = ?3 WHERE id = ?1 AND user_id = ?2",
            (key.as_bytes(), user.as_bytes(), name.as_str()),
        )
        .map_err(storage)?;
    if updated == 0 {
        return Err(DbError::NotFound);
    }
    effects::applied(tx, mutation, now, AuditAction::PasskeyRenamed(user), ())
}

pub(crate) fn remove_passkey(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    user: UserId,
    key: PasskeyId,
) -> Result<Committed<()>, DbError> {
    // Retain the version fence without retaining the former owner or state.
    let removed = tx
        .execute(
            "UPDATE passkeys SET user_id = NULL, state = NULL, name = NULL, created_at = NULL,
                last_used_at = NULL WHERE id = ?1 AND user_id = ?2",
            (key.as_bytes(), user.as_bytes()),
        )
        .map_err(storage)?;
    if removed == 0 {
        return Err(DbError::NotFound);
    }
    accounts::bump_auth_version(tx, &accounts::require_user(tx, user)?)?;
    effects::applied(tx, mutation, now, AuditAction::PasskeyRemoved(user), ())
}

pub(crate) fn get_passkey(
    conn: &Connection,
    user: UserId,
    key: PasskeyId,
) -> Result<Option<Passkey>, DbError> {
    conn.query_row(
        "SELECT p.version, p.state, u.auth_version FROM passkeys AS p
         JOIN users AS u ON u.id = p.user_id WHERE p.id = ?1 AND p.user_id = ?2",
        (key.as_bytes(), user.as_bytes()),
        |row| Ok((sql::version(row, 0)?, row.get(1)?, sql::version(row, 2)?)),
    )
    .optional()
    .map(|row| {
        row.map(|(version, state, auth_version)| Passkey {
            id: key,
            version,
            auth_version,
            state: PasskeyState::from_bytes(state),
        })
    })
    .map_err(storage)
}

pub(crate) fn list_passkeys(
    tx: &Transaction<'_>,
    user: UserId,
    page: PageRequest<PasskeyId>,
) -> Result<Page<PasskeyMetadata, PasskeyId>, DbError> {
    accounts::require_user(tx, user)?;
    // With no cursor, the SQL text value sorts before all BLOB keys, even the
    // empty credential ID. A supplied cursor is a BLOB and compares by bytes.
    let mut stmt = tx
        .prepare(
            "SELECT id, name, created_at, last_used_at FROM passkeys
             WHERE user_id = ?1 AND id > coalesce(?2, '') ORDER BY id LIMIT ?3",
        )
        .map_err(storage)?;
    let items = stmt
        .query_map(
            (
                user.as_bytes(),
                page.after.as_ref().map(PasskeyId::as_bytes),
                sql::limit_plus_one(page.limit),
            ),
            |row| {
                let name: String = row.get(1)?;
                let name = PasskeyName::new(&name).ok_or_else(|| {
                    sql::invalid_column(1, rusqlite::types::Type::Text, "invalid passkey label")
                })?;
                Ok(PasskeyMetadata {
                    id: PasskeyId::from_bytes(row.get(0)?),
                    name,
                    created_at: sql::timestamp(row, 2)?,
                    last_used_at: row
                        .get::<_, Option<i64>>(3)?
                        .map(Timestamp::from_unix_micros),
                })
            },
        )
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    Ok(sql::page(items, page.limit, |passkey| passkey.id.clone()))
}

pub(crate) fn use_passkey(
    tx: &Transaction<'_>,
    now: Timestamp,
    monotonic_micros: u64,
    request: Request,
    attempt: SignInAttempt<PasskeyProof>,
) -> Result<Committed<SignInOutcome>, DbError> {
    sign_in::audited_sign_in(
        tx,
        now,
        request,
        SignInMethod::Passkey,
        attempt,
        |proof, session| {
            if proof.expires_at <= now || proof.monotonic_deadline <= monotonic_micros {
                return Err(DbError::AuthenticationRejected);
            }
            let live = tx
                .query_row(
                    "SELECT u.auth_version, p.version FROM passkeys AS p
                 JOIN users AS u ON u.id = p.user_id
                 WHERE p.id = ?1 AND p.user_id = ?2 AND u.disabled = 0",
                    (proof.key.as_bytes(), proof.user.as_bytes()),
                    |row| Ok((sql::version(row, 0)?, sql::version(row, 1)?)),
                )
                .optional()
                .map_err(storage)?;
            if live != Some((proof.auth_version, proof.key_version)) {
                return Err(DbError::AuthenticationRejected);
            }
            spend_challenge(tx, now, &proof)?;
            let session = sign_in::insert_session(tx, now, proof.user, session)?;
            let version = sql::increment_version(Some(proof.key_version))?;
            tx.execute(
                "UPDATE passkeys SET version = ?2, state = ?3,
                 last_used_at = max(?4, coalesce(last_used_at, created_at)) WHERE id = ?1",
                params![
                    proof.key.as_bytes(),
                    version,
                    proof.updated_state.as_bytes(),
                    now.as_unix_micros(),
                ],
            )
            .map_err(storage)?;
            sign_in::record_grant(tx, now, request, proof.user, session)
        },
    )
}

fn spend_challenge(
    tx: &Transaction<'_>,
    now: Timestamp,
    proof: &PasskeyProof,
) -> Result<(), DbError> {
    let inserted = tx
        .execute(
            "INSERT INTO spent_passkey_challenges (id, expires_at)
         SELECT ?1, ?2 WHERE NOT EXISTS
            (SELECT 1 FROM passkey_replay_floor WHERE expired_through >= ?2)
         ON CONFLICT (id) DO NOTHING",
            (&proof.challenge_id, proof.expires_at.as_unix_micros()),
        )
        .map_err(storage)?;
    if inserted == 0 {
        return Err(DbError::AuthenticationRejected);
    }
    // Reclaim more than one receipt per grant, but cap the writer work after
    // idle periods. The durable floor prevents a clock rollback reviving any
    // proof whose receipt we drop, including after a restart.
    let expired = tx
        .execute(
            "INSERT INTO passkey_replay_floor
             SELECT 1, expires_at FROM spent_passkey_challenges
             WHERE expires_at <= ?1 ORDER BY expires_at DESC LIMIT 1
             ON CONFLICT (id) DO UPDATE SET expired_through =
                max(expired_through, excluded.expired_through)",
            [now.as_unix_micros()],
        )
        .map_err(storage)?;
    if expired != 0 {
        tx.execute(
            "DELETE FROM spent_passkey_challenges WHERE id IN (
                SELECT id FROM spent_passkey_challenges
                WHERE expires_at <= ?1 ORDER BY expires_at LIMIT 32)",
            [now.as_unix_micros()],
        )
        .map_err(storage)?;
    }
    Ok(())
}
