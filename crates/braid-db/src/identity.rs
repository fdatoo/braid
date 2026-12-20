//! Inputs and snapshots for M0 identity operations.

use crate::DbError;
use braid_types::{PendingPasswordId, RecoveryCodeId, Timestamp, UserId, WebSessionId};
use std::{net::IpAddr, sync::Arc};
use subtle::ConstantTimeEq;

/// A login identifier keyed the same way for account lookup and throttling.
///
/// M0 trims surrounding whitespace and lowercases ASCII. The account service
/// validates username and email syntax before provisioning accounts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LoginKey(String);

impl LoginKey {
    /// Normalizes an identifier, rejecting empty keys and keys over 254 bytes.
    pub fn new(input: &str) -> Option<Self> {
        let input = input.trim();
        (!input.is_empty() && input.len() <= 254).then(|| Self(input.to_ascii_lowercase()))
    }

    /// Returns the index key, not necessarily the original spelling.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One password throttle bucket, including for an unrecognized login.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PasswordAttempt {
    login: LoginKey,
    source: IpAddr,
}

impl PasswordAttempt {
    /// Uses the trusted client address, without its port. The edge, not the
    /// database, decides whether any proxy header can supply that address.
    pub fn new(login: LoginKey, source: IpAddr) -> Self {
        Self {
            login,
            source: source.to_canonical(),
        }
    }

    /// Normalized account lookup key.
    pub fn login(&self) -> &LoginKey {
        &self.login
    }

    /// Canonical source address.
    pub fn source(&self) -> IpAddr {
        self.source
    }
}

/// What the next password attempt for this pair may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordStatus {
    /// No active pause.
    Ready {
        /// Failures left before a pause, including the one that starts it.
        remaining: u8,
    },
    /// No password grant may commit during the pause.
    Paused {
        /// The first instant a fresh attempt is allowed.
        until: Timestamp,
    },
}

/// The shared password throttle transition. Backends apply it in the writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasswordThrottle(PasswordStatus);

impl Default for PasswordThrottle {
    fn default() -> Self {
        Self(PasswordStatus::Ready { remaining: 5 })
    }
}

impl PasswordThrottle {
    /// Reconstitutes the stored state. Rejects impossible remaining counts.
    pub fn from_stored(status: PasswordStatus) -> Option<Self> {
        match status {
            PasswordStatus::Ready { remaining: 1..=5 } | PasswordStatus::Paused { .. } => {
                Some(Self(status))
            }
            PasswordStatus::Ready { .. } => None,
        }
    }

    /// State to persist, without eliding an expired pause on a read.
    pub fn stored(self) -> PasswordStatus {
        self.0
    }

    /// An expired pause behaves like an absent throttle row.
    pub fn status(self, now: Timestamp) -> PasswordStatus {
        match self.0 {
            PasswordStatus::Paused { until } if now >= until => Self::default().0,
            other => other,
        }
    }

    /// Computes the next state, or rejects an attempt during an active pause
    /// without extending it. The fifth failure starts a 15-minute pause.
    ///
    /// Returns [`DbError::InvalidInput`] if the new deadline is unrepresentable.
    pub fn after_failure(self, now: Timestamp) -> Result<Self, DbError> {
        match self.status(now) {
            PasswordStatus::Paused { until } => Err(DbError::PasswordPaused { until }),
            PasswordStatus::Ready { remaining: 1 } => {
                let until = now
                    .as_unix_micros()
                    .checked_add(15 * 60 * 1_000_000)
                    .ok_or(DbError::InvalidInput)?;
                Ok(Self(PasswordStatus::Paused {
                    until: Timestamp::from_unix_micros(until),
                }))
            }
            PasswordStatus::Ready { remaining } => Ok(Self(PasswordStatus::Ready {
                remaining: remaining - 1,
            })),
        }
    }
}

