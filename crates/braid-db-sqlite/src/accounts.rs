use crate::{effects, sql, storage};
use braid_db::{
    AccountStatus, AuditAction, Committed, DbError, EncryptedTotpSecret, InstanceRole,
    InviteMetadata, InviteSelector, InviteTokenHash, IssuedCredential, Login, LoginKey, Mutation,
    NewUser, NewWebSession, Page, PageRequest, PasswordHash, Request, SetupTokenHash,
    SetupTokenMetadata, User, WebSession,
};
use braid_types::{Actor, BraidComponent, Timestamp, UserId};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params, types::Type};

pub(crate) fn is_claimed(conn: &Connection) -> Result<bool, DbError> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM users)", [], |row| row.get(0))
        .map_err(storage)
}

pub(crate) fn rotate_setup_token(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    issued: IssuedCredential<SetupTokenHash>,
) -> Result<Committed<()>, DbError> {
    if is_claimed(tx)? {
        return Err(DbError::Conflict);
    }
    tx.execute(
        "UPDATE settings_instance SET setup_digest = ?1, setup_display_hint = ?2,
         setup_rotated_at = ?3 WHERE id = 1",
        (
            issued.hash.as_bytes(),
            issued.display_hint,
            now.as_unix_micros(),
        ),
    )
    .map_err(storage)?;
    effects::applied(
        tx,
        Mutation {
            actor: Actor::Braid {
                component: BraidComponent::Settings,
            },
            request,
        },
        now,
        AuditAction::SetupTokenRotated,
        (),
    )
}

pub(crate) fn setup_token_metadata(
    conn: &Connection,
) -> Result<Option<SetupTokenMetadata>, DbError> {
    conn.query_row(
        "SELECT setup_display_hint, setup_rotated_at FROM settings_instance
         WHERE id = 1 AND setup_digest IS NOT NULL",
        [],
        |row| {
            Ok(SetupTokenMetadata {
                display_hint: row.get(0)?,
                rotated_at: sql::timestamp(row, 1)?,
            })
        },
    )
    .optional()
    .map_err(storage)
}

fn setup_token_matches(tx: &Transaction<'_>, presented: &SetupTokenHash) -> Result<bool, DbError> {
    let stored = tx
        .query_row(
            "SELECT setup_digest FROM settings_instance WHERE id = 1",
            [],
            |row| row.get::<_, Option<[u8; 32]>>(0),
        )
        .map_err(storage)?;
    Ok(stored.is_some_and(|digest| presented.ct_eq(&SetupTokenHash::from_bytes(digest))))
}

pub(crate) fn check_setup_token(
    tx: &Transaction<'_>,
    presented: &SetupTokenHash,
) -> Result<(), DbError> {
    if is_claimed(tx)? {
        return Err(DbError::NotFound);
    }
    setup_token_matches(tx, presented)?
        .then_some(())
        .ok_or(DbError::AuthenticationRejected)
}

pub(crate) fn create_first_admin(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    token: SetupTokenHash,
    new_user: NewUser,
    session: NewWebSession,
) -> Result<Committed<WebSession>, DbError> {
    if is_claimed(tx)? || !setup_token_matches(tx, &token)? {
        return Err(DbError::AuthenticationRejected);
    }
    let user = insert_user(tx, new_user, InstanceRole::Admin)?;
    let session = crate::sign_in::insert_session(tx, now, user.id, session)?;
    tx.execute(
        "UPDATE settings_instance SET setup_digest = NULL, setup_display_hint = NULL,
         setup_rotated_at = NULL WHERE id = 1",
        [],
    )
    .map_err(storage)?;
    effects::applied(
        tx,
        Mutation {
            actor: Actor::Anonymous,
            request,
        },
        now,
        AuditAction::InstanceClaimed(user.id),
        session,
    )
}

pub(crate) fn create_user(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    new_user: NewUser,
) -> Result<Committed<User>, DbError> {
    if !is_claimed(tx)? {
        return Err(DbError::Conflict);
    }
    let user = insert_user(tx, new_user, InstanceRole::Member)?;
    effects::applied(tx, mutation, now, AuditAction::UserCreated(user.id), user)
}

