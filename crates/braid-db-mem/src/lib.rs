//! In-memory reference database for conformance tests and simulation.

mod state;

use braid_db::*;
use braid_rt::Clock;
use braid_types::{
    Actor, BraidComponent, PendingPasswordId, RecoveryCodeId, Timestamp, UserId, WebSessionId,
};
use state::{
    Credential, Invite, PasskeySlot, SetupToken, State, Totp, after, checked_version, next_version,
    page,
};
use std::{
    io,
    num::NonZeroU64,
    sync::{Arc, Mutex, MutexGuard},
};

/// Ordered in-memory storage with one linearization point per operation.
///
/// A clone is another handle to the same database. The adapter does not
/// suspend while holding the state lock or read ambient time. This is a
/// reference adapter, not a scalable store: writes copy the committed state
/// into a private working snapshot before applying changes.
#[derive(Clone)]
pub struct MemDb {
    store: Arc<Mutex<Store>>,
    clock: Arc<dyn Clock>,
}

#[derive(Default)]
struct Store {
    committed: State,
    fail_next: bool,
}

impl MemDb {
    /// Opens an empty database using the supplied clock for write-time checks.
    pub fn new(clock: impl Clock + 'static) -> Self {
        Self {
            store: Arc::default(),
            clock: Arc::new(clock),
        }
    }

    /// Injects a storage error at the next otherwise-successful write's commit
    /// boundary. Reads and rejected writes do not consume this fault.
    pub fn fail_next_transaction(&self) -> Result<(), DbError> {
        self.lock()?.fail_next = true;
        Ok(())
    }