macro_rules! stored_digests {
    ($($(#[$doc:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$doc])*
        pub struct $name([u8; 32]);

        impl $name {
            /// Wraps a digest already computed for this credential purpose.
            pub fn from_bytes(digest: [u8; 32]) -> Self {
                Self(digest)
            }

            /// Exposes digest bytes for persistence, not logs or API responses.
            pub fn as_bytes(&self) -> &[u8; 32] {
                &self.0
            }

            /// Compares an expected and presented digest in constant time.
            pub fn ct_eq(&self, other: &Self) -> bool {
                self.0.ct_eq(&other.0).into()
            }
        }
    )+};
}

stored_digests! {
    /// First-run setup token digest.
    SetupTokenHash,
    /// Invite token digest. The service requires the invite purpose tag and
    /// derives the digest for that purpose before submitting it.
    ///
    /// ```compile_fail,E0308
    /// use braid_db::{InviteTokenHash, SetupTokenHash};
    /// let _: InviteTokenHash = SetupTokenHash::from_bytes([0; 32]);
    /// ```
    InviteTokenHash,
    /// One recovery code digest.
    RecoveryCodeHash,
    /// The digest of the secret portion of a web session cookie.
    WebSessionHash,
    /// The purpose-bound digest of a password sign-in continuation secret.
    /// It cannot be used as a web session digest.
    PendingPasswordHash,
}

/// Public lookup selector for an invite, separate from its bearer secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InviteSelector(pub [u8; 16]);

/// Four bytes from the bearer for display only. Neither a selector nor a verifier.
pub type CredentialHint = [u8; 4];

/// Prepared verifier and display material for credential issuance.
pub struct IssuedCredential<H> {
    /// Purpose-specific digest.
    pub hash: H,
    /// Non-unique hint, never used to look up or accept a credential.
    pub display_hint: CredentialHint,
}

/// Current setup token metadata, accessible only through local operator tooling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetupTokenMetadata {
    /// Non-unique display hint.
    pub display_hint: CredentialHint,
    /// Writer time of the current rotation.
    pub rotated_at: Timestamp,
}

/// Metadata for an active, instance-owned invite. Does not contain its digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InviteMetadata {
    /// Public selector.
    pub selector: InviteSelector,
    /// Non-unique display hint.
    pub display_hint: CredentialHint,
    /// Exclusive deadline for redemption.
    pub expires_at: Timestamp,
}

/// One recovery code issued as part of a TOTP enrollment.
pub struct NewRecoveryCode {
    /// Fresh public identifier, not reused across enrollments.
    pub id: RecoveryCodeId,
    /// Verifier and display material.
    pub issued: IssuedCredential<RecoveryCodeHash>,
}

/// Metadata for an unspent and unrevoked recovery code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryCodeMetadata {
    /// Public identifier.
    pub id: RecoveryCodeId,
    /// Non-unique display hint.
    pub display_hint: CredentialHint,
}

/// Prepared continuation for a password sign-in, not a session grant.
pub struct NewPendingPassword {
    /// Fresh public selector, separate from the bearer.
    pub id: PendingPasswordId,
    /// Verifier and display material.
    pub issued: IssuedCredential<PendingPasswordHash>,
}

/// Owner-visible metadata for a pending sign-in, not a login proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingPasswordMetadata {
    /// Public selector.
    pub id: PendingPasswordId,
    /// Non-unique display hint.
    pub display_hint: CredentialHint,
    /// Exclusive deadline from the stored proof.
    pub expires_at: Timestamp,
}

/// An Argon2id PHC record prepared by the account service, never a password.
pub struct PasswordHash(String);

impl PasswordHash {
    /// Wraps an encoded Argon2id record. The password library validates it.
    pub fn from_phc(encoded: String) -> Self {
        Self(encoded)
    }

    /// The record for persistence or verification, not logs or API responses.
    pub fn as_phc(&self) -> &str {
        &self.0
    }
}

/// An encrypted TOTP seed. Encryption and decryption are outside the writer.
pub struct EncryptedTotpSecret(Vec<u8>);

impl EncryptedTotpSecret {
    /// Wraps the keyring's ciphertext, including any envelope metadata.
    pub fn from_ciphertext(ciphertext: Vec<u8>) -> Self {
        Self(ciphertext)
    }

    /// Ciphertext for persistence or decryption, not logs or API responses.
    pub fn as_ciphertext(&self) -> &[u8] {
        &self.0
    }
}

/// Instance-wide role, separate from account status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceRole {
    /// A regular account.
    Member,
    /// An administrator.
    Admin,
}

/// Whether the account can authenticate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    /// Sign-in and existing sessions may be accepted subject to other checks.
    Enabled,
    /// Sign-in and existing sessions are refused.
    Disabled,
}

/// A live instance account snapshot. Does not carry an authorization decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    /// Stable account identifier.
    pub id: UserId,
    /// Normalized username.
    pub username: LoginKey,
    /// Optional normalized email alias.
    pub email: Option<LoginKey>,
    /// Current instance role.
    pub role: InstanceRole,
    /// Current sign-in status.
    pub status: AccountStatus,
    /// Non-reused version of the account's authentication configuration.
    pub auth_version: u64,
}