pub(crate) fn issue_invite(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    selector: InviteSelector,
    issued: IssuedCredential<InviteTokenHash>,
    expires_at: Timestamp,
) -> Result<Committed<()>, DbError> {
    if expires_at <= now {
        return Err(DbError::InvalidInput);
    }
    if !is_claimed(tx)? {
        return Err(DbError::Conflict);
    }
    let inserted = tx
        .execute(
            "INSERT INTO invites (selector, digest, display_hint, expires_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (selector) DO NOTHING",
            (&selector.0, issued.hash.as_bytes(), issued.display_hint, expires_at.as_unix_micros()),
        )
        .map_err(storage)?;
    if inserted == 0 {
        return Err(DbError::Conflict);
    }
    effects::applied(tx, mutation, now, AuditAction::InviteIssued(selector), ())
}

pub(crate) fn list_invites(
    tx: &Transaction<'_>,
    now: Timestamp,
    page: PageRequest<InviteSelector>,
) -> Result<Page<InviteMetadata, InviteSelector>, DbError> {
    let mut stmt = tx
        .prepare(
            "SELECT selector, display_hint, expires_at FROM invites
         WHERE selector > ?1 AND retired_at IS NULL AND expires_at > ?2
         ORDER BY selector LIMIT ?3",
        )
        .map_err(storage)?;
    let after = page.after.as_ref().map_or(&[][..], |id| &id.0[..]);
    let items = stmt
        .query_map(
            (after, now.as_unix_micros(), sql::limit_plus_one(page.limit)),
            |row| {
                Ok(InviteMetadata {
                    selector: InviteSelector(row.get(0)?),
                    display_hint: row.get(1)?,
                    expires_at: sql::timestamp(row, 2)?,
                })
            },
        )
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    Ok(sql::page(items, page.limit, |invite| invite.selector))
}

pub(crate) fn revoke_invite(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    selector: InviteSelector,
) -> Result<Committed<()>, DbError> {
    if !retire_invite(tx, now, selector)? {
        return Err(DbError::NotFound);
    }
    effects::applied(tx, mutation, now, AuditAction::InviteRevoked(selector), ())
}

fn retire_invite(
    tx: &Transaction<'_>,
    now: Timestamp,
    selector: InviteSelector,
) -> Result<bool, DbError> {
    tx.execute(
        "UPDATE invites SET retired_at = ?2, digest = NULL
         WHERE selector = ?1 AND retired_at IS NULL AND expires_at > ?2",
        (&selector.0, now.as_unix_micros()),
    )
    .map(|changed| changed == 1)
    .map_err(storage)
}

pub(crate) fn redeem_invite(
    tx: &Transaction<'_>,
    now: Timestamp,
    request: Request,
    selector: InviteSelector,
    hash: InviteTokenHash,
    new_user: NewUser,
) -> Result<Committed<User>, DbError> {
    let stored = tx
        .query_row(
            "SELECT digest FROM invites
             WHERE selector = ?1 AND retired_at IS NULL AND expires_at > ?2",
            (&selector.0, now.as_unix_micros()),
            |row| row.get::<_, [u8; 32]>(0),
        )
        .optional()
        .map_err(storage)?;
    if !stored.is_some_and(|digest| hash.ct_eq(&InviteTokenHash::from_bytes(digest))) {
        return Err(DbError::AuthenticationRejected);
    }
    let user = insert_user(tx, new_user, InstanceRole::Member)?;
    if !retire_invite(tx, now, selector)? {
        return Err(DbError::Conflict);
    }
    effects::applied(
        tx,
        Mutation {
            actor: Actor::Anonymous,
            request,
        },
        now,
        AuditAction::InviteRedeemed(selector, user.id),
        user,
    )
}

pub(crate) fn disable_user(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    id: UserId,
) -> Result<Committed<()>, DbError> {
    let account = require_user(tx, id)?;
    if account.status != AccountStatus::Enabled {
        return Err(DbError::Conflict);
    }
    tx.execute(
        "UPDATE users SET disabled = 1, auth_version = ?2 WHERE id = ?1",
        (id.as_bytes(), bumped_version(&account)?),
    )
    .map_err(storage)?;
    tx.execute(
        "UPDATE web_sessions SET revoked_at = ?2 WHERE user_id = ?1 AND revoked_at IS NULL",
        (id.as_bytes(), now.as_unix_micros()),
    )
    .map_err(storage)?;
    effects::applied(tx, mutation, now, AuditAction::UserDisabled(id), ())
}

