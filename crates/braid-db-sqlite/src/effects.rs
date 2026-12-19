use crate::{sql, storage};
use braid_db::{
    AuditAction, AuditEntry, AuditResult, Committed, DbError, InviteSelector, Mutation,
    OutboxEvent, OutboxKind, OutboxSeq, Page, PageLimit, PageRequest, Request, SignInMethod,
    SubscriberId,
};
use braid_types::{
    Actor, AgentId, BraidComponent, DeployKeyId, JobId, PendingPasswordId, PushRule,
    RecoveryCodeId, RepoId, RequestId, SessionGrants, SessionId, Timestamp, TokenId, TokenScope,
    TokenScopes, TrustTier, UserId, WebSessionId,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params, types::Type};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, num::NonZeroU64};

// Keep the disk encoding private and independent of API serialization. Named
// MessagePack retains explicit actor/action tags and UUIDs as 16-byte values.
#[derive(Serialize, Deserialize)]
struct StoredActor(#[serde(with = "ActorRecord")] Actor);

#[derive(Serialize, Deserialize)]
#[serde(remote = "Actor", rename_all = "snake_case")]
enum ActorRecord {
    User {
        user: UserId,
    },
    Token {
        user: UserId,
        token: TokenId,
        #[serde(with = "ScopesRecord")]
        scopes: TokenScopes,
    },
    Session {
        session: SessionId,
        agent: AgentId,
        principal: UserId,
        #[serde(with = "GrantsRecord")]
        grants: SessionGrants,
    },
    Reviewer {
        session: SessionId,
        agent: AgentId,
        repo: RepoId,
    },
    Job {
        job: JobId,
        #[serde(with = "TierRecord")]
        trust_tier: TrustTier,
        repo: RepoId,
        permissions: BTreeSet<String>,
    },
    DeployKey {
        key: DeployKeyId,
        repo: RepoId,
        write: bool,
    },
    Braid {
        #[serde(with = "ComponentRecord")]
        component: BraidComponent,
    },
    Anonymous,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "TokenScopes")]
struct ScopesRecord {
    #[serde(with = "scopes")]
    scopes: BTreeSet<TokenScope>,
    repositories: Option<BTreeSet<RepoId>>,
}

mod scopes {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(remote = "TokenScope", rename_all = "snake_case")]
    enum Scope {
        RepoRead,
        RepoWrite,
        Queue,
        SessionsStart,
        SessionsAttach,
        InboxRead,
        ChecksWrite,
        Admin,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct StoredScope(#[serde(with = "Scope")] TokenScope);

    pub(super) fn serialize<S>(scopes: &BTreeSet<TokenScope>, ser: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        ser.collect_seq(scopes.iter().copied().map(StoredScope))
    }

    pub(super) fn deserialize<'de, D>(de: D) -> Result<BTreeSet<TokenScope>, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Vec::<StoredScope>::deserialize(de).map(|scopes| scopes.into_iter().map(|s| s.0).collect())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "SessionGrants")]
struct GrantsRecord {
    repo: RepoId,
    branch_scope: Option<String>,
    #[serde(with = "PushRecord")]
    push: PushRule,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "PushRule", rename_all = "snake_case")]
enum PushRecord {
    Allow,
    Ask,
    Never,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "TrustTier", rename_all = "snake_case")]
enum TierRecord {
    Protected,
    Candidate,
    Member,
    Untrusted,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "BraidComponent", rename_all = "snake_case")]
enum ComponentRecord {
    Queue,
    Restack,
    Gc,
    Settings,
}