    /// Recovers the committed snapshot onto an independent store using the
    /// restarted process's clock. Old handles cannot affect the recovered
    /// store. Pending fault injection does not survive recovery.
    pub fn crash_and_restart(&self, clock: impl Clock + 'static) -> Result<Self, DbError> {
        let committed = self.lock()?.committed.clone();
        Ok(Self {
            store: Arc::new(Mutex::new(Store {
                committed,
                fail_next: false,
            })),
            clock: Arc::new(clock),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Store>, DbError> {
        self.store
            .lock()
            .map_err(|_| storage_error("in-memory database lock poisoned"))
    }

    fn read<T>(&self, operation: impl FnOnce(&State) -> Result<T, DbError>) -> Result<T, DbError> {
        let store = self.lock()?;
        operation(&store.committed)
    }

    fn transaction<T>(
        &self,
        operation: impl FnOnce(&mut State, Timestamp) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let mut store = self.lock()?;
        let mut staged = store.committed.clone();
        let value = operation(&mut staged, self.clock.now())?;
        if std::mem::take(&mut store.fail_next) {
            return Err(storage_error("injected failure before in-memory commit"));
        }
        store.committed = staged;
        Ok(value)
    }

    fn change<T>(
        &self,
        mutation: Mutation,
        operation: impl FnOnce(&mut State, Timestamp) -> Result<(T, AuditAction), DbError>,
    ) -> Result<Committed<T>, DbError> {
        self.transaction(|state, now| {
            let (value, action) = operation(state, now)?;
            state.record_change(mutation, now, action, value)
        })
    }

    fn audited_sign_in<P>(
        &self,
        request: Request,
        method: SignInMethod,
        attempt: SignInAttempt<P>,
        grant: impl FnOnce(
            &mut State,
            Timestamp,
            P,
            NewWebSession,
        ) -> Result<(UserId, WebSession), DbError>,
    ) -> Result<Committed<SignInOutcome>, DbError> {
        self.transaction(|state, now| {
            let result = match attempt {
                SignInAttempt::Prepared { proof, session } => grant(state, now, proof, session),
                SignInAttempt::Rejected => Err(DbError::AuthenticationRejected),
            };
            let (actor, action, outcome) = match result {
                Ok((user, session)) => (
                    Actor::User { user },
                    AuditAction::SignedIn(user, session.id),
                    SignInOutcome::Granted(session),
                ),
                // Grant helpers return these denials before modifying the snapshot.
                Err(DbError::AuthenticationRejected) => (
                    Actor::Anonymous,
                    AuditAction::SignInDenied(method),
                    SignInOutcome::Rejected,
                ),
                Err(DbError::PasswordPaused { until }) => (
                    Actor::Anonymous,
                    AuditAction::SignInDenied(method),
                    SignInOutcome::PasswordPaused { until },
                ),
                Err(other) => return Err(other),
            };
            state.record_change(Mutation { request, actor }, now, action, outcome)
        })
    }
}

fn storage_error(message: &'static str) -> DbError {
    DbError::Storage(Box::new(io::Error::other(message)))
}

fn setup_token_matches(state: &State, presented: &SetupTokenHash) -> bool {
    state
        .setup_token
        .as_ref()
        .is_some_and(|row| row.hash.ct_eq(presented))
}

impl Db for MemDb {
    async fn is_claimed(&self) -> Result<bool, DbError> {
        self.read(|state| Ok(!state.accounts.is_empty()))
    }

    async fn rotate_setup_token(
        &self,
        request: Request,
        issued: IssuedCredential<SetupTokenHash>,
    ) -> Result<Committed<()>, DbError> {
        let actor = Actor::Braid {
            component: BraidComponent::Settings,
        };
        self.change(Mutation { actor, request }, |state, now| {
            if !state.accounts.is_empty() {
                return Err(DbError::Conflict);
            }
            state.setup_token = Some(
                SetupToken {
                    hash: issued.hash,
                    metadata: SetupTokenMetadata {
                        display_hint: issued.display_hint,
                        rotated_at: now,
                    },
                }
                .into(),
            );
            Ok(((), AuditAction::SetupTokenRotated))
        })
    }

    async fn setup_token_metadata(&self) -> Result<Option<SetupTokenMetadata>, DbError> {
        self.read(|state| Ok(state.setup_token.as_ref().map(|row| row.metadata)))
    }

    async fn check_setup_token(&self, presented: &SetupTokenHash) -> Result<(), DbError> {
        self.read(|state| {
            if !state.accounts.is_empty() {
                return Err(DbError::NotFound);
            }
            setup_token_matches(state, presented)
                .then_some(())
                .ok_or(DbError::AuthenticationRejected)
        })
    }

    async fn create_first_admin(
        &self,
        request: Request,
        token: SetupTokenHash,
        user: NewUser,
        session: NewWebSession,
    ) -> Result<Committed<WebSession>, DbError> {
        self.change(
            Mutation {
                actor: Actor::Anonymous,
                request,
            },
            |state, now| {
                if !state.accounts.is_empty() || !setup_token_matches(state, &token) {
                    return Err(DbError::AuthenticationRejected);
                }
                state.setup_token = None;
                let admin = state.insert_account(user, InstanceRole::Admin)?;
                let session = state.grant_session(admin.id, session, now)?;
                Ok((session, AuditAction::InstanceClaimed(admin.id)))
            },
        )
    }

    async fn create_user(
        &self,
        mutation: Mutation,
        user: NewUser,
    ) -> Result<Committed<User>, DbError> {
        self.change(mutation, |state, _| {
            if state.accounts.is_empty() {
                return Err(DbError::Conflict);
            }
            let user = state.insert_account(user, InstanceRole::Member)?;
            let action = AuditAction::UserCreated(user.id);
            Ok((user, action))
        })
    }

    async fn issue_invite(
        &self,
        mutation: Mutation,
        selector: InviteSelector,
        issued: IssuedCredential<InviteTokenHash>,
        expires_at: Timestamp,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, now| {
            if state.accounts.is_empty() || state.invites.contains_key(&selector) {
                return Err(DbError::Conflict);
            }
            if expires_at <= now {
                return Err(DbError::InvalidInput);
            }
            state.invites.insert(
                selector,
                Some(Invite {
                    hash: issued.hash.into(),
                    expires_at,
                    display_hint: issued.display_hint,
                }),
            );
            Ok(((), AuditAction::InviteIssued(selector)))
        })
    }

    async fn list_invites(
        &self,
        request: PageRequest<InviteSelector>,
    ) -> Result<Page<InviteMetadata, InviteSelector>, DbError> {
        self.read(|state| {
            let now = self.clock.now();
            let entries = after(&state.invites, request.after).filter_map(|(selector, invite)| {
                let invite = invite.as_ref().filter(|invite| now < invite.expires_at)?;
                Some((
                    selector,
                    InviteMetadata {
                        selector: *selector,
                        expires_at: invite.expires_at,
                        display_hint: invite.display_hint,
                    },
                ))
            });
            Ok(page(entries, request.limit))
        })
    }

    async fn revoke_invite(
        &self,
        mutation: Mutation,
        selector: InviteSelector,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, now| {
            let slot = state
                .invites
                .get_mut(&selector)
                .filter(|slot| slot.as_ref().is_some_and(|invite| now < invite.expires_at))
                .ok_or(DbError::NotFound)?;
            *slot = None;
            Ok(((), AuditAction::InviteRevoked(selector)))
        })
    }

    async fn redeem_invite(
        &self,
        request: Request,
        selector: InviteSelector,
        hash: InviteTokenHash,
        user: NewUser,
    ) -> Result<Committed<User>, DbError> {
        self.change(
            Mutation {
                request,
                actor: Actor::Anonymous,
            },
            |state, now| {
                let invite = state
                    .invites
                    .get_mut(&selector)
                    .ok_or(DbError::AuthenticationRejected)?;
                if !invite
                    .as_ref()
                    .is_some_and(|invite| now < invite.expires_at && invite.hash.ct_eq(&hash))
                {
                    return Err(DbError::AuthenticationRejected);
                }
                *invite = None;
                let user = state.insert_account(user, InstanceRole::Member)?;
                let action = AuditAction::InviteRedeemed(selector, user.id);
                Ok((user, action))
            },
        )
    }

    async fn disable_user(
        &self,
        mutation: Mutation,
        user: UserId,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, _| {
            let account = state.account_mut(user)?;
            if !account.enabled() {
                return Err(DbError::Conflict);
            }
            account.user.status = AccountStatus::Disabled;
            account.advance_version()?;
            for session in state
                .sessions
                .values_mut()
                .filter(|session| session.user == user)
            {
                session.revoked = true;
            }
            Ok(((), AuditAction::UserDisabled(user)))
        })
    }

