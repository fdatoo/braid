use super::{
    AuthenticationCredential, CeremonyError, InvalidPublicUrl, PasskeyRelyingParty,
    RegistrationCredential, StoredPasskey, TTL_SECONDS, assertion_identity,
};
use crate::{
    credentials::{self, CredentialKind, CredentialSubject, MintedCredential},
    http::{PreparedWebSession, SessionCookies, SessionHeaders},
    identity::totp::EnrollmentSession,
};
use braid_db::{
    AccountStatus, Db, DbError, Mutation, PageLimit, PageRequest, PasskeyId, PasskeyName,
    PasskeyProof, PasskeyRegistration, PasskeyState, Request, SignInAttempt, SignInOutcome,
    WebSession, WebSessionClient,
};
use braid_rt::{Clock, Rng};
use braid_types::{Actor, ErrorCode, Timestamp, UserId, WebSessionId};
use serde_json::Value;
use std::{collections::BTreeMap, error::Error, fmt, io, sync::Mutex};
use subtle::ConstantTimeEq;

const TTL_MICROS: u64 = TTL_SECONDS * 1_000_000;
const CAPACITY: usize = 1024;

/// One service per instance process. A restart or replacement after a public
/// URL change discards pending ceremonies, not registered passkeys.
pub struct PasskeyService {
    rp: PasskeyRelyingParty,
    cookies: SessionCookies,
    registrations: Mutex<BTreeMap<WebSessionId, RegistrationDraft>>,
    authentications: Mutex<BTreeMap<[u8; 16], AuthenticationDraft>>,
}

/// A pending sign-in. Only the options are returned to JavaScript.
pub struct AuthenticationStarted {
    /// WebAuthn options for `navigator.credentials.get()`.
    pub options: Value,
    /// Exclusive expiry for setting the browser-binding cookie.
    pub expires_at: Timestamp,
    browser_binding: MintedCredential,
}

impl AuthenticationStarted {
    /// The edge must deliver this value in a Secure, HttpOnly, same-site
    /// cookie, not in the options JSON. Pass it back only from that cookie.
    pub fn browser_binding(&self) -> &str {
        self.browser_binding.bearer()
    }
}

/// A committed passkey-only sign-in and its sealed browser credential.
pub struct PasskeySession {
    session: WebSession,
    prepared: PreparedWebSession,
}

impl PasskeySession {
    /// Selector, client metadata and lifetime committed by the writer.
    pub fn session(&self) -> &WebSession {
        &self.session
    }

    /// Issues the shared cookie and CSRF headers using the response time.
    pub fn issue(self, now: Timestamp) -> Result<SessionHeaders, ErrorCode> {
        self.prepared.issue(&self.session, now)
    }
}

/// An unavailable ceremony service, distinct from a rejected credential.
#[derive(Debug)]
pub enum PasskeyError {
    /// The storage operation failed, possibly with an unknown commit outcome.
    Database(DbError),
    /// Entropy for a challenge or browser binding was unavailable.
    Entropy(io::Error),
    /// The runtime clock cannot represent the challenge deadline.
    Clock,
    /// The shared cookie service could not prepare a session proposal.
    SessionPreparation(io::Error),
    /// Pending ceremony state is unavailable.
    DraftStore,
    /// All slots in the relevant draft store are live. Retry later.
    Capacity,
    /// Trusted persisted or library state could not be decoded or encoded.
    CredentialState,
}

impl fmt::Display for PasskeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Database(_) => "passkey database operation failed",
            Self::Entropy(_) => "passkey entropy unavailable",
            Self::Clock => "passkey deadline out of range",
            Self::SessionPreparation(_) => "could not prepare passkey session",
            Self::DraftStore => "passkey draft store unavailable",
            Self::Capacity => "passkey draft store full",
            Self::CredentialState => "passkey verifier state unavailable",
        })
    }
}

impl Error for PasskeyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(source) => Some(source),
            Self::Entropy(source) | Self::SessionPreparation(source) => Some(source),
            _ => None,
        }
    }
}

impl From<DbError> for PasskeyError {
    fn from(source: DbError) -> Self {
        Self::Database(source)
    }
}

#[derive(Clone, Copy)]
struct Deadline {
    wall: Timestamp,
    monotonic: u64,
}

