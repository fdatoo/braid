use crate::{accounts, effects, sign_in, sql, storage};
use braid_db::{
    AuditAction, Committed, DbError, FlagKey, FlagSnapshot, InstanceRole, InstanceSettings,
    Mutation, Versioned,
};
use braid_types::{Actor, Timestamp, WebSessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

pub(crate) fn instance_settings(
    conn: &Connection,
) -> Result<Option<Versioned<InstanceSettings>>, DbError> {
    conn.query_row(
        "SELECT version, public_url, ssh_host, ssh_port, content_origin
         FROM settings_instance WHERE id = 1 AND version IS NOT NULL",
        [],
        |row| {
            Ok(Versioned {
                version: sql::version(row, 0)?,
                value: InstanceSettings {
                    public_url: row.get(1)?,
                    ssh_host: row.get(2)?,
                    ssh_port: row.get(3)?,
                    content_origin: row.get(4)?,
                },
            })
        },
    )
    .optional()
    .map_err(storage)
}

pub(crate) fn set_instance_settings(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    current: WebSessionId,
    expected: Option<u64>,
    settings: InstanceSettings,
) -> Result<Committed<u64>, DbError> {
    if !matches!(mutation.actor, Actor::User { .. }) {
        return Err(DbError::AuthenticationRejected);
    }
    let user = sign_in::session_owner(tx, now, &mutation.actor, current)?;
    if accounts::require_user(tx, user)?.role != InstanceRole::Admin {
        return Err(DbError::AuthenticationRejected);
    }
    let actual = tx
        .query_row(
            "SELECT version FROM settings_instance WHERE id = 1",
            [],
            |row| sql::optional_version(row, 0),
        )
        .map_err(storage)?;
    let version = sql::next_version(actual, expected)?;
    tx.execute(
        "UPDATE settings_instance SET version = ?1, public_url = ?2, ssh_host = ?3,
                ssh_port = ?4, content_origin = ?5 WHERE id = 1",
        params![
            version,
            settings.public_url,
            settings.ssh_host,
            settings.ssh_port,
            settings.content_origin,
        ],
    )
    .map_err(storage)?;
    effects::applied(
        tx,
        mutation,
        now,
        AuditAction::InstanceSettingsSet,
        version as u64,
    )
}

pub(crate) fn flag_snapshot(tx: &Transaction<'_>) -> Result<FlagSnapshot, DbError> {
    FlagSnapshot::try_from_fn(|flag| read_flag_override(tx, flag.spec().name))
}

pub(crate) fn feature_flag(
    conn: &Connection,
    key: &FlagKey,
) -> Result<Option<Versioned<bool>>, DbError> {
    read_flag_override(conn, key.name())
}

fn read_flag_override(conn: &Connection, name: &str) -> Result<Option<Versioned<bool>>, DbError> {
    conn.query_row(
        "SELECT version, enabled FROM feature_flags WHERE name = ?1",
        [name],
        |row| {
            Ok(Versioned {
                version: sql::version(row, 0)?,
                value: row.get(1)?,
            })
        },
    )
    .optional()
    .map_err(storage)
}

pub(crate) fn set_feature_flag(
    tx: &Transaction<'_>,
    now: Timestamp,
    mutation: Mutation,
    key: FlagKey,
    expected: Option<u64>,
    enabled: bool,
) -> Result<Committed<u64>, DbError> {
    let actual = feature_flag(tx, &key)?.map(|flag| flag.version);
    let version = sql::next_version(actual, expected)?;
    tx.execute(
        "INSERT INTO feature_flags (name, version, enabled) VALUES (?1, ?2, ?3)
         ON CONFLICT (name) DO UPDATE SET version = excluded.version, enabled = excluded.enabled",
        (key.name(), version, enabled),
    )
    .map_err(storage)?;
    effects::applied(
        tx,
        mutation,
        now,
        AuditAction::FeatureFlagChanged {
            name: key.into_name(),
            enabled,
            version: version as u64,
        },
        version as u64,
    )
}

pub(crate) fn schema_version(conn: &Connection) -> Result<u32, DbError> {
    conn.query_row(
        "SELECT coalesce(max(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )
    .map_err(storage)
}