/// Account data for either first-admin claim or later provisioning.
pub struct NewUser {
    /// Caller-generated account identifier.
    pub id: UserId,
    /// Normalized username.
    pub username: LoginKey,
    /// Optional normalized email alias.
    pub email: Option<LoginKey>,
    /// Prepared password record.
    pub password: PasswordHash,
}

/// A private snapshot for credential verification, not a public user record.
pub struct Login {
    /// Current account snapshot.
    pub user: User,
    /// Password record against which to verify.
    pub password: PasswordHash,
    /// Present if password sign-in requires the enrolled second factor.
    pub totp: Option<EncryptedTotpSecret>,
}

/// TOTP enrollment already confirmed by the account service.
pub struct TotpEnrollment {
    /// Authenticated web session that opened and confirmed the draft.
    pub session: WebSessionId,
    /// Exclusive draft deadline in microseconds from the same process-local
    /// monotonic clock origin as the writer. Never store this value.
    pub monotonic_deadline: u64,
    /// Encrypted seed.
    pub secret: EncryptedTotpSecret,
    /// Verified step used to confirm enrollment, spent on successful enrollment.
    pub confirmed_step: VerifiedTotpStep,
    /// Initial recovery codes, without their bearers.
    pub recovery_codes: Vec<NewRecoveryCode>,
}

impl TotpEnrollment {
    /// The draft and the confirmation step must both still be live.
    pub fn is_timely_at(&self, wall: Timestamp, monotonic_micros: u64) -> bool {
        monotonic_micros < self.monotonic_deadline && self.confirmed_step.is_valid_at(wall)
    }
}

/// A TOTP step verified by the service and its acceptance window under that
/// verifier's policy. The window derives from the step, not a TTL starting at
/// verification. The writer independently checks it against its clock after
/// queueing, as well as the live enrollment and replay marker.
pub struct VerifiedTotpStep {
    /// Authenticator time step, ordered within an enrollment.
    pub step: u64,
    /// Inclusive start of the acceptance window.
    pub valid_from: Timestamp,
    /// Exclusive end of the acceptance window.
    pub expires_at: Timestamp,
}

impl VerifiedTotpStep {
    /// Whether the supplied operation time is within the verified window.
    pub fn is_valid_at(&self, now: Timestamp) -> bool {
        self.valid_from <= now && now < self.expires_at
    }
}

/// Fresh second-factor material for TOTP removal. Not a wire type.
pub enum TotpRemovalProof {
    /// Verified against this enrollment and subject to window and replay checks.
    VerifiedStep(VerifiedTotpStep),
    /// A recovery code digest to check and spend against the live enrollment.
    RecoveryCode(RecoveryCodeHash),
}

/// Trusted input from the sign-in service, not a wire type or a bearer token.
pub struct PasswordProof {
    /// Account whose password was verified.
    pub user: UserId,
    /// Version of the account used during verification.
    pub auth_version: u64,
    /// Verified login's throttle bucket, including the trusted source.
    pub attempt: PasswordAttempt,
    /// Exclusive deadline for this proof.
    pub expires_at: Timestamp,
}

/// Continuation material presented to password completion. The edge supplies
/// the trusted source and derives the digest for the pending-password purpose.
pub struct PendingPasswordPresentation {
    /// Public lookup selector.
    pub id: PendingPasswordId,
    /// Presented continuation digest, not a web session digest.
    pub hash: PendingPasswordHash,
    /// Trusted source address on the current request.
    pub source: IpAddr,
}

/// Private snapshot for preparing the second factor. It cannot grant a
/// session; the writer checks the continuation and the live account again.
pub struct PendingPasswordContext {
    /// Account bound to the continuation.
    pub user: UserId,
    /// Authentication configuration read with the factor material.
    pub auth_version: u64,
    /// Encrypted seed if TOTP is enrolled. Never return it to a client.
    pub totp: Option<EncryptedTotpSecret>,
}

/// Second-factor evidence for one password completion.
pub enum PasswordFactor {
    /// No second factor. Accepted only when none is required.
    PasswordOnly,
    /// TOTP step verified outside the writer against the lookup's seed.
    Totp {
        /// Owner of the seed used to verify the step.
        user: UserId,
        /// Authentication configuration of that seed.
        auth_version: u64,
        /// Verified authenticator step and its acceptance window.
        step: VerifiedTotpStep,
    },
    /// Presented recovery digest, compared against live codes in the writer.
    RecoveryCode(RecoveryCodeHash),
}