pub(crate) fn lookup_login(conn: &Connection, login: &LoginKey) -> Result<Option<Login>, DbError> {
    conn.query_row(
        "SELECT u.id, u.username, u.email, u.admin, u.disabled, u.auth_version,
                c.password_phc, c.totp_secret
         FROM login_keys AS k JOIN users AS u ON u.id = k.user_id
         JOIN credentials AS c ON c.user_id = u.id WHERE k.login = ?1",
        [login.as_str()],
        |row| {
            Ok(Login {
                user: user_row(row)?,
                password: PasswordHash::from_phc(row.get(6)?),
                totp: row
                    .get::<_, Option<Vec<u8>>>(7)?
                    .map(EncryptedTotpSecret::from_ciphertext),
            })
        },
    )
    .optional()
    .map_err(storage)
}

pub(crate) fn set_password(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    user: UserId,
    expected_version: u64,
    password: PasswordHash,
) -> Result<Committed<()>, DbError> {
    let account = require_user(tx, user)?;
    check_version(&account, expected_version)?;
    tx.execute(
        "UPDATE credentials SET password_phc = ?2 WHERE user_id = ?1",
        (user.as_bytes(), password.as_phc()),
    )
    .map_err(storage)?;
    bump_auth_version(tx, &account)?;
    effects::applied(tx, mutation, now, AuditAction::PasswordSet(user), ())
}

pub(crate) fn require_user(conn: &Connection, user: UserId) -> Result<User, DbError> {
    find_user(conn, user)?.ok_or(DbError::NotFound)
}

pub(crate) fn find_user(conn: &Connection, user: UserId) -> Result<Option<User>, DbError> {
    conn.query_row(
        "SELECT id, username, email, admin, disabled, auth_version FROM users WHERE id = ?1",
        [user.as_bytes()],
        user_row,
    )
    .optional()
    .map_err(storage)
}

pub(crate) fn user_row(row: &Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: sql::id(row, 0, UserId::from_bytes)?,
        username: stored_login(row.get_ref(1)?.as_str()?, 1)?,
        email: row
            .get_ref(2)?
            .as_str_or_null()?
            .map(|key| stored_login(key, 2))
            .transpose()?,
        role: if row.get(3)? {
            InstanceRole::Admin
        } else {
            InstanceRole::Member
        },
        status: if row.get(4)? {
            AccountStatus::Disabled
        } else {
            AccountStatus::Enabled
        },
        auth_version: sql::version(row, 5)?,
    })
}

pub(crate) fn stored_login(key: &str, column: usize) -> rusqlite::Result<LoginKey> {
    LoginKey::new(key)
        .filter(|normalized| normalized.as_str() == key)
        .ok_or_else(|| sql::invalid_column(column, Type::Text, "invalid normalized login"))
}

pub(crate) fn check_version(account: &User, expected: u64) -> Result<(), DbError> {
    if account.auth_version != expected {
        return Err(DbError::Conflict);
    }
    Ok(())
}

pub(crate) fn bump_auth_version(tx: &Transaction<'_>, account: &User) -> Result<(), DbError> {
    tx.execute(
        "UPDATE users SET auth_version = ?2 WHERE id = ?1",
        (account.id.as_bytes(), bumped_version(account)?),
    )
    .map_err(storage)?;
    Ok(())
}

fn bumped_version(account: &User) -> Result<i64, DbError> {
    sql::increment_version(Some(account.auth_version))
}

fn insert_user(tx: &Transaction<'_>, new: NewUser, role: InstanceRole) -> Result<User, DbError> {
    let inserted = tx
        .execute(
            "INSERT INTO users (id, username, email, admin) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO NOTHING",
            params![
                new.id.as_bytes(),
                new.username.as_str(),
                new.email.as_ref().map(LoginKey::as_str),
                role == InstanceRole::Admin,
            ],
        )
        .map_err(storage)?;
    if inserted == 0 {
        return Err(DbError::Conflict);
    }
    let email_alias = new.email.as_ref().filter(|email| *email != &new.username);
    for login in std::iter::once(&new.username).chain(email_alias) {
        let inserted = tx
            .execute(
                "INSERT INTO login_keys (login, user_id) VALUES (?1, ?2)
                 ON CONFLICT (login) DO NOTHING",
                (login.as_str(), new.id.as_bytes()),
            )
            .map_err(storage)?;
        if inserted == 0 {
            return Err(DbError::Conflict);
        }
    }
    tx.execute(
        "INSERT INTO credentials (user_id, password_phc) VALUES (?1, ?2)",
        (new.id.as_bytes(), new.password.as_phc()),
    )
    .map_err(storage)?;
    Ok(User {
        id: new.id,
        username: new.username,
        email: new.email,
        role,
        status: AccountStatus::Enabled,
        auth_version: 1,
    })
}