impl Deadline {
    fn new(clock: &impl Clock) -> Result<Self, PasskeyError> {
        Ok(Self {
            wall: deadline(clock.now(), TTL_MICROS.cast_signed())?,
            monotonic: clock
                .monotonic_micros()
                .checked_add(TTL_MICROS)
                .ok_or(PasskeyError::Clock)?,
        })
    }

    fn is_live(self, wall: Timestamp, monotonic: u64) -> bool {
        wall < self.wall && monotonic < self.monotonic
    }
}

struct Challenge {
    issued: MintedCredential,
    deadline: Deadline,
}

impl Challenge {
    fn mint(
        kind: CredentialKind,
        subject: CredentialSubject,
        runtime: &(impl Clock + Rng),
    ) -> Result<Self, PasskeyError> {
        let deadline = Deadline::new(runtime)?;
        Ok(Self {
            issued: mint(kind, subject, deadline.wall, runtime)?,
            deadline,
        })
    }

    fn bytes(&self) -> &[u8] {
        self.issued.bearer().as_bytes()
    }

    fn id(&self) -> [u8; 32] {
        *self.issued.stored().digest().as_bytes()
    }
}

struct RegistrationDraft {
    owner: UserId,
    auth_version: u64,
    challenge: Challenge,
}

struct AuthenticationDraft {
    binding: [u8; 32],
    challenge: Challenge,
}

impl PasskeyService {
    /// Uses the trusted deployment public URL, not a caller's request origin.
    /// Use the same browser cookie policy as the session verifier.
    pub fn from_public_url(
        public_url: &str,
        cookies: SessionCookies,
    ) -> Result<Self, InvalidPublicUrl> {
        Ok(Self {
            rp: PasskeyRelyingParty::from_public_url(public_url)?,
            cookies,
            registrations: Mutex::default(),
            authentications: Mutex::default(),
        })
    }

    /// Prepares registration for an authenticated self-service enrollment
    /// session. A new draft replaces this session's prior draft, if any.
    /// `None` means the account cannot enroll. Share the runtime's monotonic
    /// clock origin with the writer and all other calls to this service.
    pub async fn begin_registration(
        &self,
        db: &impl Db,
        session: EnrollmentSession<'_>,
        runtime: &(impl Clock + Rng),
    ) -> Result<Option<Value>, PasskeyError> {
        let user = session.account;
        if user.status != AccountStatus::Enabled {
            return Ok(None);
        }
        let existing = db
            .list_passkeys(
                user.id,
                PageRequest {
                    after: None,
                    limit: PageLimit::new(PageLimit::MAX).expect("valid page size"),
                },
            )
            .await?;
        // The exclusion list is a client convenience. The writer enforces
        // uniqueness across all pages and across accounts.
        let existing: Vec<_> = existing.items.into_iter().map(|key| key.id).collect();
        let challenge = Challenge::mint(
            CredentialKind::PasskeyRegistration,
            CredentialSubject::Account(user.id),
            runtime,
        )?;
        let options = self.rp.registration_options(
            challenge.bytes(),
            user.id,
            user.username.as_str(),
            &existing,
        );
        let mut drafts = self
            .registrations
            .lock()
            .map_err(|_| PasskeyError::DraftStore)?;
        let (now, monotonic) = (runtime.now(), runtime.monotonic_micros());
        drafts.retain(|_, draft| draft.challenge.deadline.is_live(now, monotonic));
        if drafts.len() == CAPACITY && !drafts.contains_key(&session.id) {
            return Err(PasskeyError::Capacity);
        }
        drafts.insert(
            session.id,
            RegistrationDraft {
                owner: user.id,
                auth_version: user.auth_version,
                challenge,
            },
        );
        Ok(Some(options))
    }