    async fn lookup_login(&self, login: &LoginKey) -> Result<Option<Login>, DbError> {
        self.read(|state| {
            Ok(state
                .logins
                .get(login)
                .and_then(|user| state.accounts.get(user))
                .map(|account| account.login()))
        })
    }

    async fn password_status(&self, attempt: &PasswordAttempt) -> Result<PasswordStatus, DbError> {
        self.read(|state| Ok(state.throttle(attempt).status(self.clock.now())))
    }

    async fn record_password_failure(
        &self,
        request: Request,
        attempt: PasswordAttempt,
    ) -> Result<Committed<PasswordStatus>, DbError> {
        self.transaction(|state, now| {
            let mutation = Mutation {
                actor: Actor::Anonymous,
                request,
            };
            let id = state.throttles.get(&attempt).map(|(id, _)| *id);
            let next = match state.throttle(&attempt).after_failure(now) {
                Ok(next) => next,
                Err(DbError::PasswordPaused { until }) => {
                    return state.record_change(
                        mutation,
                        now,
                        AuditAction::PasswordFailure,
                        PasswordStatus::Paused { until },
                    );
                }
                Err(other) => return Err(other),
            };
            let action = match next.stored() {
                PasswordStatus::Ready { .. } => AuditAction::PasswordFailure,
                PasswordStatus::Paused { until } => AuditAction::PasswordLockout(
                    id.ok_or_else(|| storage_error("paused throttle has no audit ID"))?,
                    until,
                ),
            };
            let committed = state.record_change(mutation, now, action, next.stored())?;
            let id = id.unwrap_or_else(|| PasswordThrottleId::from_position(committed.seq));
            state.throttles.insert(attempt, (id, next));
            Ok(committed)
        })
    }

