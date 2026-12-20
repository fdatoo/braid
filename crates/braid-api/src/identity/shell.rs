use super::{
    Password, PasswordSignInBody, PresentedCredential, Protocol, SecondFactor, VerifiedMethod,
    VerifiedSignIn, hash::verify_password, limits::PrehashLimits, password_entry, verified_sign_in,
};
use crate::credentials::{self, CredentialKind, CredentialSubject, MintedCredential};
use braid_db::{
    Db, DbError, IssuedCredential, NewPendingPassword, PasswordAttempt, PasswordHash,
    PasswordProof, PasswordStart, PasswordStatus, PendingPasswordHash, Request,
};
use braid_rt::{JoinError, Runtime, oneshot};
use braid_types::{PendingPasswordId, Timestamp};
use futures_util::{FutureExt, future::Shared};
use std::{
    error::Error,
    fmt, io,
    net::IpAddr,
    sync::{Arc, Mutex},
};

const PENDING_MICROS: i64 = 5 * 60 * 1_000_000;

/// Trusted request context, derived by the edge, not the JSON body.
#[derive(Clone, Copy)]
pub struct PasswordRequest {
    /// Audit and request correlation.
    pub request: Request,
    /// Actual protocol that carried this request.
    pub protocol: Protocol,
    /// Peer address, or the client address resolved by a trusted proxy policy.
    pub source: IpAddr,
}

/// A continuation secret for the next sign-in step. It is not a web session
/// credential and carries no account data or password proof.
pub struct PasswordContinuation {
    selector: PendingPasswordId,
    credential: MintedCredential,
}

impl PasswordContinuation {
    /// Public selector to deliver alongside the bearer. It is not proof of
    /// password verification on its own.
    pub fn selector(&self) -> PendingPasswordId {
        self.selector
    }

    /// Opaque purpose-tagged bearer for the trusted edge to deliver. Never
    /// log or issue it as a web session credential.
    pub fn bearer(&self) -> &str {
        self.credential.bearer()
    }
}

/// Result of submitting a password. This is not an authenticated principal.
pub enum PasswordOutcome {
    /// A pending sign-in was committed. The continuation secret names only
    /// the pending first-factor proof.
    Pending {
        /// Opaque continuation material, not a session cookie.
        continuation: PasswordContinuation,
        /// Exclusive expiry of the pending proof.
        expires_at: Timestamp,
    },
    /// The password was not accepted, without exposing account status.
    InvalidCredentials {
        /// Failures left for this login and source before a pause.
        remaining: u8,
    },
    /// The login and source pair was paused when this attempt was denied.
    Paused {
        /// The first instant the pair can try again.
        until: Timestamp,
    },
    /// Admission limits prevented hashing. An anonymous denial was recorded
    /// without charging a pair failure. Account, source and worker limits
    /// are deliberately indistinguishable.
    PrehashLimited,
    /// Password verification does not apply to this protocol.
    UnsupportedProtocol,
}

/// Infrastructure failure. None of these errors should be presented as an
/// invalid password. A storage error may have an unknown commit outcome.
#[derive(Debug)]
pub enum PasswordSignInError {
    /// Storage failed; the source describes whether it may have committed.
    Database(DbError),
    /// The worker did not return a credential decision.
    Verification(io::Error),
    /// The runtime discarded an admitted attempt without a result.
    AttemptTask(JoinError),
    /// A continuation secret could not be generated.
    Entropy(io::Error),
    /// The process-local limiter is unavailable.
    Limiter,
    /// The wall clock cannot represent the selector timestamp or the deadline.
    Deadline,
}

impl fmt::Display for PasswordSignInError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Database(_) => "password sign-in database operation failed",
            Self::Verification(_) => "password verification worker failed",
            Self::AttemptTask(_) => "password sign-in task ended without a result",
            Self::Entropy(_) => "password continuation entropy unavailable",
            Self::Limiter => "password admission limiter unavailable",
            Self::Deadline => "password sign-in time out of range",
        })
    }
}

impl Error for PasswordSignInError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(source) => Some(source),
            Self::Verification(source) | Self::Entropy(source) => Some(source),
            Self::AttemptTask(source) => Some(source),
            Self::Limiter | Self::Deadline => None,
        }
    }
}

impl From<DbError> for PasswordSignInError {
    fn from(source: DbError) -> Self {
        Self::Database(source)
    }
}

