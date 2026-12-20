use crate::identity::InviteSelector;
use braid_types::{
    Actor, PendingPasswordId, RecoveryCodeId, RequestId, Timestamp, UserId, WebSessionId,
};
use std::{
    error::Error,
    fmt,
    num::{NonZeroI64, NonZeroU16},
};

/// Database failure, distinct from an absent optional record.
#[derive(Debug)]
#[non_exhaustive]
pub enum DbError {
    /// A target is missing or outside the requested parent scope.
    NotFound,
    /// A precondition, uniqueness constraint or compare-and-set failed.
    Conflict,
    /// A credential, proof or account is not eligible to grant access.
    AuthenticationRejected,
    /// The password throttle is active for this pair.
    PasswordPaused {
        /// The first instant a fresh attempt is allowed.
        until: Timestamp,
    },
    /// A value cannot represent a valid operation.
    InvalidInput,
    /// The requested outbox cursor is ahead of the committed log.
    InvalidCursor,
    /// Replay would miss pruned history. The subscriber must refetch.
    CursorExpired {
        /// Log head at the failed read. Capture it before refetching so events
        /// committed during the refetch remain replayable afterward.
        resume_after: OutboxSeq,
    },
    /// Storage failed and the operation did not commit.
    Storage(Box<dyn Error + Send + Sync>),
    /// The adapter lost its result and cannot establish whether it committed.
    CommitUnknown(Box<dyn Error + Send + Sync>),
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "record not found",
            Self::Conflict => "database precondition failed",
            Self::AuthenticationRejected => "credential not accepted",
            Self::PasswordPaused { .. } => "password attempts paused",
            Self::InvalidInput => "invalid database operation input",
            Self::InvalidCursor => "outbox cursor ahead of committed log",
            Self::CursorExpired { .. } => "outbox history no longer available",
            Self::Storage(_) => "database operation failed",
            Self::CommitUnknown(_) => "database commit outcome unknown",
        })
    }
}

impl Error for DbError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Storage(source) | Self::CommitUnknown(source) => Some(source.as_ref()),
            _ => None,
        }
    }
}

/// Caller-supplied request metadata. It does not set the operation time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// Audit correlation identifier.
    pub id: RequestId,
}

/// Context for a mutation already authorized by the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mutation {
    /// Authenticated actor or explicit `Actor::Braid` component.
    pub actor: Actor,
    /// Request correlation.
    pub request: Request,
}

/// Valid database page size. An edge may impose a smaller cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageLimit(NonZeroU16);

impl PageLimit {
    /// Maximum number of records returned by any M0 list operation.
    pub const MAX: u16 = 100;

    /// Accepts sizes in `1..=MAX`.
    pub fn new(size: u16) -> Option<Self> {
        NonZeroU16::new(size)
            .filter(|size| size.get() <= Self::MAX)
            .map(Self)
    }

    /// Maximum number of returned records for this request.
    pub fn get(self) -> u16 {
        self.0.get()
    }
}

/// A bounded keyset page, not an offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRequest<C> {
    /// Exclusive cursor in the requested list's key order.
    pub after: Option<C>,
    /// Maximum page size.
    pub limit: PageLimit,
}

/// One page from a single database read snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T, C> {
    /// Ordered records, at most the requested limit.
    pub items: Vec<T>,
    /// Last returned key if more records existed at read time; otherwise `None`.
    pub next: Option<C>,
}

/// An instance-wide committed outbox position, independent of ref or stream offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutboxSeq(NonZeroI64);

impl OutboxSeq {
    /// Accepts positive positions representable in a signed database integer.
    /// Use `None` on a cursor to read from before the first position.
    pub fn new(value: i64) -> Option<Self> {
        NonZeroI64::new(value).filter(|v| v.get() > 0).map(Self)
    }

    /// Database sequence value.
    pub fn get(self) -> i64 {
        self.0.get()
    }
}

/// An opaque password throttle bucket ID, independent of the login or address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordThrottleId(OutboxSeq);

impl PasswordThrottleId {
    /// Uses an instance-local position reserved for this bucket.
    pub fn from_position(position: OutboxSeq) -> Self {
        Self(position)
    }

    /// Returns the underlying value for storage.
    pub fn position(self) -> OutboxSeq {
        self.0
    }
}

/// A domain mutation that committed with its matching outbox row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Committed<T> {
    /// The operation's result.
    pub value: T,
    /// Position of the appended event.
    pub seq: OutboxSeq,
}

