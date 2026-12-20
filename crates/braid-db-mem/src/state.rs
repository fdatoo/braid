use braid_db::*;
use braid_types::{Actor, PendingPasswordId, RecoveryCodeId, Timestamp, UserId, WebSessionId};
use std::{
    collections::BTreeMap,
    ops::Bound::{Excluded, Unbounded},
    sync::Arc,
};

#[derive(Clone, Default)]
pub(super) struct State {
    pub setup_token: Option<Arc<SetupToken>>,
    // Keep terminal selectors reserved without retaining their digests.
    pub invites: BTreeMap<InviteSelector, Option<Invite>>,
    pub accounts: BTreeMap<UserId, Account>,
    pub logins: BTreeMap<LoginKey, UserId>,
    pub throttles: BTreeMap<PasswordAttempt, (PasswordThrottleId, PasswordThrottle)>,
    pub pending_passwords: BTreeMap<PendingPasswordId, PendingPassword>,
    pub sessions: BTreeMap<WebSessionId, Session>,
    pub passkeys: BTreeMap<PasskeyId, PasskeySlot>,
    // A wall clock rollback must never unspend a challenge.
    pub spent_challenges: BTreeMap<[u8; 32], Timestamp>,
    pub passkey_replay_floor: Option<Timestamp>,
    pub settings: Option<Versioned<InstanceSettings>>,
    pub flags: BTreeMap<String, Versioned<bool>>,
    pub checkpoints: BTreeMap<SubscriberId, OutboxSeq>,
    pub audit: BTreeMap<OutboxSeq, AuditEntry>,
    pub outbox: BTreeMap<OutboxSeq, OutboxEvent>,
    pub pruned_through: Option<OutboxSeq>,
}

impl State {
    pub fn insert_account(&mut self, input: NewUser, role: InstanceRole) -> Result<User, DbError> {
        if self.accounts.contains_key(&input.id)
            || self.logins.contains_key(&input.username)
            || input
                .email
                .as_ref()
                .is_some_and(|key| self.logins.contains_key(key))
        {
            return Err(DbError::Conflict);
        }
        let user = User {
            id: input.id,
            username: input.username,
            email: input.email,
            role,
            status: AccountStatus::Enabled,
            auth_version: 1,
        };
        self.logins.insert(user.username.clone(), user.id);
        if let Some(key) = &user.email {
            self.logins.insert(key.clone(), user.id);
        }
        self.accounts.insert(
            user.id,
            Account {
                user: user.clone(),
                password: input.password.into(),
                totp: None,
            },
        );
        Ok(user)
    }

    pub fn account_mut(&mut self, user: UserId) -> Result<&mut Account, DbError> {
        self.accounts.get_mut(&user).ok_or(DbError::NotFound)
    }

    pub fn throttle(&self, pair: &PasswordAttempt) -> PasswordThrottle {
        self.throttles
            .get(pair)
            .map(|(_, throttle)| *throttle)
            .unwrap_or_default()
    }

    pub fn password_proof_is_current(&self, proof: &PasswordProof, now: Timestamp) -> bool {
        now < proof.expires_at
            && self.logins.get(proof.attempt.login()) == Some(&proof.user)
            && self
                .accounts
                .get(&proof.user)
                .is_some_and(|account| account.matches_active_version(proof.auth_version))
    }

    fn check_password_proof(&self, proof: &PasswordProof, now: Timestamp) -> Result<(), DbError> {
        if !self.password_proof_is_current(proof, now) {
            return Err(DbError::AuthenticationRejected);
        }
        if let PasswordStatus::Paused { until } = self.throttle(&proof.attempt).status(now) {
            return Err(DbError::PasswordPaused { until });
        }
        Ok(())
    }