/// CPU-work boundary. The live implementation must move the owned job onto
/// a blocking worker, where it calls [`PasswordVerification::run`]. The
/// simulator can instead script the result and latency.
pub trait PasswordVerifier: Send + Sync {
    /// Returns a mismatch separately from a worker scheduling failure.
    fn verify(&self, job: PasswordVerification) -> impl Future<Output = io::Result<bool>> + Send;
}

/// The job shares the admission lease with the accounting task. The slot
/// stays occupied while either the worker or the accounting task is active.
pub struct PasswordVerification {
    password: Password,
    record: Option<PasswordHash>,
    _lease: Arc<oneshot::Sender<()>>,
}

impl PasswordVerification {
    /// Performs blocking Argon2id work, using a dummy record when the real
    /// account is absent or disabled. Only call this on a blocking worker.
    pub fn run(self) -> bool {
        verify_password(&self.password, self.record.as_ref())
    }
}

type AttemptDone = Shared<oneshot::Receiver<()>>;

/// The sign-in service's shared prehash state. Keep one service per instance
/// process, not per request. One in-flight attempt bounds Argon2 memory to
/// 64 MiB and prevents detached attempts accumulating behind a slow writer.
#[derive(Default)]
pub struct PasswordSignIn {
    limits: Mutex<PrehashLimits>,
    in_flight: Mutex<Option<AttemptDone>>,
}

impl PasswordSignIn {
    fn admit_attempt(&self) -> Result<Option<Arc<oneshot::Sender<()>>>, PasswordSignInError> {
        let mut in_flight = self
            .in_flight
            .lock()
            .map_err(|_| PasswordSignInError::Limiter)?;
        if in_flight
            .as_ref()
            .is_some_and(|done| done.clone().now_or_never().is_none())
        {
            return Ok(None);
        }
        let (lease, done) = oneshot::channel();
        *in_flight = Some(done.shared());
        Ok(Some(Arc::new(lease)))
    }

    /// Waits for the admitted worker and accounting task after the caller
    /// stops admitting new attempts. The last lease holder closes the signal.
    pub async fn drain(&self) {
        let done = self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(done) = done {
            let _ = done.await;
        }
    }

