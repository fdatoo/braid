use braid_db::{DbError, OutboxSeq, Page, PageLimit};
use braid_types::{InvalidId, Timestamp};
use rusqlite::{Row, types::Type};
use std::io;

pub(crate) fn invalid_column(column: usize, kind: Type, expected: &'static str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        column,
        kind,
        Box::new(io::Error::new(io::ErrorKind::InvalidData, expected)),
    )
}

pub(crate) fn id<T>(
    row: &Row<'_>,
    column: usize,
    decode: impl FnOnce([u8; 16]) -> Result<T, InvalidId>,
) -> rusqlite::Result<T> {
    decode(row.get(column)?)
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(column, Type::Blob, Box::new(err)))
}

pub(crate) fn timestamp(row: &Row<'_>, column: usize) -> rusqlite::Result<Timestamp> {
    row.get(column).map(Timestamp::from_unix_micros)
}

pub(crate) fn optional_timestamp(
    row: &Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<Timestamp>> {
    Ok(row
        .get::<_, Option<i64>>(column)?
        .map(Timestamp::from_unix_micros))
}

pub(crate) fn seq(row: &Row<'_>, column: usize) -> rusqlite::Result<OutboxSeq> {
    OutboxSeq::new(row.get(column)?)
        .ok_or_else(|| invalid_column(column, Type::Integer, "invalid outbox sequence"))
}

pub(crate) fn version(row: &Row<'_>, column: usize) -> rusqlite::Result<u64> {
    optional_version(row, column)?
        .ok_or_else(|| invalid_column(column, Type::Null, "missing version"))
}

pub(crate) fn optional_version(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<u64>> {
    row.get::<_, Option<i64>>(column)?
        .map(|version| {
            u64::try_from(version)
                .ok()
                .filter(|version| *version > 0)
                .ok_or_else(|| invalid_column(column, Type::Integer, "invalid version"))
        })
        .transpose()
}

pub(crate) fn limit_plus_one(limit: PageLimit) -> u16 {
    limit.get() + 1
}

pub(crate) fn page<T, C>(
    mut items: Vec<T>,
    limit: PageLimit,
    cursor: impl FnOnce(&T) -> C,
) -> Page<T, C> {
    let next = if items.len() > usize::from(limit.get()) {
        items.pop();
        items.last().map(cursor)
    } else {
        None
    };
    Page { items, next }
}

pub(crate) fn next_version(actual: Option<u64>, expected: Option<u64>) -> Result<i64, DbError> {
    if actual != expected {
        return Err(DbError::Conflict);
    }
    increment_version(actual)
}

pub(crate) fn increment_version(current: Option<u64>) -> Result<i64, DbError> {
    current
        .unwrap_or(0)
        .checked_add(1)
        .and_then(|version| i64::try_from(version).ok())
        .ok_or(DbError::InvalidInput)
}
