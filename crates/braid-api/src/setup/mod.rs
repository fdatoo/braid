//! First-run administrator claim. The next setup step runs in authenticated
//! admin settings, not through the first-run gate.

pub(crate) mod routes;
mod wire;

use crate::{
    credentials::{self, CredentialKind, CredentialSubject, MintedCredential},
    http::{PreparedWebSession, SessionCookies, SessionHeaders},
    identity::{PASSWORD_SALT_BYTES, Password, hash_with_salt},
};
use braid_db::{
    Db, DbError, IssuedCredential, NewUser, PasswordHash, Request, SetupTokenHash, WebSession,
    WebSessionClient,
};
use braid_rt::{Clock, Rng};
use braid_types::{ErrorCode, InvalidId, Timestamp, UserId};
use http::{Uri, uri::PathAndQuery};
use std::{
    error::Error,
    fmt, io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub use wire::{InvalidSetupBody, SetupClaimBody, SetupToken, SetupTokenBody};

/// One claim token and the URL where the operator can enter it. This value
/// has no formatting or serialization implementation.
pub struct SetupInstructions {
    url: Uri,
    credential: MintedCredential,
}

impl SetupInstructions {
    /// Setup page on the trusted startup origin. Never contains the token.
    pub fn url(&self) -> &Uri {
        &self.url
    }

    /// Secret for the operator-only output channel, never application logs.
    pub fn token(&self) -> &str {
        self.credential.bearer()
    }
}

/// Rotates the token on an unclaimed startup. The origin comes from trusted
/// server wiring, not an HTTP request. Only a committed rotation yields
/// operator instructions. A claimed instance does not mint or publish a token.
pub async fn rotate_on_startup(
    db: &impl Db,
    request: Request,
    origin: Uri,
    rng: &impl Rng,
) -> Result<Option<SetupInstructions>, SetupError> {
    if db.is_claimed().await? {
        return Ok(None);
    }
    let url = setup_url(origin)?;
    let credential = credentials::mint(
        CredentialKind::SetupToken,
        CredentialSubject::Instance,
        None,
        rng,
    )
    .map_err(SetupError::Entropy)?;
    let stored = credential.stored();
    let issued = IssuedCredential {
        hash: SetupTokenHash::from_bytes(*stored.digest().as_bytes()),
        display_hint: stored.metadata().display_hint,
    };
    match db.rotate_setup_token(request, issued).await {
        Ok(_) => Ok(Some(SetupInstructions { url, credential })),
        Err(DbError::Conflict) => Ok(None), // An admin claimed the instance during startup.
        Err(error) => Err(error.into()),
    }
}

fn setup_url(origin: Uri) -> Result<Uri, SetupError> {
    if !matches!(origin.scheme_str(), Some("http" | "https"))
        || !origin.authority().is_some_and(|authority| {
            !authority.host().is_empty() && !authority.as_str().contains('@')
        })
        || origin.path() != "/"
        || origin.query().is_some()
    {
        return Err(SetupError::InvalidOrigin);
    }
    let mut parts = origin.into_parts();
    parts.path_and_query = Some(PathAndQuery::from_static("/setup"));
    Uri::from_parts(parts).map_err(|_| SetupError::InvalidOrigin)
}

/// Phase gate for every setup endpoint. Check it before decoding request
/// input at the transport so closed routes consistently return NotFound.
/// This check alone does not authorize reading or claiming setup.
pub async fn require_open(db: &impl Db) -> Result<(), SetupError> {
    if db.is_claimed().await? {
        return Err(SetupError::NotFound);
    }
    Ok(())
}

/// Checks the current token on an unclaimed instance. A route loader can
/// use success as the `FreshWithToken` fact for its authorization action.
/// The Db writer independently rechecks the token at claim time.
pub async fn verify_setup_token(db: &impl Db, token: &SetupToken) -> Result<(), SetupError> {
    db.check_setup_token(&token.0)
        .await
        .map_err(|error| match error {
            DbError::NotFound => SetupError::NotFound,
            DbError::AuthenticationRejected => SetupError::TokenRejected,
            other => other.into(),
        })
}

/// Blocking password preparation boundary. The live adapter moves the job
/// onto its password worker, then calls [`SetupPasswordHashJob::run`].
pub trait SetupPasswordHasher: Send + Sync {
    /// Runs or schedules the owned job without blocking an HTTP worker.
    fn hash(
        &self,
        job: SetupPasswordHashJob,
    ) -> impl Future<Output = io::Result<PasswordHash>> + Send;
}

/// An owned Argon2id job that keeps the setup hash slot while queued or running,
/// even if the request awaiting it goes away.
pub struct SetupPasswordHashJob {
    password: Password,
    salt: [u8; PASSWORD_SALT_BYTES],
    _lease: HashLease,
}

impl SetupPasswordHashJob {
    /// Performs blocking password hashing. Run only on the blocking worker.
    pub fn run(self) -> io::Result<PasswordHash> {
        hash_with_salt(&self.password, &self.salt)
    }
}

struct HashLease(Arc<AtomicBool>);

impl HashLease {
    fn take(busy: &Arc<AtomicBool>) -> Option<Self> {
        (!busy.swap(true, Ordering::Relaxed)).then(|| Self(Arc::clone(busy)))
    }
}

impl Drop for HashLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// First-admin service with one admitted hash per instance process. Share
/// one service across setup requests.
#[derive(Default)]
pub struct FirstRunSetup {
    hashing: Arc<AtomicBool>,
    cookies: SessionCookies,
}

impl FirstRunSetup {
    /// Uses the instance's browser cookie policy. The default requires HTTPS.
    pub fn new(cookies: SessionCookies) -> Self {
        Self {
            cookies,
            ..Self::default()
        }
    }

    /// Handles an already-authorized `SetupComplete` action. Hashing starts
    /// only after a live token check. The writer rejects rotations or other
    /// claims that won the race. Supply client metadata from trusted ingress.
    /// Only a successful claim can be used to issue session headers.
    pub async fn claim(
        &self,
        db: &impl Db,
        runtime: &(impl Clock + Rng),
        hasher: &impl SetupPasswordHasher,
        request: Request,
        client: WebSessionClient,
        body: SetupClaimBody,
    ) -> Result<FirstAdminGrant, SetupError> {
        let SetupClaimBody {
            token,
            username,
            email,
            password,
        } = body;
        verify_setup_token(db, &token).await?;
        let lease = HashLease::take(&self.hashing).ok_or(SetupError::Busy)?;
        let mut salt = [0; PASSWORD_SALT_BYTES];
        runtime.fill_bytes(&mut salt).map_err(SetupError::Entropy)?;
        let password = hasher
            .hash(SetupPasswordHashJob {
                password,
                salt,
                _lease: lease,
            })
            .await
            .map_err(SetupError::PasswordWorker)?;

        let now = runtime.now();
        let mut entropy = [0; 10];
        runtime
            .fill_bytes(&mut entropy)
            .map_err(SetupError::Entropy)?;
        let user = UserId::from_timestamp(now, entropy).map_err(SetupError::Identifier)?;
        let prepared = self
            .cookies
            .prepare(user, client, runtime)
            .map_err(SetupError::SessionPreparation)?;
        let account = NewUser {
            id: user,
            username,
            email,
            password,
        };
        match db
            .create_first_admin(request, token.0, account, prepared.grant())
            .await
        {
            Ok(committed) => Ok(FirstAdminGrant {
                session: committed.value,
                prepared,
            }),
            Err(DbError::AuthenticationRejected) => {
                // The first claim is irreversible; distinguish a stale token
                // on a still-open instance from a now-closed setup route.
                require_open(db).await?;
                Err(SetupError::TokenRejected)
            }
            Err(error) => Err(error.into()),
        }
    }
}

/// A committed first-admin session and its sealed browser credential.
pub struct FirstAdminGrant {
    session: WebSession,
    prepared: PreparedWebSession,
}

impl FirstAdminGrant {
    /// Selector and lifetime committed by the Db writer.
    pub fn session(&self) -> &WebSession {
        &self.session
    }

    /// Issues opaque headers for the matching committed session. Pass the
    /// response time, not the time when the hash or claim was prepared.
    pub fn issue(self, now: Timestamp) -> Result<SessionHeaders, ErrorCode> {
        self.prepared.issue(&self.session, now)
    }
}

/// Setup refusal or infrastructure failure. Errors never include the token,
/// password, session bearer or submitted origin.
#[derive(Debug)]
pub enum SetupError {
    /// Setup routes are closed because an account exists.
    NotFound,
    /// No current setup token matched on an unclaimed instance.
    TokenRejected,
    /// Another claim already holds the blocking hash slot.
    Busy,
    /// Startup did not supply an absolute HTTP(S) origin.
    InvalidOrigin,
    /// Storage failed, possibly with unknown commit status.
    Database(DbError),
    /// The runtime could not supply random bytes.
    Entropy(io::Error),
    /// The blocking worker failed or could not accept its job.
    PasswordWorker(io::Error),
    /// The wall time cannot be encoded in a UUIDv7.
    Identifier(InvalidId),
    /// Cookie preparation failed before the claim was submitted.
    SessionPreparation(io::Error),
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "setup not found",
            Self::TokenRejected => "setup token not accepted",
            Self::Busy => "setup password worker is busy",
            Self::InvalidOrigin => "expected an absolute HTTP or HTTPS setup origin",
            Self::Database(_) => "setup database operation failed",
            Self::Entropy(_) => "setup entropy unavailable",
            Self::PasswordWorker(_) => "setup password worker failed",
            Self::Identifier(_) => "setup identifier time out of range",
            Self::SessionPreparation(_) => "setup session could not be prepared",
        })
    }
}

impl Error for SetupError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(source) => Some(source),
            Self::Entropy(source)
            | Self::PasswordWorker(source)
            | Self::SessionPreparation(source) => Some(source),
            Self::Identifier(source) => Some(source),
            Self::NotFound | Self::TokenRejected | Self::Busy | Self::InvalidOrigin => None,
        }
    }
}

impl From<DbError> for SetupError {
    fn from(error: DbError) -> Self {
        Self::Database(error)
    }
}

#[cfg(test)]
mod tests;