impl PasswordFactor {
    /// Audit method for this factor's completion attempt.
    pub fn method(&self) -> crate::SignInMethod {
        match self {
            Self::PasswordOnly => crate::SignInMethod::Password,
            Self::Totp { .. } => crate::SignInMethod::Totp,
            Self::RecoveryCode(_) => crate::SignInMethod::RecoveryCode,
        }
    }
}

/// Prepared proof for the sole password session-grant transaction.
pub struct PasswordCompletion {
    /// Continuation independently checked against storage in the writer.
    pub pending: PendingPasswordPresentation,
    /// Factor to check against the continuation's live account.
    pub factor: PasswordFactor,
}

/// Committed result of checking the password and beginning sign-in. None of
/// these outcomes authenticates the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordStart {
    /// A pending password proof was recorded, not a web session.
    Pending,
    /// Live account or proof checks failed. A denial was recorded.
    Rejected,
    /// The login and source pair was paused. A denial was recorded.
    PasswordPaused {
        /// The first instant a fresh attempt is allowed.
        until: Timestamp,
    },
}

/// WebAuthn credential identifier, assigned by the authenticator.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PasskeyId(Vec<u8>);

impl PasskeyId {
    /// Wraps the ID bytes returned by the WebAuthn verifier.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Index bytes in credential ID order.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// A trimmed, nonempty passkey label with at most 128 UTF-8 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyName(String);

impl PasskeyName {
    /// Rejects empty labels, oversized labels and control characters.
    pub fn new(input: &str) -> Option<Self> {
        let name = input.trim();
        (!name.is_empty() && name.len() <= 128 && !input.chars().any(char::is_control))
            .then(|| Self(name.to_owned()))
    }

    /// Label chosen by the account owner.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Verified WebAuthn credential data, including authenticator state.
///
/// The WebAuthn service owns its encoding. The adapter treats it as a blob.
pub struct PasskeyState(Vec<u8>);

impl PasskeyState {
    /// Wraps the verifier's serialized credential state.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Blob for persistence and verification.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// A stored passkey, read under its owning account.
pub struct Passkey {
    /// Credential identifier.
    pub id: PasskeyId,
    /// Authentication version of the owner in the same read snapshot.
    pub auth_version: u64,
    /// Non-reused version, including across removal and re-registration.
    pub version: u64,
    /// Material handed to the verifier.
    pub state: PasskeyState,
}

/// Owner-visible passkey metadata, without verifier material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyMetadata {
    /// Authenticator credential identifier.
    pub id: PasskeyId,
    /// Label chosen by the account owner.
    pub name: PasskeyName,
    /// Time the credential was registered.
    pub created_at: Timestamp,
    /// Most recent committed use, or `None` until the first grant. A backward
    /// wall-clock step does not make this earlier than creation or a prior use.
    pub last_used_at: Option<Timestamp>,
}

/// Registration verified outside the writer and bound to an enrollment session.
pub struct PasskeyRegistration {
    /// Authenticator credential identifier.
    pub id: PasskeyId,
    /// Label chosen by the account owner.
    pub name: PasskeyName,
    /// Verified credential material.
    pub state: PasskeyState,
    /// Live authenticated web session that opened the ceremony.
    pub session: WebSessionId,
    /// Exclusive challenge deadline in wall time.
    pub expires_at: Timestamp,
    /// Exclusive challenge deadline in microseconds from the writer's
    /// process-local monotonic clock origin.
    pub monotonic_deadline: u64,
}

/// An assertion verified by the sign-in service against a server challenge.
///
/// The service binds the challenge identifier and deadline to the issued
/// challenge before accepting an assertion. Neither comes from an untrusted
/// request field. An assertion can only grant a session through `use_passkey`.
pub struct PasskeyProof {
    /// Account whose passkey verified.
    pub user: UserId,
    /// Account version used during verification.
    pub auth_version: u64,
    /// Credential used during verification.
    pub key: PasskeyId,
    /// Version of that credential used during verification.
    pub key_version: u64,
    /// Stable, instance-unique identifier of the verified challenge.
    pub challenge_id: [u8; 32],
    /// Exclusive challenge deadline.
    pub expires_at: Timestamp,
    /// Exclusive deadline from the writer's process-local monotonic origin.
    pub monotonic_deadline: u64,
    /// Credential state after verification, including any counter update.
    pub updated_state: PasskeyState,
}

/// Prepared grant material. The adapter binds it to the authenticated user.
pub struct NewWebSession {
    /// Public selector portion of the cookie.
    pub id: WebSessionId,
    /// Digest of the separate, secret portion of the cookie.
    pub hash: WebSessionHash,
    /// Non-unique display hint.
    pub display_hint: CredentialHint,
    /// Client metadata captured by the authentication edge.
    pub client: WebSessionClient,
}

/// Display-only client metadata recorded when a web session is granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSessionClient {
    device_description: Arc<str>,
    ip_address: IpAddr,
}

impl WebSessionClient {
    /// Maximum stored UTF-8 size of the device description.
    pub const MAX_DEVICE_BYTES: usize = 256;