    /// Handles the already-authorized `LoginPassword` action. The authorization
    /// loader selects the initialized web password form. The writer rechecks
    /// credential-dependent facts after the external verification finishes.
    /// After admission, dropping the caller only drops its reply. The runtime
    /// owns the rest of the attempt, including the database write.
    pub async fn start(
        &self,
        db: Arc<impl Db + 'static>,
        runtime: &impl Runtime,
        verifier: Arc<impl PasswordVerifier + 'static>,
        request: PasswordRequest,
        body: PasswordSignInBody,
    ) -> Result<PasswordOutcome, PasswordSignInError> {
        let PasswordRequest {
            request,
            protocol,
            source,
        } = request;
        // The password entry decision does not depend on factor enrollment or
        // verification. Neither may widen the set of password entry points.
        if !password_entry(
            protocol,
            PresentedCredential::Password,
            SecondFactor::NotEnrolled,
        ) {
            return Ok(PasswordOutcome::UnsupportedProtocol);
        }

        let attempt = PasswordAttempt::new(body.login, source);
        let arrival = runtime.monotonic_micros();
        if !self.with_limits(|limits| limits.admit_source(attempt.source(), arrival))? {
            return record_prehash_denial(db.as_ref(), request, body.password).await;
        }

        let remaining = match db.password_status(&attempt).await? {
            PasswordStatus::Ready { remaining } => remaining,
            PasswordStatus::Paused { until } => {
                drop(body.password);
                // This password was never verified. Audit the observed denial
                // without charging a failure if the pause expires in the queue.
                db.record_password_denial(request).await?;
                return Ok(PasswordOutcome::Paused { until });
            }
        };
        let login = db.lookup_login(attempt.login()).await?;
        let key = login
            .as_ref()
            .map_or(attempt.login(), |login| &login.user.username);
        let Some(lease) = self.admit_attempt()? else {
            return record_prehash_denial(db.as_ref(), request, body.password).await;
        };
        if !self.with_limits(|limits| limits.admit_account(key.clone(), arrival))? {
            drop(lease);
            return record_prehash_denial(db.as_ref(), request, body.password).await;
        }

        let (user, record) = login
            .filter(|login| {
                verified_sign_in(Some(login.user.status), VerifiedMethod::Password)
                    == VerifiedSignIn::Pending
            })
            .map_or((None, None), |login| {
                (Some(login.user), Some(login.password))
            });
        let job = PasswordVerification {
            password: body.password,
            record,
            _lease: Arc::clone(&lease),
        };
        let task_runtime = runtime.clone();
        runtime
            .spawn(async move {
                let outcome = async move {
                    let matches = verifier
                        .verify(job)
                        .await
                        .map_err(PasswordSignInError::Verification)?;
                    let Some(user) = user.filter(|_| matches) else {
                        let failure = db.record_password_failure(request, attempt).await?;
                        return Ok(pair_rejection(failure.value));
                    };

                    let now = task_runtime.now();
                    let expires_at = now
                        .as_unix_micros()
                        .checked_add(PENDING_MICROS)
                        .map(Timestamp::from_unix_micros)
                        .ok_or(PasswordSignInError::Deadline)?;
                    let proof = PasswordProof {
                        user: user.id,
                        auth_version: user.auth_version,
                        attempt,
                        expires_at,
                    };
                    let minted = credentials::mint(
                        CredentialKind::PendingPassword,
                        CredentialSubject::Account(user.id),
                        Some(expires_at),
                        &task_runtime,
                    )
                    .map_err(PasswordSignInError::Entropy)?;
                    let mut selector_entropy = [0; 10];
                    task_runtime
                        .fill_bytes(&mut selector_entropy)
                        .map_err(PasswordSignInError::Entropy)?;
                    let selector = PendingPasswordId::from_timestamp(now, selector_entropy)
                        .map_err(|_| PasswordSignInError::Deadline)?;
                    let stored = minted.stored();
                    let pending = NewPendingPassword {
                        id: selector,
                        issued: IssuedCredential {
                            hash: PendingPasswordHash::from_bytes(*stored.digest().as_bytes()),
                            display_hint: stored.metadata().display_hint,
                        },
                    };
                    match db
                        .begin_password_sign_in(request, proof, pending)
                        .await?
                        .value
                    {
                        PasswordStart::Pending => Ok(PasswordOutcome::Pending {
                            continuation: PasswordContinuation {
                                selector,
                                credential: minted,
                            },
                            expires_at,
                        }),
                        PasswordStart::Rejected => {
                            Ok(PasswordOutcome::InvalidCredentials { remaining })
                        }
                        PasswordStart::PasswordPaused { until } => {
                            Ok(PasswordOutcome::Paused { until })
                        }
                    }
                }
                .await;
                // Release the database owned by the inner task before the
                // signal allows shutdown to close it.
                drop(lease);
                outcome
            })
            .join()
            .await
            .map_err(PasswordSignInError::AttemptTask)?
    }

    fn with_limits(
        &self,
        apply: impl FnOnce(&mut PrehashLimits) -> bool,
    ) -> Result<bool, PasswordSignInError> {
        let mut limits = self
            .limits
            .lock()
            .map_err(|_| PasswordSignInError::Limiter)?;
        Ok(apply(&mut limits))
    }
}

async fn record_prehash_denial(
    db: &impl Db,
    request: Request,
    password: Password,
) -> Result<PasswordOutcome, PasswordSignInError> {
    drop(password);
    // Await bounded writer admission in the request, without starting a
    // detached task or holding a hashing slot. An admitted database write
    // can finish even when the request drops its reply.
    db.record_password_denial(request).await?;
    Ok(PasswordOutcome::PrehashLimited)
}

