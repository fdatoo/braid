use crate::Timestamp;
use serde::{Deserialize, Serialize};
use std::{error::Error, fmt, str::FromStr};
use uuid::{Builder, Uuid, Variant, Version};

/// An identifier could not be read or constructed as a UUIDv7.
#[derive(Debug)]
pub enum InvalidId {
    /// The input is not UUID text.
    Text(uuid::Error),
    /// The UUID does not have the version and variant required by UUIDv7.
    NotV7,
    /// The time is outside the UUIDv7 48-bit Unix millisecond range.
    TimestampOutOfRange,
}

impl fmt::Display for InvalidId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(err) => err.fmt(f),
            Self::NotV7 => f.write_str("expected an RFC 9562 UUIDv7"),
            Self::TimestampOutOfRange => f.write_str("timestamp is outside the UUIDv7 range"),
        }
    }
}

impl Error for InvalidId {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Text(err) => Some(err),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "api-schema", derive(schemars::JsonSchema))]
#[serde(try_from = "Uuid", into = "Uuid")]
#[repr(transparent)]
struct V7(Uuid);

impl V7 {
    fn from_timestamp(time: Timestamp, entropy: [u8; 10]) -> Result<Self, InvalidId> {
        let micros =
            u64::try_from(time.as_unix_micros()).map_err(|_| InvalidId::TimestampOutOfRange)?;
        let millis = micros / 1_000;
        if millis >= (1 << 48) {
            return Err(InvalidId::TimestampOutOfRange);
        }
        Ok(Self(
            Builder::from_unix_timestamp_millis(millis, &entropy).into_uuid(),
        ))
    }
}

impl TryFrom<Uuid> for V7 {
    type Error = InvalidId;

    fn try_from(uuid: Uuid) -> Result<Self, Self::Error> {
        if uuid.get_version() == Some(Version::SortRand) && uuid.get_variant() == Variant::RFC4122 {
            Ok(Self(uuid))
        } else {
            Err(InvalidId::NotV7)
        }
    }
}

impl From<V7> for Uuid {
    fn from(id: V7) -> Self {
        id.0
    }
}

macro_rules! entity_ids {
    ($($(#[$docs:meta])* $name:ident,)*) => {$(
        $(#[$docs])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[cfg_attr(feature = "api-schema", derive(schemars::JsonSchema))]
        #[serde(transparent)]
        #[repr(transparent)]
        pub struct $name(V7);

        impl $name {
            /// Constructs a UUIDv7 with caller-supplied entropy. The UUID encodes
            /// time to millisecond precision and does not order creations within
            /// the same millisecond. Supply fresh entropy for each ID.
            pub fn from_timestamp(time: Timestamp, entropy: [u8; 10]) -> Result<Self, InvalidId> {
                V7::from_timestamp(time, entropy).map(Self)
            }

            /// Validates the 16 bytes read from storage.
            pub fn from_bytes(bytes: [u8; 16]) -> Result<Self, InvalidId> {
                V7::try_from(Uuid::from_bytes(bytes)).map(Self)
            }

            /// Returns the UUID bytes in network order, as stored in the database.
            pub const fn as_bytes(&self) -> &[u8; 16] {
                self.0.0.as_bytes()
            }
        }

        impl FromStr for $name {
            type Err = InvalidId;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                V7::try_from(s.parse::<Uuid>().map_err(InvalidId::Text)?).map(Self)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0.0, f)
            }
        }
    )*};
}

entity_ids! {
    /// A person with an instance account.
    UserId,
    /// An organization.
    OrgId,
    /// A repository.
    ///
    /// Entity identifiers cannot be substituted for each other.
    /// ```compile_fail
    /// use braid_types::{RepoId, UserId};
    /// fn load_repo(_: RepoId) {}
    /// fn wrong_kind(user: UserId) { load_repo(user); }
    /// ```
    RepoId,
    /// An access token record, not the credential itself.
    TokenId,
    /// A repository deploy key record.
    DeployKeyId,
    /// A web sign-in session.
    WebSessionId,
    /// A pending password sign-in, separate from its continuation secret.
    PendingPasswordId,
    /// An individual recovery code, separate from its secret.
    RecoveryCodeId,
    /// A registered SSH key.
    SshKeyId,
    /// An agent session.
    SessionId,
    /// An agent.
    AgentId,
    /// A pipeline job.
    JobId,
    /// A runner.
    RunnerId,
    /// A pull request, separate from its repository-local display number.
    PullId,
    /// An issue, separate from its repository-local display number.
    IssueId,
    /// A comment.
    CommentId,
    /// A stack of pull requests.
    StackId,
    /// A merge queue lane.
    LaneId,
    /// A request correlation identifier.
    RequestId,
}