    /// Bounds the untrusted device description and removes control characters.
    /// Pass the trusted client IP resolved by the edge, not a header value.
    pub fn new(device_description: &str, ip_address: IpAddr) -> Self {
        let prefix =
            &device_description[..device_description.floor_char_boundary(Self::MAX_DEVICE_BYTES)];
        let description: String = prefix.chars().filter(|ch| !ch.is_control()).collect();
        Self {
            device_description: description.trim().into(),
            ip_address: ip_address.to_canonical(),
        }
    }

    /// Untrusted display text, possibly empty when no description was supplied.
    pub fn device_description(&self) -> &str {
        &self.device_description
    }

    /// Canonical client IP at creation, without a port.
    pub fn ip_address(&self) -> IpAddr {
        self.ip_address
    }

    /// Use the canonical source verified by the pending password grant.
    pub fn with_verified_source(mut self, source: IpAddr) -> Self {
        self.ip_address = source.to_canonical();
        self
    }
}

/// Input to an audited password completion or passkey sign-in. Neither
/// variant is a wire type.
pub enum SignInAttempt<P> {
    /// The service prepared proof material and a proposed grant. The writer
    /// still decides whether the live credentials allow it.
    Prepared {
        /// Verification material tied to the credential snapshot.
        proof: P,
        /// Session granted only if all checks pass.
        session: NewWebSession,
    },
    /// Verification failed in the service, without preparing a session.
    Rejected,
}

/// Committed result of a sign-in. Only `Granted` is an
/// authentication success, even when a denial's audit commit returned `Ok`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInOutcome {
    /// Credentials were accepted and a web session was granted.
    Granted(WebSession),
    /// Credentials were rejected and a denial was recorded.
    Rejected,
    /// The attempt was denied and recorded while its password pair was paused.
    PasswordPaused {
        /// The first instant a fresh password attempt is allowed.
        until: Timestamp,
    },
}

/// Session metadata safe to list without returning credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSession {
    /// Public session identifier.
    pub id: WebSessionId,
    /// Non-unique display hint.
    pub display_hint: CredentialHint,
    /// Time the session was granted.
    pub created_at: Timestamp,
    /// Exclusive expiry, 30 days from creation.
    pub expires_at: Timestamp,
    /// Creation or the most recent persisted observation of successful use.
    /// `None` means the session predates activity recording and has not been seen since.
    pub last_used_at: Option<Timestamp>,
    /// Client at creation. Historical sessions have no recorded client.
    pub client: Option<WebSessionClient>,
}

/// Whether a valid credential may record activity for this request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSessionActivity {
    /// Record a due observation.
    Record,
    /// Check identity without a write, for a request rejected by ingress policy.
    Skip,
}

impl WebSession {
    /// Prepares session metadata for any M0 grant.
    pub fn for_grant(
        id: WebSessionId,
        now: Timestamp,
        display_hint: CredentialHint,
        client: WebSessionClient,
    ) -> Result<Self, DbError> {
        Ok(Self {
            id,
            display_hint,
            created_at: now,
            expires_at: Self::expiry_for_grant(now)?,
            last_used_at: Some(now),
            client: Some(client),
        })
    }

    /// Computes the exclusive grant expiry. Returns [`DbError::InvalidInput`]
    /// if the 30-day expiry cannot be represented.
    pub fn expiry_for_grant(now: Timestamp) -> Result<Timestamp, DbError> {
        now.as_unix_micros()
            .checked_add(30 * 24 * 60 * 60 * 1_000_000)
            .map(Timestamp::from_unix_micros)
            .ok_or(DbError::InvalidInput)
    }

    /// Record a first observation or refresh after five minutes. A backward
    /// clock step cannot backdate activity before creation or the last use.
    pub fn activity_due(
        created_at: Timestamp,
        last_used_at: Option<Timestamp>,
        observed_at: Timestamp,
    ) -> bool {
        observed_at >= created_at
            && last_used_at.is_none_or(|last| {
                last.as_unix_micros()
                    .checked_add(5 * 60 * 1_000_000)
                    .is_some_and(|due| observed_at.as_unix_micros() >= due)
            })
    }
}
