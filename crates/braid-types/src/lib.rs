//! Shared domain values. This crate does not read a clock, generate entropy,
//! authenticate requests, or make authorization decisions.

mod actor;
mod error;
pub mod flags;
mod id;
mod oid;
mod secret;

pub use actor::{
    Actor, BraidComponent, PushRule, SessionGrants, TokenScope, TokenScopes, TrustTier,
};
pub use error::{ApiError, ErrorCode};
pub use id::*;
pub use oid::{HashAlgorithm, InvalidOid, Oid};
pub use secret::Secret;

use serde::{Deserialize, Serialize};

/// Value with a version that changes on every committed edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Versioned<T> {
    /// Non-reused version of this key.
    pub version: u64,
    /// Current value.
    pub value: T,
}

/// Signed integer microseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timestamp(i64);

impl Timestamp {
    /// Uses the supplied microsecond count without rounding.
    pub const fn from_unix_micros(micros: i64) -> Self {
        Self(micros)
    }

    /// Returns the signed microsecond count for persistence or transport.
    pub const fn as_unix_micros(self) -> i64 {
        self.0
    }
}