/// A privileged operation and its target. Contains no credential material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditAction {
    /// Setup token rotated. The target is the instance.
    SetupTokenRotated,
    /// Unclaimed instance was claimed by its first admin.
    InstanceClaimed(UserId),
    /// An account was provisioned.
    UserCreated(UserId),
    /// An administrator issued an invite.
    InviteIssued(InviteSelector),
    /// An invite was spent and its member account was created.
    InviteRedeemed(InviteSelector, UserId),
    /// A live instance invite was revoked.
    InviteRevoked(InviteSelector),
    /// An account was disabled and its web sessions revoked.
    UserDisabled(UserId),
    /// A failed password attempt. No account existence is implied.
    PasswordFailure,
    /// A failed password attempt started a new pause for this bucket.
    PasswordLockout(PasswordThrottleId, Timestamp),
    /// A password was accepted for a pending sign-in, not a web session.
    PasswordAccepted(UserId),
    /// A pending password sign-in was revoked under its owner.
    PendingPasswordRevoked(UserId, PendingPasswordId),
    /// A password was set.
    PasswordSet(UserId),
    /// TOTP and recovery codes were enrolled.
    TotpEnrolled(UserId),
    /// TOTP and its recovery codes were removed.
    TotpRemoved(UserId),
    /// An individual recovery code was revoked under its owner.
    RecoveryCodeRevoked(UserId, RecoveryCodeId),
    /// An account registered a passkey.
    PasskeyRegistered(UserId),
    /// An account renamed a passkey.
    PasskeyRenamed(UserId),
    /// An account removed a passkey.
    PasskeyRemoved(UserId),
    /// An authentic passkey assertion presented a non-increasing counter.
    PasskeyCounterRegression,
    /// A web sign-in granted a session.
    SignedIn(UserId, WebSessionId),
    /// A session grant was denied, with no account existence implied.
    SignInDenied(SignInMethod),
    /// A session was revoked under its owning account.
    WebSessionRevoked(UserId, WebSessionId),
    /// Other web sessions were revoked. Records the owner, kept session and count.
    OtherWebSessionsRevoked(UserId, WebSessionId, u64),
    /// Public instance settings changed.
    InstanceSettingsSet,
    /// Historical records did not include the committed override.
    FeatureFlagSet(String),
    /// An override committed at this version, independent of later flips.
    FeatureFlagChanged {
        /// Registry name at the time of the change.
        name: String,
        /// Stored override, not the registry default.
        enabled: bool,
        /// Version assigned by the writer.
        version: u64,
    },
}

/// Verification flow used by a denied sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInMethod {
    /// Password without a second factor.
    Password,
    /// Password and TOTP.
    Totp,
    /// Password and recovery code.
    RecoveryCode,
    /// Passkey assertion.
    Passkey,
}

/// Outcome of an operation recorded in the audit trail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditResult {
    /// The requested action was applied.
    Applied,
    /// Authentication was denied and the failure was recorded.
    Denied,
    /// Authentication was denied and this failure started a pause.
    LockedOut,
}

/// Audit row written by the same transaction as the privileged change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    /// Key of this entry, the sequence of the corresponding outbox event.
    pub seq: OutboxSeq,
    /// Request correlation.
    pub request: Request,
    /// Operation time sampled inside the writer.
    pub recorded_at: Timestamp,
    /// Actor that caused the action, including an explicit system identity.
    pub actor: Actor,
    /// What happened and to which resource.
    pub action: AuditAction,
    /// Outcome of the action.
    pub result: AuditResult,
}

impl AuditEntry {
    /// The account the actor represented, if any, not the target of the action.
    pub fn principal(&self) -> Option<UserId> {
        self.actor.principal_user()
    }
}

/// Optional predicates applied together before taking an audit page.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AuditFilter {
    /// Match the exact request ID.
    pub request_id: Option<RequestId>,
    /// Match the recorded outcome.
    pub result: Option<AuditResult>,
    /// Inclusive start of the operation time range.
    pub from: Option<Timestamp>,
    /// Exclusive end of the operation time range.
    pub before: Option<Timestamp>,
}

/// A thin outbox event, with no credentials or resource contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxKind {
    /// The action and affected resource from a domain operation.
    Change(AuditAction),
    /// Invalidate instance data without changing a stored resource.
    InvalidateInstance,
}

/// A committed event for internal consumers. The live delivery service checks
/// current authorization per subscriber before sending anything to a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEvent {
    /// Global replay cursor.
    pub seq: OutboxSeq,
    /// Original causing actor. Delivery does not confer this actor's authority.
    pub actor: Actor,
    /// Event kind and resource key.
    pub kind: OutboxKind,
}

/// Stable name of a trusted internal consumer, not a browser subscription ID.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SubscriberId(String);

impl SubscriberId {
    /// Accepts a nonempty name of at most 128 bytes.
    pub fn new(name: impl Into<String>) -> Option<Self> {
        let name = name.into();
        (!name.is_empty() && name.len() <= 128).then_some(Self(name))
    }

    /// Persistent key for the subscriber.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// M0 instance address settings. Saving addresses does not imply reachability
/// or provision a runner or hosted agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceSettings {
    /// Public base URL.
    pub public_url: String,
    /// Advertised SSH hostname.
    pub ssh_host: String,
    /// Advertised SSH port.
    pub ssh_port: NonZeroU16,
    /// Separate content origin, if configured.
    pub content_origin: Option<String>,
}