    pub fn store_pending_password(
        &mut self,
        proof: PasswordProof,
        pending: NewPendingPassword,
        now: Timestamp,
    ) -> Result<(), DbError> {
        self.check_password_proof(&proof, now)?;
        if self
            .pending_passwords
            .get(&pending.id)
            .is_some_and(|row| now < row.proof.expires_at)
            || self.pending_passwords.values().any(|row| {
                now < row.proof.expires_at && row.issued.hash.ct_eq(&pending.issued.hash)
            })
        {
            return Err(DbError::Conflict);
        }
        // Reclaim expired rows, including any matching selector or digest.
        self.pending_passwords
            .retain(|_, row| now < row.proof.expires_at);
        self.pending_passwords.insert(
            pending.id,
            PendingPassword {
                proof: proof.into(),
                issued: pending.issued.into(),
                retired: false,
            },
        );
        Ok(())
    }

    pub fn grant_session(
        &mut self,
        user: UserId,
        session: NewWebSession,
        now: Timestamp,
    ) -> Result<WebSession, DbError> {
        if self.sessions.contains_key(&session.id) {
            return Err(DbError::Conflict);
        }
        let meta = WebSession::for_grant(session.id, now, session.display_hint, session.client)?;
        self.sessions.insert(
            session.id,
            Session {
                user,
                meta: meta.clone(),
                hash: session.hash.into(),
                revoked: false,
            },
        );
        Ok(meta)
    }

    fn checked_pending_password(
        &self,
        presented: &PendingPasswordPresentation,
        now: Timestamp,
    ) -> Result<&PasswordProof, DbError> {
        let row = self
            .pending_passwords
            .get(&presented.id)
            .filter(|row| !row.retired && row.issued.hash.ct_eq(&presented.hash))
            .filter(|row| row.proof.attempt.source() == presented.source.to_canonical())
            .ok_or(DbError::AuthenticationRejected)?;
        self.check_password_proof(&row.proof, now)?;
        Ok(&row.proof)
    }

    pub fn lookup_pending_password(
        &self,
        presented: &PendingPasswordPresentation,
        now: Timestamp,
    ) -> Result<Option<PendingPasswordContext>, DbError> {
        let proof = match self.checked_pending_password(presented, now) {
            Ok(proof) => proof,
            Err(DbError::AuthenticationRejected | DbError::PasswordPaused { .. }) => {
                return Ok(None);
            }
            Err(other) => return Err(other),
        };
        let account = self
            .accounts
            .get(&proof.user)
            .ok_or(DbError::AuthenticationRejected)?;
        Ok(Some(PendingPasswordContext {
            user: proof.user,
            auth_version: proof.auth_version,
            totp: account.copy_totp_secret(),
        }))
    }

    pub fn require_live_session(
        &self,
        user: UserId,
        current: WebSessionId,
        now: Timestamp,
    ) -> Result<(), DbError> {
        if self
            .sessions
            .get(&current)
            .is_some_and(|session| session.user == user && session.live_at(now))
            && self.accounts.get(&user).is_some_and(Account::enabled)
        {
            Ok(())
        } else {
            Err(DbError::AuthenticationRejected)
        }
    }

    pub fn grant_password(
        &mut self,
        completion: PasswordCompletion,
        mut session: NewWebSession,
        now: Timestamp,
    ) -> Result<(UserId, WebSession), DbError> {
        let PasswordCompletion { pending, factor } = completion;
        let proof = self.checked_pending_password(&pending, now)?;
        let (user, auth_version, attempt) = (proof.user, proof.auth_version, proof.attempt.clone());
        let account = self.account_mut(user)?;
        match (factor, &mut account.totp) {
            (PasswordFactor::PasswordOnly, None) => {}
            (
                PasswordFactor::Totp {
                    user: verified_user,
                    auth_version: verified_version,
                    step,
                },
                Some(totp),
            ) if verified_user == user && auth_version == verified_version => {
                totp.spend_step(&step, now)?
            }
            (PasswordFactor::RecoveryCode(code), Some(totp)) => totp.spend_recovery(&code)?,
            _ => return Err(DbError::AuthenticationRejected),
        }
        session.client = session.client.with_verified_source(attempt.source());
        let granted = self.grant_session(user, session, now)?;
        // Preserve the reservation until expiry, as for an explicit revoke.
        self.pending_passwords
            .get_mut(&pending.id)
            .ok_or(DbError::Conflict)?
            .retired = true;
        self.throttles.remove(&attempt);
        Ok((user, granted))
    }

