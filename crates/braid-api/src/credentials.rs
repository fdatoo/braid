//! M0 bearer credentials. A token is shown at issuance, never read back from
//! storage. The owning domain persists the verifier and metadata in the same
//! transaction as the grant, and publishes the bearer only after commit.

use braid_db::{
    Db, DbError, InviteSelector, PendingPasswordHash, PendingPasswordPresentation, User,
    WebSessionHash,
};
use braid_rt::Rng;
use braid_types::{PendingPasswordId, Timestamp, UserId, WebSessionId};
use sha2::{Digest, Sha256};
use std::{io, net::IpAddr};
use subtle::ConstantTimeEq;

const SECRET_BYTES: usize = 32;
const DISPLAY_BYTES: usize = 4;

macro_rules! credential_kinds {
    ($($(#[$doc:meta])* $kind:ident => $prefix:literal),+ $(,)?) => {
        /// Bearer credential purposes supported in M0.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum CredentialKind {
            $($(#[$doc])* $kind,)+
        }

        impl CredentialKind {
            /// All purposes, generated from the same list as the enum.
            pub const ALL: &'static [Self] = &[$(Self::$kind,)+];

            /// Public, stable token tag. It is also part of the digest domain.
            pub const fn wire_prefix(self) -> &'static str {
                match self {
                    $(Self::$kind => $prefix,)+
                }
            }
        }
    };
}

credential_kinds! {
    /// Authenticated browser session.
    WebSession => "brd_web_",
    /// First-admin claim on an unclaimed instance.
    SetupToken => "brd_setup_",
    /// Single-use member invitation.
    Invite => "brd_invite_",
    /// Single-use backup second factor.
    RecoveryCode => "brd_recovery_",
    /// Continuation of a password sign-in. Never authenticates a request.
    PendingPassword => "brd_pending_",
    /// Device trust for a subsequent sign-in. Not a session.
    TrustedDevice => "brd_device_",
    /// WebAuthn registration challenge, scoped to the registering account.
    PasskeyRegistration => "brd_pkreg_",
    /// WebAuthn assertion challenge, issued before the user is known.
    PasskeyAuthentication => "brd_pkauth_",
    /// Browser binding for a pending WebAuthn sign-in. Never a session.
    PasskeyBrowser => "brd_pkbrowser_",
}

/// Subject fixed by the authoritative row at issuance, never asserted by the
/// bearer. Invite ownership is separate from the invitation being redeemed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialSubject {
    /// The instance, before there is an account to own its setup token.
    Instance,
    /// The one invite that this token can redeem.
    Invite(InviteSelector),
    /// The account to which this credential applies.
    Account(UserId),
}

impl CredentialKind {
    fn allows(self, subject: CredentialSubject, expires_at: Option<Timestamp>) -> bool {
        match self {
            Self::SetupToken => matches!(subject, CredentialSubject::Instance),
            Self::Invite => matches!(subject, CredentialSubject::Invite(_)) && expires_at.is_some(),
            Self::RecoveryCode => matches!(subject, CredentialSubject::Account(_)),
            Self::WebSession
            | Self::PendingPassword
            | Self::TrustedDevice
            | Self::PasskeyRegistration => {
                matches!(subject, CredentialSubject::Account(_)) && expires_at.is_some()
            }
            Self::PasskeyAuthentication | Self::PasskeyBrowser => {
                matches!(subject, CredentialSubject::Instance) && expires_at.is_some()
            }
        }
    }

    /// Derives a digest for the purpose required by the receiving operation.
    /// Returns `None` for another purpose tag or noncanonical token text.
    /// This does not authenticate anything. Submit the result to the live
    /// verifier or the atomic Db operation for this purpose.
    pub fn digest(self, bearer: &str) -> Option<CredentialDigest> {
        let encoded = bearer.strip_prefix(self.wire_prefix())?;
        if encoded.len() != SECRET_BYTES * 2
            || !encoded
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        let mut secret = [0; SECRET_BYTES];
        hex::decode_to_slice(encoded, &mut secret).ok()?;
        Some(self.hash(&secret))
    }

    fn hash(self, secret: &[u8; SECRET_BYTES]) -> CredentialDigest {
        let bytes = Sha256::new()
            .chain_update(b"braid:credential:v1\0")
            .chain_update(self.wire_prefix())
            .chain_update([0])
            .chain_update(secret)
            .finalize()
            .into();
        CredentialDigest(bytes)
    }
}

/// Hash-only verifier material. Not an authentication result or a bearer.
pub struct CredentialDigest([u8; 32]);

impl CredentialDigest {
    /// Digest bytes for the purpose-specific Db type or trusted persistence.
    /// Do not include them in logs or public responses.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// Metadata safe to list after authorization through the credential's owner.
/// The owning domain supplies a row identifier, not the display prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialMetadata {
    /// Purpose fixed at issuance.
    pub kind: CredentialKind,
    /// Subject fixed at issuance.
    pub subject: CredentialSubject,
    /// Exclusive expiry. Only setup tokens and recovery codes may omit it.
    pub expires_at: Option<Timestamp>,
    /// Revoked or spent. Neither may be accepted.
    pub revoked: bool,
    /// The first four secret bytes, for display only. Not a selector.
    pub display_hint: [u8; DISPLAY_BYTES],
}

impl CredentialMetadata {
    /// Short, non-unique credential label. Never use it to look up a row.
    pub fn display_prefix(self) -> String {
        format!(
            "{}{}",
            self.kind.wire_prefix(),
            hex::encode(self.display_hint)
        )
    }
}

/// Internal snapshot of a persisted credential, without its bearer.
pub struct StoredCredential {
    metadata: CredentialMetadata,
    digest: CredentialDigest,
}

impl StoredCredential {
    /// Reconstitutes a trusted storage row. Rejects impossible combinations
    /// of purpose, subject and expiry.
    pub fn from_storage(metadata: CredentialMetadata, digest: [u8; 32]) -> Option<Self> {
        metadata
            .kind
            .allows(metadata.subject, metadata.expires_at)
            .then_some(Self {
                metadata,
                digest: CredentialDigest(digest),
            })
    }

    /// Projection for an authorized credential list, without the digest.
    pub fn metadata(&self) -> CredentialMetadata {
        self.metadata
    }

    /// Verifier material for persistence, not for listing.
    pub fn digest(&self) -> &CredentialDigest {
        &self.digest
    }

    /// Checks a fresh row for the operation's expected purpose. Only after
    /// its digest matches in constant time and it is live does this call the
    /// required live authorization check with the stored subject. Missing
    /// authority returns `None`; a failed check propagates its error.
    ///
    /// Load a fresh row and recheck on every use. Never cache the result as a
    /// grant. For a consuming or state-changing operation the writer must
    /// still check mutable preconditions and spend single-use rows at commit.
    pub async fn verify<E, F: Future<Output = Result<bool, E>>>(
        &self,
        expected: CredentialKind,
        bearer: &str,
        now: Timestamp,
        recheck: impl FnOnce(CredentialSubject) -> F,
    ) -> Result<Option<CredentialSubject>, E> {
        let metadata = self.metadata;
        if expected != metadata.kind {
            return Ok(None);
        }
        let Some(presented) = expected.digest(bearer) else {
            return Ok(None);
        };
        if !bool::from(self.digest.0.ct_eq(&presented.0))
            || metadata.expires_at.is_some_and(|expiry| now >= expiry)
            || metadata.revoked
        {
            return Ok(None);
        }
        Ok(recheck(metadata.subject).await?.then_some(metadata.subject))
    }
}

/// A bearer and the separate verifier material to persist. This type has no
/// formatting or serialization implementation.
pub struct MintedCredential {
    bearer: String,
    stored: StoredCredential,
}

impl MintedCredential {
    /// Secret issuance value. Hand it to its recipient only after commit.
    pub fn bearer(&self) -> &str {
        &self.bearer
    }

    /// Material to persist atomically with the owner and the grant.
    pub fn stored(&self) -> &StoredCredential {
        &self.stored
    }
}

/// Mints a bearer from 256 injected random bits. A wrong subject or missing
/// required deadline returns `InvalidInput`; entropy failure returns no token.
/// The owning domain selects expiry and rechecks it against its writer clock.
pub fn mint(
    kind: CredentialKind,
    subject: CredentialSubject,
    expires_at: Option<Timestamp>,
    rng: &(impl Rng + ?Sized),
) -> io::Result<MintedCredential> {
    if !kind.allows(subject, expires_at) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid credential subject or deadline",
        ));
    }
    let mut secret = [0; SECRET_BYTES];
    rng.fill_bytes(&mut secret)?;
    let mut display_hint = [0; DISPLAY_BYTES];
    display_hint.copy_from_slice(&secret[..DISPLAY_BYTES]);
    Ok(MintedCredential {
        bearer: format!("{}{}", kind.wire_prefix(), hex::encode(secret)),
        stored: StoredCredential {
            metadata: CredentialMetadata {
                kind,
                subject,
                expires_at,
                revoked: false,
                display_hint,
            },
            digest: kind.hash(&secret),
        },
    })
}