fn pair_rejection(status: PasswordStatus) -> PasswordOutcome {
    match status {
        PasswordStatus::Ready { remaining } => PasswordOutcome::InvalidCredentials { remaining },
        PasswordStatus::Paused { until } => PasswordOutcome::Paused { until },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use braid_db::{
        AuditAction, AuditResult, LoginKey, OutboxKind, PageLimit, PageRequest, SignInMethod,
    };
    use braid_db_mem::MemDb;
    use braid_rt::{Clock, Duration, Runtime};
    use braid_types::{Actor, RequestId};
    use rt_sim::{Simulation, Step};
    use std::net::Ipv4Addr;

    struct NoHash;

    impl PasswordVerifier for NoHash {
        async fn verify(&self, _: PasswordVerification) -> io::Result<bool> {
            panic!("prehash denial must not reach the verifier")
        }
    }

    #[test]
    fn dst_d47_each_prehash_limit_audits_without_hashing_or_charging_a_failure() {
        for limiter in ["source", "worker", "account"] {
            let mut sim = Simulation::new(42);
            let rt = sim.runtime();
            rt.clone().spawn_detached(async move {
                let service = PasswordSignIn::default();
                let db = Arc::new(MemDb::new(rt.clone()));
                let source = Ipv4Addr::new(192, 0, 2, 2).into();
                let login = LoginKey::new("person").unwrap();
                let pair = PasswordAttempt::new(login.clone(), source);
                let context = |tag| PasswordRequest {
                    request: Request {
                        id: RequestId::from_timestamp(rt.now(), [tag; 10]).unwrap(),
                    },
                    protocol: Protocol::WebPassword,
                    source,
                };
                db.record_password_failure(context(1).request, pair.clone())
                    .await
                    .unwrap();
                let before = db.password_status(&pair).await.unwrap();
                let lease = match limiter {
                    "source" => {
                        for _ in 0..8 {
                            assert!(
                                service
                                    .with_limits(|limits| limits.admit_source(source, 0))
                                    .unwrap()
                            );
                        }
                        None
                    }
                    "worker" => Some(service.admit_attempt().unwrap().unwrap()),
                    "account" => {
                        for _ in 0..24 {
                            assert!(
                                service
                                    .with_limits(|limits| limits.admit_account(login.clone(), 0))
                                    .unwrap()
                            );
                        }
                        None
                    }
                    _ => unreachable!(),
                };
                let submit = async |tag| {
                    service
                        .start(
                            db.clone(),
                            &rt,
                            Arc::new(NoHash),
                            context(tag),
                            PasswordSignInBody::parse_json(
                                br#"{"login":"person","password":"unused"}"#,
                            )
                            .unwrap(),
                        )
                        .await
                };
                assert!(
                    matches!(submit(2).await.unwrap(), PasswordOutcome::PrehashLimited),
                    "{limiter}"
                );
                db.fail_next_transaction().unwrap();
                assert!(
                    matches!(
                        submit(3).await,
                        Err(PasswordSignInError::Database(DbError::Storage(_)))
                    ),
                    "{limiter}"
                );
                assert_eq!(db.password_status(&pair).await.unwrap(), before);
                let page = PageRequest {
                    after: None,
                    limit: PageLimit::new(5).unwrap(),
                };
                let audit = db.list_audit(page.clone()).await.unwrap().items;
                let outbox = db.read_outbox(page).await.unwrap().items;
                assert_eq!(audit.len(), 2, "{limiter}");
                assert_eq!(outbox.len(), 2, "{limiter}");
                let denied = &audit[1];
                assert_eq!(denied.request, context(2).request);
                assert_eq!(denied.actor, Actor::Anonymous);
                assert_eq!(
                    denied.action,
                    AuditAction::SignInDenied(SignInMethod::Password)
                );
                assert_eq!(denied.result, AuditResult::Denied);
                assert_eq!(outbox[1].seq, denied.seq);
                assert_eq!(outbox[1].kind, OutboxKind::Change(denied.action.clone()));
                drop(lease);
                assert!(service.admit_attempt().unwrap().is_some());
            });
            for _ in 0..32 {
                if sim.step() == Step::Complete {
                    break;
                }
            }
            assert_eq!(sim.step(), Step::Complete, "{limiter}");
        }
    }

    #[test]
    fn dst_password_job_holds_lease_after_request_drops_waiter() {
        let mut sim = Simulation::new(42);
        let rt = sim.runtime();
        let service = PasswordSignIn::default();
        let job = PasswordVerification {
            password: Password::new("password".into()).unwrap(),
            record: None,
            _lease: service.admit_attempt().unwrap().unwrap(),
        };
        let reply = rt.clone().spawn(async move {
            rt.sleep(Duration::from_millis(1)).await;
            drop(job);
        });
        drop(reply);
        assert!(service.admit_attempt().unwrap().is_none());
        assert_eq!(sim.step(), Step::Polled);
        assert_eq!(sim.step(), Step::AdvancedTime);
        assert!(service.admit_attempt().unwrap().is_none());
        assert_eq!(sim.step(), Step::Polled);
        assert!(service.admit_attempt().unwrap().is_some());
        assert_eq!(sim.step(), Step::Complete);
    }
}