#[derive(Serialize, Deserialize)]
struct StoredAction(#[serde(with = "ActionRecord")] AuditAction);

#[derive(Serialize, Deserialize)]
#[serde(remote = "AuditAction", rename_all = "snake_case")]
enum ActionRecord {
    SetupTokenRotated,
    InstanceClaimed(UserId),
    UserCreated(UserId),
    InviteIssued(#[serde(with = "InviteRecord")] InviteSelector),
    InviteRedeemed(#[serde(with = "InviteRecord")] InviteSelector, UserId),
    InviteRevoked(#[serde(with = "InviteRecord")] InviteSelector),
    UserDisabled(UserId),
    PasswordFailure,
    PasswordAccepted(UserId),
    PendingPasswordRevoked(UserId, PendingPasswordId),
    PasswordSet(UserId),
    TotpEnrolled(UserId),
    TotpRemoved(UserId),
    RecoveryCodeRevoked(UserId, RecoveryCodeId),
    PasskeyRegistered(UserId),
    PasskeyRenamed(UserId),
    PasskeyRemoved(UserId),
    PasskeyCounterRegression,
    SignedIn(UserId, WebSessionId),
    SignInDenied(#[serde(with = "MethodRecord")] SignInMethod),
    WebSessionRevoked(UserId, WebSessionId),
    OtherWebSessionsRevoked(UserId, WebSessionId, u64),
    InstanceSettingsSet,
    FeatureFlagSet(String),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "InviteSelector")]
struct InviteRecord([u8; 16]);

#[derive(Serialize, Deserialize)]
#[serde(remote = "SignInMethod", rename_all = "snake_case")]
enum MethodRecord {
    Password,
    Totp,
    RecoveryCode,
    Passkey,
}

pub(crate) fn applied<T>(
    tx: &Transaction<'_>,
    mutation: Mutation,
    now: Timestamp,
    action: AuditAction,
    value: T,
) -> Result<Committed<T>, DbError> {
    record(tx, mutation, now, action, AuditResult::Applied, value)
}

pub(crate) fn record<T>(
    tx: &Transaction<'_>,
    mutation: Mutation,
    now: Timestamp,
    action: AuditAction,
    result: AuditResult,
    value: T,
) -> Result<Committed<T>, DbError> {
    let actor = rmp_serde::to_vec_named(&StoredActor(mutation.actor)).map_err(storage)?;
    let action = rmp_serde::to_vec_named(&StoredAction(action)).map_err(storage)?;
    let seq = append(tx, &actor, Some(&action))?;
    tx.execute(
        "INSERT INTO audit (seq, request_id, occurred_at, actor, action, denied)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            seq.get(),
            mutation.request.id.as_bytes(),
            now.as_unix_micros(),
            actor,
            action,
            result == AuditResult::Denied,
        ],
    )
    .map_err(storage)?;
    Ok(Committed { value, seq })
}

pub(crate) fn invalidate(
    tx: &Transaction<'_>,
    mutation: Mutation,
) -> Result<Committed<()>, DbError> {
    let actor = rmp_serde::to_vec_named(&StoredActor(mutation.actor)).map_err(storage)?;
    let seq = append(tx, &actor, None)?;
    Ok(Committed { value: (), seq })
}

fn append(tx: &Transaction<'_>, actor: &[u8], action: Option<&[u8]>) -> Result<OutboxSeq, DbError> {
    tx.query_row(
        "INSERT INTO outbox (actor, action) VALUES (?1, ?2) RETURNING seq",
        (actor, action),
        |row| sql::seq(row, 0),
    )
    .map_err(storage)
}

pub(crate) fn list_audit(
    tx: &Transaction<'_>,
    page: PageRequest<OutboxSeq>,
) -> Result<Page<AuditEntry, OutboxSeq>, DbError> {
    let mut statement = tx
        .prepare(
            "SELECT seq, request_id, occurred_at, actor, action, denied
             FROM audit WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )
        .map_err(storage)?;
    let items = statement
        .query_map(
            (
                page.after.map_or(0, OutboxSeq::get),
                sql::limit_plus_one(page.limit),
            ),
            |row| {
                Ok(AuditEntry {
                    seq: sql::seq(row, 0)?,
                    request: Request {
                        id: sql::id(row, 1, RequestId::from_bytes)?,
                    },
                    recorded_at: sql::timestamp(row, 2)?,
                    actor: decode::<StoredActor>(row, 3)?.0,
                    action: decode::<StoredAction>(row, 4)?.0,
                    result: if row.get(5)? {
                        AuditResult::Denied
                    } else {
                        AuditResult::Applied
                    },
                })
            },
        )
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    Ok(sql::page(items, page.limit, |entry| entry.seq))
}

pub(crate) fn outbox_head(tx: &Transaction<'_>) -> Result<Option<OutboxSeq>, DbError> {
    match outbox_bounds(tx)?.0 {
        0 => Ok(None),
        head => OutboxSeq::new(head)
            .map(Some)
            .ok_or_else(|| storage(sql::invalid_column(0, Type::Integer, "invalid log head"))),
    }
}

pub(crate) fn read_outbox(
    tx: &Transaction<'_>,
    page: PageRequest<OutboxSeq>,
) -> Result<Page<OutboxEvent, OutboxSeq>, DbError> {
    let (head, pruned) = outbox_bounds(tx)?;
    let after = page.after.map_or(0, OutboxSeq::get);
    if after > head {
        return Err(DbError::InvalidCursor);
    }
    if after < pruned {
        return Err(DbError::CursorExpired {
            resume_after: OutboxSeq::new(head).ok_or_else(|| {
                storage(sql::invalid_column(0, Type::Integer, "invalid log head"))
            })?,
        });
    }
    let mut statement = tx
        .prepare("SELECT seq, actor, action FROM outbox WHERE seq > ?1 ORDER BY seq LIMIT ?2")
        .map_err(storage)?;
    let items = statement
        .query_map((after, sql::limit_plus_one(page.limit)), |row| {
            Ok(OutboxEvent {
                seq: sql::seq(row, 0)?,
                actor: decode::<StoredActor>(row, 1)?.0,
                kind: if row.get_ref(2)? == rusqlite::types::ValueRef::Null {
                    OutboxKind::InvalidateInstance
                } else {
                    OutboxKind::Change(decode::<StoredAction>(row, 2)?.0)
                },
            })
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    Ok(sql::page(items, page.limit, |event| event.seq))
}

pub(crate) fn subscriber_cursor(
    conn: &Connection,
    subscriber: &SubscriberId,
) -> Result<Option<OutboxSeq>, DbError> {
    conn.query_row(
        "SELECT seq FROM outbox_subscribers WHERE subscriber = ?1",
        [subscriber.as_str()],
        |row| sql::seq(row, 0),
    )
    .optional()
    .map_err(storage)
}

pub(crate) fn advance_subscriber_cursor(
    tx: &Transaction<'_>,
    subscriber: &SubscriberId,
    expected: Option<OutboxSeq>,
    through: OutboxSeq,
) -> Result<(), DbError> {
    let actual = subscriber_cursor(tx, subscriber)?;
    if actual != expected || actual.is_some_and(|value| through < value) {
        return Err(DbError::Conflict);
    }
    if through.get() > outbox_bounds(tx)?.0 {
        return Err(DbError::InvalidCursor);
    }
    if actual != Some(through) {
        tx.execute(
            "INSERT INTO outbox_subscribers (subscriber, seq) VALUES (?1, ?2)
             ON CONFLICT (subscriber) DO UPDATE SET seq = excluded.seq",
            (subscriber.as_str(), through.get()),
        )
        .map_err(storage)?;
    }
    Ok(())
}

pub(crate) fn prune_outbox(
    tx: &Transaction<'_>,
    required: &[SubscriberId],
    keep_recent: NonZeroU64,
    limit: PageLimit,
) -> Result<Option<OutboxSeq>, DbError> {
    for id in required {
        if subscriber_cursor(tx, id)?.is_none() {
            return Ok(None);
        }
    }
    let slowest: Option<i64> = tx
        .query_row("SELECT min(seq) FROM outbox_subscribers", [], |row| {
            row.get(0)
        })
        .map_err(storage)?;
    let Some(slowest) = slowest else {
        return Ok(None);
    };
    let (head, floor) = outbox_bounds(tx)?;
    let through = head
        .saturating_sub_unsigned(keep_recent.get())
        .min(slowest)
        .min(floor.saturating_add(i64::from(limit.get())));
    if through <= floor {
        return Ok(None);
    }
    tx.execute("DELETE FROM outbox WHERE seq <= ?1", [through])
        .map_err(storage)?;
    tx.execute(
        "UPDATE outbox_retention SET pruned_through = ?1 WHERE id = 1",
        [through],
    )
    .map_err(storage)?;
    Ok(OutboxSeq::new(through))
}

fn outbox_bounds(conn: &Connection) -> Result<(i64, i64), DbError> {
    // sqlite_sequence survives pruning, including when outbox is empty.
    conn.query_row(
        "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name = 'outbox'), 0), pruned_through
         FROM outbox_retention WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .map_err(storage)
}

fn decode<T: serde::de::DeserializeOwned>(row: &Row<'_>, column: usize) -> rusqlite::Result<T> {
    let encoded = row.get_ref(column)?.as_blob()?;
    rmp_serde::from_slice(encoded)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(column, Type::Blob, Box::new(err)))
}