    pub fn record_change<T>(
        &mut self,
        mutation: Mutation,
        now: Timestamp,
        action: AuditAction,
        value: T,
    ) -> Result<Committed<T>, DbError> {
        let result = match action {
            AuditAction::PasswordFailure
            | AuditAction::SignInDenied(_)
            | AuditAction::PasskeyCounterRegression => AuditResult::Denied,
            AuditAction::PasswordLockout(..) => AuditResult::LockedOut,
            _ => AuditResult::Applied,
        };
        let seq = self.append(mutation.actor.clone(), OutboxKind::Change(action.clone()))?;
        self.audit.insert(
            seq,
            AuditEntry {
                seq,
                request: mutation.request,
                recorded_at: now,
                actor: mutation.actor,
                action,
                result,
            },
        );
        Ok(Committed { value, seq })
    }

    pub fn head(&self) -> Option<OutboxSeq> {
        self.outbox
            .last_key_value()
            .map(|(seq, _)| *seq)
            .or(self.pruned_through)
    }

    pub fn append(&mut self, actor: Actor, kind: OutboxKind) -> Result<OutboxSeq, DbError> {
        let seq = self
            .head()
            .map_or(0, OutboxSeq::get)
            .checked_add(1)
            .and_then(OutboxSeq::new)
            .ok_or(DbError::InvalidInput)?;
        self.outbox.insert(seq, OutboxEvent { seq, actor, kind });
        Ok(seq)
    }
}

pub(super) struct SetupToken {
    pub hash: SetupTokenHash,
    pub metadata: SetupTokenMetadata,
}

#[derive(Clone)]
pub(super) struct PendingPassword {
    pub proof: Arc<PasswordProof>,
    pub issued: Arc<IssuedCredential<PendingPasswordHash>>,
    pub retired: bool,
}

#[derive(Clone)]
pub(super) struct Invite {
    pub hash: Arc<InviteTokenHash>,
    pub expires_at: Timestamp,
    pub display_hint: CredentialHint,
}

#[derive(Clone)]
pub(super) struct Account {
    pub user: User,
    pub password: Arc<PasswordHash>,
    pub totp: Option<Totp>,
}

impl Account {
    pub fn enabled(&self) -> bool {
        self.user.status == AccountStatus::Enabled
    }

    pub fn matches_active_version(&self, expected: u64) -> bool {
        self.enabled() && self.user.auth_version == expected
    }

    pub fn advance_version(&mut self) -> Result<(), DbError> {
        self.user.auth_version = next_version(Some(self.user.auth_version))?;
        Ok(())
    }

    pub fn login(&self) -> Login {
        Login {
            user: self.user.clone(),
            password: PasswordHash::from_phc(self.password.as_phc().to_owned()),
            totp: self.copy_totp_secret(),
        }
    }

    fn copy_totp_secret(&self) -> Option<EncryptedTotpSecret> {
        self.totp
            .as_ref()
            .map(|totp| EncryptedTotpSecret::from_ciphertext(totp.secret.as_ciphertext().to_vec()))
    }
}

#[derive(Clone)]
pub(super) struct Totp {
    secret: Arc<EncryptedTotpSecret>,
    last_step: u64,
    pub recovery_codes: BTreeMap<RecoveryCodeId, RecoveryCode>,
}

#[derive(Clone)]
pub(super) struct RecoveryCode {
    hash: Option<Arc<RecoveryCodeHash>>,
    pub display_hint: CredentialHint,
}

impl RecoveryCode {
    pub fn live(&self) -> bool {
        self.hash.is_some()
    }

    pub fn retire(&mut self) -> bool {
        self.hash.take().is_some()
    }
}