/// Prepares a continuation presentation from its selector and purpose-tagged
/// bearer. The caller supplies the current trusted request source, never a
/// value from the request body. This does not verify the continuation.
pub fn present_pending_password(
    id: PendingPasswordId,
    bearer: &str,
    source: IpAddr,
) -> Option<PendingPasswordPresentation> {
    let digest = CredentialKind::PendingPassword.digest(bearer)?;
    Some(PendingPasswordPresentation {
        id,
        hash: PendingPasswordHash::from_bytes(*digest.as_bytes()),
        source,
    })
}

/// Authenticates the selector and secret parts of a web cookie against Db on
/// every request. The adapter compares the digest and checks session liveness
/// and current account status and role in one snapshot. Authentication does
/// not replace the route's authorization check.
pub async fn authenticate_web_session(
    db: &impl Db,
    id: WebSessionId,
    bearer: &str,
) -> Result<Option<User>, DbError> {
    authenticate_web_session_with_activity(db, id, bearer, braid_db::WebSessionActivity::Record)
        .await
}

pub(crate) async fn authenticate_web_session_with_activity(
    db: &impl Db,
    id: WebSessionId,
    bearer: &str,
    activity: braid_db::WebSessionActivity,
) -> Result<Option<User>, DbError> {
    let Some(digest) = CredentialKind::WebSession.digest(bearer) else {
        return Ok(None);
    };
    db.lookup_web_session_with_activity(
        id,
        &WebSessionHash::from_bytes(*digest.as_bytes()),
        activity,
    )
    .await
}

#[cfg(test)]
mod tests;