    /// Registers the credential verified from this same live enrollment
    /// session, if its draft and account version still match. Any attempt
    /// that takes a draft must start a new ceremony to try again.
    pub async fn finish_registration(
        &self,
        db: &impl Db,
        session: EnrollmentSession<'_>,
        request: Request,
        name: PasskeyName,
        response: &RegistrationCredential,
        clock: &impl Clock,
    ) -> Result<bool, PasskeyError> {
        let user = session.account;
        let draft = {
            let mut drafts = self
                .registrations
                .lock()
                .map_err(|_| PasskeyError::DraftStore)?;
            if user.status != AccountStatus::Enabled
                || !drafts.get(&session.id).is_some_and(|draft| {
                    draft.owner == user.id && draft.auth_version == user.auth_version
                })
            {
                return Ok(false);
            }
            drafts.remove(&session.id).expect("matched draft")
        };
        let deadline = draft.challenge.deadline;
        if !deadline.is_live(clock.now(), clock.monotonic_micros()) {
            return Ok(false);
        }
        let key = match self.rp.verify_registration(
            draft.challenge.bytes(),
            user.id,
            user.username.as_str(),
            response,
        ) {
            Ok(key) => key,
            Err(CeremonyError::InvalidState) => return Err(PasskeyError::CredentialState),
            Err(_) => return Ok(false),
        };
        let state = encode_key(&key)?;
        let mutation = Mutation {
            request,
            actor: Actor::User { user: user.id },
        };
        match db
            .register_passkey(
                mutation,
                user.id,
                user.auth_version,
                PasskeyRegistration {
                    id: PasskeyId::from_bytes(key.credential_id),
                    name,
                    state,
                    session: session.id,
                    expires_at: deadline.wall,
                    monotonic_deadline: deadline.monotonic,
                },
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(DbError::AuthenticationRejected | DbError::Conflict | DbError::NotFound) => {
                Ok(false)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Issues discoverable sign-in options without looking up an account.
    /// Start only after the edge applies unauthenticated request limits.
    pub fn begin_authentication(
        &self,
        runtime: &(impl Clock + Rng),
    ) -> Result<AuthenticationStarted, PasskeyError> {
        let subject = CredentialSubject::Instance;
        let challenge = Challenge::mint(CredentialKind::PasskeyAuthentication, subject, runtime)?;
        let expires_at = challenge.deadline.wall;
        let browser_binding = mint(CredentialKind::PasskeyBrowser, subject, expires_at, runtime)?;
        let digest = *browser_binding.stored().digest().as_bytes();
        let options = self.rp.authentication_options(challenge.bytes());
        let mut drafts = self
            .authentications
            .lock()
            .map_err(|_| PasskeyError::DraftStore)?;
        let (now, monotonic) = (runtime.now(), runtime.monotonic_micros());
        drafts.retain(|_, draft| draft.challenge.deadline.is_live(now, monotonic));
        let selector = binding_selector(&digest);
        if drafts.len() == CAPACITY || drafts.contains_key(&selector) {
            return Err(PasskeyError::Capacity);
        }
        drafts.insert(
            selector,
            AuthenticationDraft {
                binding: digest,
                challenge,
            },
        );
        Ok(AuthenticationStarted {
            options,
            expires_at,
            browser_binding,
        })
    }

    /// Verifies the assertion against the credential under its asserted user
    /// handle. The database alone consumes the challenge and grants a session,
    /// in the same transaction. A denial never returns a cookie and does not
    /// distinguish account absence, disablement, expiry, replay or counter
    /// regression to the caller. Supply client metadata from trusted ingress.
    pub async fn finish_authentication(
        &self,
        db: &impl Db,
        request: Request,
        browser_binding: &str,
        response: &AuthenticationCredential,
        client: WebSessionClient,
        runtime: &(impl Clock + Rng),
    ) -> Result<Option<PasskeySession>, PasskeyError> {
        let result = self
            .prepare_assertion(db, browser_binding, response, runtime)
            .await?;
        let (attempt, prepared) = match result {
            Assertion::Verified(proof) => {
                let prepared = self
                    .cookies
                    .prepare(proof.user, client, runtime)
                    .map_err(PasskeyError::SessionPreparation)?;
                let session = prepared.grant();
                (SignInAttempt::Prepared { proof, session }, Some(prepared))
            }
            Assertion::Rejected => (SignInAttempt::Rejected, None),
            Assertion::CounterRegression => {
                db.record_passkey_counter_regression(request).await?;
                return Ok(None);
            }
        };
        match db.use_passkey(request, attempt).await?.value {
            SignInOutcome::Granted(session) => {
                let prepared = prepared.ok_or(PasskeyError::CredentialState)?;
                if let Some(digest) = CredentialKind::PasskeyBrowser.digest(browser_binding)
                    && let Ok(mut drafts) = self.authentications.lock()
                {
                    // The result is already committed. This cleanup is only
                    // to make a slot available before its deadline.
                    drafts.remove(&binding_selector(digest.as_bytes()));
                }
                Ok(Some(PasskeySession { session, prepared }))
            }
            SignInOutcome::Rejected => Ok(None),
            SignInOutcome::PasswordPaused { .. } => Err(PasskeyError::CredentialState),
        }
    }

    async fn prepare_assertion(
        &self,
        db: &impl Db,
        browser_binding: &str,
        response: &AuthenticationCredential,
        clock: &impl Clock,
    ) -> Result<Assertion, PasskeyError> {
        let Some(digest) = CredentialKind::PasskeyBrowser.digest(browser_binding) else {
            return Ok(Assertion::Rejected);
        };
        let digest = digest.as_bytes();
        let (deadline, bytes, challenge_id) = {
            let drafts = self
                .authentications
                .lock()
                .map_err(|_| PasskeyError::DraftStore)?;
            let Some(draft) = drafts.get(&binding_selector(digest)) else {
                return Ok(Assertion::Rejected);
            };
            if !bool::from(draft.binding.ct_eq(digest))
                || !draft
                    .challenge
                    .deadline
                    .is_live(clock.now(), clock.monotonic_micros())
            {
                return Ok(Assertion::Rejected);
            }
            // Do not consume the challenge here, even on a verified assertion.
            // Concurrent callers may prepare, but only the writer can spend.
            (
                draft.challenge.deadline,
                draft.challenge.bytes().to_vec(),
                draft.challenge.id(),
            )
        };
        let Ok((user, key)) = assertion_identity(response) else {
            return Ok(Assertion::Rejected);
        };
        let Some(snapshot) = db.get_passkey(user, &key).await? else {
            return Ok(Assertion::Rejected);
        };
        let stored = decode_key(&snapshot.state)?;
        if stored.credential_id != key.as_bytes() {
            return Err(PasskeyError::CredentialState);
        }
        let updated = match self
            .rp
            .verify_authentication(&bytes, user, response, &stored)
        {
            Ok(updated) => updated,
            Err(CeremonyError::Rejected) => return Ok(Assertion::Rejected),
            Err(CeremonyError::CounterRegression) => return Ok(Assertion::CounterRegression),
            Err(CeremonyError::InvalidState) => return Err(PasskeyError::CredentialState),
        };
        Ok(Assertion::Verified(PasskeyProof {
            user,
            auth_version: snapshot.auth_version,
            key,
            key_version: snapshot.version,
            challenge_id,
            expires_at: deadline.wall,
            monotonic_deadline: deadline.monotonic,
            updated_state: encode_key(&updated)?,
        }))
    }
}

enum Assertion {
    Verified(PasskeyProof),
    Rejected,
    CounterRegression,
}

fn binding_selector(digest: &[u8; 32]) -> [u8; 16] {
    let mut selector = [0; 16];
    selector.copy_from_slice(&digest[..16]);
    selector
}

const KEY_FORMAT: u8 = 1;

fn encode_key(key: &StoredPasskey) -> Result<PasskeyState, PasskeyError> {
    // Tag the verifier representation before persisting, independently of
    // Passki's version. Unknown versions must not authenticate.
    let mut bytes = vec![KEY_FORMAT];
    serde_json::to_writer(&mut bytes, key).map_err(|_| PasskeyError::CredentialState)?;
    Ok(PasskeyState::from_bytes(bytes))
}

fn decode_key(state: &PasskeyState) -> Result<StoredPasskey, PasskeyError> {
    let Some((&KEY_FORMAT, bytes)) = state.as_bytes().split_first() else {
        return Err(PasskeyError::CredentialState);
    };
    serde_json::from_slice(bytes).map_err(|_| PasskeyError::CredentialState)
}

fn deadline(now: Timestamp, micros: i64) -> Result<Timestamp, PasskeyError> {
    now.as_unix_micros()
        .checked_add(micros)
        .map(Timestamp::from_unix_micros)
        .ok_or(PasskeyError::Clock)
}

fn mint(
    kind: CredentialKind,
    subject: CredentialSubject,
    expires_at: Timestamp,
    rng: &impl Rng,
) -> Result<MintedCredential, PasskeyError> {
    credentials::mint(kind, subject, Some(expires_at), rng).map_err(PasskeyError::Entropy)
}