impl Totp {
    pub fn new(enrollment: TotpEnrollment) -> Result<Self, DbError> {
        let codes = &enrollment.recovery_codes;
        let mut duplicate = false;
        for (index, code) in codes.iter().enumerate() {
            for prior in &codes[..index] {
                duplicate |= code.id == prior.id;
                duplicate |= code.issued.hash.ct_eq(&prior.issued.hash);
            }
        }
        if codes.is_empty() || duplicate {
            return Err(DbError::InvalidInput);
        }
        Ok(Self {
            last_step: enrollment.confirmed_step.step,
            secret: enrollment.secret.into(),
            recovery_codes: enrollment
                .recovery_codes
                .into_iter()
                .map(|code| {
                    (
                        code.id,
                        RecoveryCode {
                            hash: Some(code.issued.hash.into()),
                            display_hint: code.issued.display_hint,
                        },
                    )
                })
                .collect(),
        })
    }

    pub fn spend_step(
        &mut self,
        presented: &VerifiedTotpStep,
        now: Timestamp,
    ) -> Result<(), DbError> {
        if !presented.is_valid_at(now) || presented.step <= self.last_step {
            return Err(DbError::AuthenticationRejected);
        }
        self.last_step = presented.step;
        Ok(())
    }

    pub fn spend_recovery(&mut self, presented: &RecoveryCodeHash) -> Result<(), DbError> {
        let mut matched = None;
        let retired = RecoveryCodeHash::from_bytes([0; 32]);
        for code in self.recovery_codes.values_mut() {
            let stored = code.hash.as_deref().unwrap_or(&retired);
            if stored.ct_eq(presented) & code.live() {
                matched = Some(code);
            }
        }
        if matched.is_some_and(RecoveryCode::retire) {
            Ok(())
        } else {
            Err(DbError::AuthenticationRejected)
        }
    }
}

#[derive(Clone)]
pub(super) struct Session {
    pub user: UserId,
    pub meta: WebSession,
    pub hash: Arc<WebSessionHash>,
    pub revoked: bool,
}

impl Session {
    pub fn live_at(&self, now: Timestamp) -> bool {
        !self.revoked && now < self.meta.expires_at
    }
}

/// Removing a credential leaves its version behind so re-registration
/// cannot resurrect a previously issued assertion.
#[derive(Clone)]
pub(super) struct PasskeySlot {
    pub version: u64,
    pub credential: Option<Credential>,
}

impl PasskeySlot {
    pub fn owned_by(&self, user: UserId) -> Option<&Credential> {
        self.credential
            .as_ref()
            .filter(|credential| credential.user == user)
    }

    pub fn snapshot(&self, key: &PasskeyId, user: &User) -> Option<Passkey> {
        let credential = self.owned_by(user.id)?;
        Some(Passkey {
            id: key.clone(),
            auth_version: user.auth_version,
            version: self.version,
            state: PasskeyState::from_bytes(credential.state.as_bytes().to_vec()),
        })
    }
}

#[derive(Clone)]
pub(super) struct Credential {
    pub user: UserId,
    pub state: Arc<PasskeyState>,
    pub name: PasskeyName,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

pub(super) fn checked_version<T>(
    current: Option<&Versioned<T>>,
    expected: Option<u64>,
) -> Result<u64, DbError> {
    if current.map(|versioned| versioned.version) != expected {
        return Err(DbError::Conflict);
    }
    next_version(expected)
}

pub(super) fn next_version(current: Option<u64>) -> Result<u64, DbError> {
    current
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(DbError::InvalidInput)
}

pub(super) fn after<C: Ord, T>(
    map: &BTreeMap<C, T>,
    cursor: Option<C>,
) -> impl Iterator<Item = (&C, &T)> {
    map.range((cursor.map_or(Unbounded, Excluded), Unbounded))
}

pub(super) fn page<'a, C: Clone + 'a, T>(
    entries: impl Iterator<Item = (&'a C, T)>,
    limit: PageLimit,
) -> Page<T, C> {
    let mut entries = entries.peekable();
    let mut items = Vec::new();
    let mut last = None;
    for (key, item) in entries.by_ref().take(usize::from(limit.get())) {
        items.push(item);
        last = Some(key);
    }
    let next = if entries.peek().is_some() {
        last.cloned()
    } else {
        None
    };
    Page { items, next }
}