    async fn record_password_denial(&self, request: Request) -> Result<Committed<()>, DbError> {
        self.change(
            Mutation {
                actor: Actor::Anonymous,
                request,
            },
            |_, _| Ok(((), AuditAction::SignInDenied(SignInMethod::Password))),
        )
    }

    async fn begin_password_sign_in(
        &self,
        request: Request,
        proof: PasswordProof,
        pending: NewPendingPassword,
    ) -> Result<Committed<PasswordStart>, DbError> {
        self.change(
            Mutation {
                actor: Actor::Anonymous,
                request,
            },
            |state, now| {
                let user = proof.user;
                let outcome = match state.store_pending_password(proof, pending, now) {
                    Ok(()) => {
                        return Ok((PasswordStart::Pending, AuditAction::PasswordAccepted(user)));
                    }
                    Err(DbError::AuthenticationRejected) => PasswordStart::Rejected,
                    Err(DbError::PasswordPaused { until }) => {
                        PasswordStart::PasswordPaused { until }
                    }
                    Err(other) => return Err(other),
                };
                Ok((outcome, AuditAction::SignInDenied(SignInMethod::Password)))
            },
        )
    }

    async fn lookup_pending_password(
        &self,
        presented: &PendingPasswordPresentation,
    ) -> Result<Option<PendingPasswordContext>, DbError> {
        self.read(|state| state.lookup_pending_password(presented, self.clock.now()))
    }

    async fn list_pending_passwords(
        &self,
        owner: UserId,
        request: PageRequest<PendingPasswordId>,
    ) -> Result<Page<PendingPasswordMetadata, PendingPasswordId>, DbError> {
        self.read(|state| {
            if !state.accounts.contains_key(&owner) {
                return Err(DbError::NotFound);
            }
            let now = self.clock.now();
            let entries = after(&state.pending_passwords, request.after)
                .filter(|(_, row)| {
                    row.proof.user == owner
                        && !row.retired
                        && state.password_proof_is_current(&row.proof, now)
                })
                .map(|(id, row)| {
                    (
                        id,
                        PendingPasswordMetadata {
                            id: *id,
                            expires_at: row.proof.expires_at,
                            display_hint: row.issued.display_hint,
                        },
                    )
                });
            Ok(page(entries, request.limit))
        })
    }

    async fn revoke_pending_password(
        &self,
        mutation: Mutation,
        owner: UserId,
        id: PendingPasswordId,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, now| {
            let row = state
                .pending_passwords
                .get_mut(&id)
                .filter(|row| row.proof.user == owner && !row.retired && now < row.proof.expires_at)
                .ok_or(DbError::NotFound)?;
            row.retired = true;
            Ok(((), AuditAction::PendingPasswordRevoked(owner, id)))
        })
    }

    async fn set_password(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        password: PasswordHash,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, _| {
            let account = state.account_mut(user)?;
            if account.user.auth_version != expected_auth_version {
                return Err(DbError::Conflict);
            }
            account.advance_version()?;
            account.password = password.into();
            Ok(((), AuditAction::PasswordSet(user)))
        })
    }

    async fn enroll_totp(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        enrollment: TotpEnrollment,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, now| {
            let session_live = state
                .sessions
                .get(&enrollment.session)
                .is_some_and(|session| session.user == user && session.live_at(now));
            let account = state.account_mut(user)?;
            if !account.matches_active_version(expected_auth_version) || account.totp.is_some() {
                return Err(DbError::Conflict);
            }
            if !session_live || !enrollment.is_timely_at(now, self.clock.monotonic_micros()) {
                return Err(DbError::AuthenticationRejected);
            }
            account.totp = Some(Totp::new(enrollment)?);
            account.advance_version()?;
            Ok(((), AuditAction::TotpEnrolled(user)))
        })
    }

    async fn list_recovery_codes(
        &self,
        owner: UserId,
        request: PageRequest<RecoveryCodeId>,
    ) -> Result<Page<RecoveryCodeMetadata, RecoveryCodeId>, DbError> {
        self.read(|state| {
            let account = state.accounts.get(&owner).ok_or(DbError::NotFound)?;
            let entries = account
                .totp
                .iter()
                .flat_map(|totp| after(&totp.recovery_codes, request.after))
                .filter(|(_, code)| code.live())
                .map(|(id, code)| {
                    (
                        id,
                        RecoveryCodeMetadata {
                            id: *id,
                            display_hint: code.display_hint,
                        },
                    )
                });
            Ok(page(entries, request.limit))
        })
    }

    async fn revoke_recovery_code(
        &self,
        mutation: Mutation,
        owner: UserId,
        id: RecoveryCodeId,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, _| {
            let code = state
                .account_mut(owner)?
                .totp
                .as_mut()
                .and_then(|totp| totp.recovery_codes.get_mut(&id))
                .ok_or(DbError::NotFound)?;
            if !code.retire() {
                return Err(DbError::NotFound);
            }
            Ok(((), AuditAction::RecoveryCodeRevoked(owner, id)))
        })
    }

    async fn remove_totp(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        proof: TotpRemovalProof,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, now| {
            let account = state.account_mut(user)?;
            let enabled = account.enabled();
            let totp = account.totp.as_mut().ok_or(DbError::NotFound)?;
            if account.user.auth_version != expected_auth_version {
                return Err(DbError::Conflict);
            }
            if !enabled {
                return Err(DbError::AuthenticationRejected);
            }
            match proof {
                TotpRemovalProof::VerifiedStep(step) => totp.spend_step(&step, now)?,
                TotpRemovalProof::RecoveryCode(code) => totp.spend_recovery(&code)?,
            }
            account.totp = None;
            account.advance_version()?;
            Ok(((), AuditAction::TotpRemoved(user)))
        })
    }

    async fn complete_password_sign_in(
        &self,
        request: Request,
        attempt: SignInAttempt<PasswordCompletion>,
    ) -> Result<Committed<SignInOutcome>, DbError> {
        let method = match &attempt {
            SignInAttempt::Prepared { proof, .. } => proof.factor.method(),
            SignInAttempt::Rejected => SignInMethod::Password,
        };
        self.audited_sign_in(request, method, attempt, |state, now, proof, session| {
            state.grant_password(proof, session, now)
        })
    }

    async fn register_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        registration: PasskeyRegistration,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, now| {
            let session_live = state
                .sessions
                .get(&registration.session)
                .is_some_and(|session| session.user == user && session.live_at(now));
            let account = state.account_mut(user)?;
            if !account.matches_active_version(expected_auth_version) {
                return Err(DbError::Conflict);
            }
            if !session_live
                || now >= registration.expires_at
                || self.clock.monotonic_micros() >= registration.monotonic_deadline
            {
                return Err(DbError::AuthenticationRejected);
            }
            account.advance_version()?;
            let prior = state.passkeys.get(&registration.id);
            if prior.is_some_and(|slot| slot.credential.is_some()) {
                return Err(DbError::Conflict);
            }
            let version = next_version(prior.map(|slot| slot.version))?;
            state.passkeys.insert(
                registration.id,
                PasskeySlot {
                    version,
                    credential: Some(Credential {
                        user,
                        state: registration.state.into(),
                        name: registration.name,
                        created_at: now,
                        last_used_at: None,
                    }),
                },
            );
            Ok(((), AuditAction::PasskeyRegistered(user)))
        })
    }

    async fn rename_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        key: &PasskeyId,
        name: PasskeyName,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, _| {
            let credential = state
                .passkeys
                .get_mut(key)
                .and_then(|slot| slot.credential.as_mut())
                .filter(|credential| credential.user == user)
                .ok_or(DbError::NotFound)?;
            credential.name = name;
            Ok(((), AuditAction::PasskeyRenamed(user)))
        })
    }

    async fn remove_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        key: &PasskeyId,
    ) -> Result<Committed<()>, DbError> {
        self.change(mutation, |state, _| {
            let slot = state
                .passkeys
                .get_mut(key)
                .filter(|slot| slot.owned_by(user).is_some())
                .ok_or(DbError::NotFound)?;
            slot.credential = None;
            state.account_mut(user)?.advance_version()?;
            Ok(((), AuditAction::PasskeyRemoved(user)))
        })
    }

    async fn get_passkey(&self, user: UserId, key: &PasskeyId) -> Result<Option<Passkey>, DbError> {
        self.read(|state| {
            Ok(state.accounts.get(&user).and_then(|account| {
                state
                    .passkeys
                    .get(key)
                    .and_then(|slot| slot.snapshot(key, &account.user))
            }))
        })
    }

    async fn list_passkeys(
        &self,
        user: UserId,
        request: PageRequest<PasskeyId>,
    ) -> Result<Page<PasskeyMetadata, PasskeyId>, DbError> {
        self.read(|state| {
            state.accounts.get(&user).ok_or(DbError::NotFound)?;
            let entries = after(&state.passkeys, request.after).filter_map(|(key, slot)| {
                let credential = slot.owned_by(user)?;
                Some((
                    key,
                    PasskeyMetadata {
                        id: key.clone(),
                        name: credential.name.clone(),
                        created_at: credential.created_at,
                        last_used_at: credential.last_used_at,
                    },
                ))
            });
            Ok(page(entries, request.limit))
        })
    }

    async fn use_passkey(
        &self,
        request: Request,
        attempt: SignInAttempt<PasskeyProof>,
    ) -> Result<Committed<SignInOutcome>, DbError> {
        self.audited_sign_in(
            request,
            SignInMethod::Passkey,
            attempt,
            |state, now, proof, session| {
                if now >= proof.expires_at
                    || self.clock.monotonic_micros() >= proof.monotonic_deadline
                    || !state
                        .accounts
                        .get(&proof.user)
                        .is_some_and(|account| account.matches_active_version(proof.auth_version))
                {
                    return Err(DbError::AuthenticationRejected);
                }
                let slot = state
                    .passkeys
                    .get_mut(&proof.key)
                    .filter(|slot| slot.version == proof.key_version)
                    .ok_or(DbError::AuthenticationRejected)?;
                let credential = slot
                    .credential
                    .as_mut()
                    .filter(|credential| credential.user == proof.user)
                    .ok_or(DbError::AuthenticationRejected)?;
                if state
                    .passkey_replay_floor
                    .is_some_and(|floor| proof.expires_at <= floor)
                    || state.spent_challenges.contains_key(&proof.challenge_id)
                {
                    return Err(DbError::AuthenticationRejected);
                }
                let floor = &mut state.passkey_replay_floor;
                state.spent_challenges.retain(|_, expiry| {
                    if *expiry <= now {
                        *floor = (*floor).max(Some(*expiry));
                    }
                    *expiry > now
                });
                state
                    .spent_challenges
                    .insert(proof.challenge_id, proof.expires_at);
                slot.version = next_version(Some(slot.version))?;
                credential.state = proof.updated_state.into();
                credential.last_used_at =
                    Some(now.max(credential.last_used_at.unwrap_or(credential.created_at)));
                let session = state.grant_session(proof.user, session, now)?;
                Ok((proof.user, session))
            },
        )
    }

    async fn record_passkey_counter_regression(
        &self,
        request: Request,
    ) -> Result<Committed<()>, DbError> {
        self.change(
            Mutation {
                actor: Actor::Anonymous,
                request,
            },
            |_, _| Ok(((), AuditAction::PasskeyCounterRegression)),
        )
    }

    async fn lookup_web_session_with_activity(
        &self,
        id: WebSessionId,
        hash: &WebSessionHash,
        activity: WebSessionActivity,
    ) -> Result<Option<User>, DbError> {
        let found = self.read(|state| {
            let now = self.clock.now();
            let Some(session) = state
                .sessions
                .get(&id)
                .filter(|session| session.live_at(now) && session.hash.ct_eq(hash))
            else {
                return Ok(None);
            };
            let last = session.meta.last_used_at;
            let activity = (activity == WebSessionActivity::Record
                && WebSession::activity_due(session.meta.created_at, last, now))
            .then_some((last, now));
            Ok(state
                .accounts
                .get(&session.user)
                .filter(|account| account.enabled())
                .map(|account| (account.user.clone(), activity)))
        })?;
        let Some((user, activity)) = found else {
            return Ok(None);
        };
        if let Some((last, observed)) = activity {
            self.transaction(|state, now| {
                if observed <= now
                    && state
                        .accounts
                        .get(&user.id)
                        .is_some_and(|account| account.enabled())
                    && let Some(session) = state
                        .sessions
                        .get_mut(&id)
                        .filter(|session| session.live_at(now) && session.meta.last_used_at == last)
                {
                    session.meta.last_used_at = Some(observed);
                }
                Ok(())
            })?;
        }
        Ok(Some(user))
    }

    async fn list_web_sessions(
        &self,
        user: UserId,
        request: PageRequest<WebSessionId>,
    ) -> Result<Page<WebSession, WebSessionId>, DbError> {
        self.read(|state| {
            if !state.accounts.contains_key(&user) {
                return Err(DbError::NotFound);
            }
            let now = self.clock.now();
            let entries = after(&state.sessions, request.after)
                .filter(|(_, session)| session.user == user && session.live_at(now))
                .map(|(id, session)| (id, session.meta.clone()));
            Ok(page(entries, request.limit))
        })
    }

    async fn revoke_web_session(
        &self,
        mutation: Mutation,
        current: WebSessionId,
        id: WebSessionId,
    ) -> Result<Committed<()>, DbError> {
        let Actor::User { user } = mutation.actor else {
            return Err(DbError::NotFound);
        };
        self.change(mutation, |state, now| {
            state.require_live_session(user, current, now)?;
            let session = state
                .sessions
                .get_mut(&id)
                .filter(|session| session.user == user && !session.revoked)
                .ok_or(DbError::NotFound)?;
            session.revoked = true;
            Ok(((), AuditAction::WebSessionRevoked(user, id)))
        })
    }

    async fn revoke_other_web_sessions(
        &self,
        mutation: Mutation,
        current: WebSessionId,
    ) -> Result<Committed<u64>, DbError> {
        let Actor::User { user } = mutation.actor else {
            return Err(DbError::NotFound);
        };
        self.change(mutation, |state, now| {
            state.require_live_session(user, current, now)?;
            let mut revoked = 0;
            for (id, session) in &mut state.sessions {
                if *id != current && session.user == user && !session.revoked {
                    session.revoked = true;
                    revoked += 1;
                }
            }
            Ok((
                revoked,
                AuditAction::OtherWebSessionsRevoked(user, current, revoked),
            ))
        })
    }

    async fn list_filtered_audit(
        &self,
        request: PageRequest<OutboxSeq>,
        filter: AuditFilter,
    ) -> Result<Page<AuditEntry, OutboxSeq>, DbError> {
        self.read(|state| {
            let entries = after(&state.audit, request.after)
                .filter(|(_, entry)| {
                    filter.request_id.is_none_or(|id| id == entry.request.id)
                        && filter.result.is_none_or(|result| result == entry.result)
                        && filter.from.is_none_or(|from| from <= entry.recorded_at)
                        && filter
                            .before
                            .is_none_or(|before| entry.recorded_at < before)
                })
                .map(|(seq, entry)| (seq, entry.clone()));
            Ok(page(entries, request.limit))
        })
    }

    async fn append_outbox(&self, mutation: Mutation) -> Result<Committed<()>, DbError> {
        self.transaction(|state, _| {
            let seq = state.append(mutation.actor, OutboxKind::InvalidateInstance)?;
            Ok(Committed { value: (), seq })
        })
    }

    async fn outbox_head(&self) -> Result<Option<OutboxSeq>, DbError> {
        self.read(|state| Ok(state.head()))
    }

    async fn read_outbox(
        &self,
        request: PageRequest<OutboxSeq>,
    ) -> Result<Page<OutboxEvent, OutboxSeq>, DbError> {
        self.read(|state| {
            let head = state.head();
            if request.after > head {
                return Err(DbError::InvalidCursor);
            }
            if let Some(head) = head
                && request.after < state.pruned_through
            {
                return Err(DbError::CursorExpired { resume_after: head });
            }
            let entries =
                after(&state.outbox, request.after).map(|(seq, event)| (seq, event.clone()));
            Ok(page(entries, request.limit))
        })
    }

    async fn subscriber_cursor(
        &self,
        subscriber: &SubscriberId,
    ) -> Result<Option<OutboxSeq>, DbError> {
        self.read(|state| Ok(state.checkpoints.get(subscriber).copied()))
    }

    async fn advance_subscriber_cursor(
        &self,
        subscriber: &SubscriberId,
        expected: Option<OutboxSeq>,
        through: OutboxSeq,
    ) -> Result<(), DbError> {
        self.transaction(|state, _| {
            let current = state.checkpoints.get(subscriber).copied();
            if current != expected || current > Some(through) {
                return Err(DbError::Conflict);
            }
            if Some(through) > state.head() {
                return Err(DbError::InvalidCursor);
            }
            if current != Some(through) {
                state.checkpoints.insert(subscriber.clone(), through);
            }
            Ok(())
        })
    }

    async fn prune_outbox(
        &self,
        required: &[SubscriberId],
        keep_recent: NonZeroU64,
        limit: PageLimit,
    ) -> Result<Option<OutboxSeq>, DbError> {
        self.transaction(|state, _| {
            if required
                .iter()
                .any(|id| !state.checkpoints.contains_key(id))
            {
                return Ok(None);
            }
            let (Some(head), Some(slowest)) = (state.head(), state.checkpoints.values().min())
            else {
                return Ok(None);
            };
            let floor = state.pruned_through.map_or(0, OutboxSeq::get);
            let through = head
                .get()
                .saturating_sub_unsigned(keep_recent.get())
                .min(slowest.get())
                .min(floor.saturating_add(i64::from(limit.get())));
            if through <= floor {
                return Ok(None);
            }
            let through = OutboxSeq::new(through).ok_or(DbError::InvalidCursor)?;
            while state
                .outbox
                .first_key_value()
                .is_some_and(|(seq, _)| *seq <= through)
            {
                state.outbox.pop_first();
            }
            state.pruned_through = Some(through);
            Ok(Some(through))
        })
    }

    async fn instance_settings(&self) -> Result<Option<Versioned<InstanceSettings>>, DbError> {
        self.read(|state| Ok(state.settings.clone()))
    }

    async fn set_instance_settings(
        &self,
        mutation: Mutation,
        current: WebSessionId,
        expected: Option<u64>,
        value: InstanceSettings,
    ) -> Result<Committed<u64>, DbError> {
        let Actor::User { user } = mutation.actor else {
            return Err(DbError::AuthenticationRejected);
        };
        self.change(mutation, |state, now| {
            state.require_live_session(user, current, now)?;
            if !state
                .accounts
                .get(&user)
                .is_some_and(|account| account.user.role == InstanceRole::Admin)
            {
                return Err(DbError::AuthenticationRejected);
            }
            let version = checked_version(state.settings.as_ref(), expected)?;
            state.settings = Some(Versioned { version, value });
            Ok((version, AuditAction::InstanceSettingsSet))
        })
    }

    async fn flag_snapshot(&self) -> Result<FlagSnapshot, DbError> {
        self.read(|state| {
            FlagSnapshot::try_from_fn(|flag| Ok(state.flags.get(flag.spec().name).copied()))
        })
    }

    async fn feature_flag(&self, key: FlagKey) -> Result<Option<Versioned<bool>>, DbError> {
        self.read(|state| Ok(state.flags.get(key.name()).copied()))
    }

    async fn set_feature_flag(
        &self,
        mutation: Mutation,
        key: FlagKey,
        expected: Option<u64>,
        value: bool,
    ) -> Result<Committed<u64>, DbError> {
        self.change(mutation, |state, _| {
            let version = checked_version(state.flags.get(key.name()), expected)?;
            let name = key.into_name();
            state
                .flags
                .insert(name.clone(), Versioned { version, value });
            Ok((
                version,
                AuditAction::FeatureFlagChanged {
                    name,
                    enabled: value,
                    version,
                },
            ))
        })
    }

    async fn schema_version(&self) -> Result<u32, DbError> {
        // There are no schema migrations for this adapter.
        self.read(|_| Ok(0))
    }
}
