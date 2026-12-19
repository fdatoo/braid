use braid_db::*;
use braid_types::{Actor, Timestamp, UserId, WebSessionId};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Bound::{Excluded, Unbounded},
    sync::Arc,
};

#[derive(Clone, Default)]
pub(super) struct State {
    pub setup_token: Option<Arc<SetupTokenHash>>,
    // Keep spent selectors reserved without retaining their digests.
    pub invites: BTreeMap<InviteSelector, Option<Invite>>,
    pub accounts: BTreeMap<UserId, Account>,
    pub logins: BTreeMap<LoginKey, UserId>,
    pub throttles: BTreeMap<PasswordAttempt, PasswordThrottle>,
    pending_passwords: BTreeMap<[u8; 32], Arc<PasswordProof>>,
    pub sessions: BTreeMap<WebSessionId, Session>,
    pub passkeys: BTreeMap<PasskeyId, PasskeySlot>,
    // A wall clock rollback must never unspend a challenge.
    pub spent_challenges: BTreeSet<[u8; 32]>,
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
        self.throttles.get(pair).copied().unwrap_or_default()
    }

    fn check_password_proof(&self, proof: &PasswordProof, now: Timestamp) -> Result<(), DbError> {
        if now >= proof.expires_at
            || self.logins.get(proof.attempt.login()) != Some(&proof.user)
            || !self
                .accounts
                .get(&proof.user)
                .is_some_and(|account| account.matches_active_version(proof.auth_version))
        {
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
        pending: PendingPasswordHash,
        now: Timestamp,
    ) -> Result<(), DbError> {
        self.check_password_proof(&proof, now)?;
        let digest = *pending.as_bytes();
        if self
            .pending_passwords
            .get(&digest)
            .is_some_and(|pending| now < pending.expires_at)
        {
            return Err(DbError::Conflict);
        }
        // Reclaim expired rows, including any matching digest, before inserting.
        self.pending_passwords
            .retain(|_, proof| now < proof.expires_at);
        self.pending_passwords.insert(digest, proof.into());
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
        let meta = WebSession::for_grant(session.id, now)?;
        self.sessions.insert(
            session.id,
            Session {
                user,
                meta,
                hash: session.hash.into(),
                revoked: false,
            },
        );
        Ok(meta)
    }

    pub fn grant_password(
        &mut self,
        password: PasswordProof,
        factor: PasswordFactor,
        session: NewWebSession,
        now: Timestamp,
    ) -> Result<WebSession, DbError> {
        self.check_password_proof(&password, now)?;
        let user = password.user;
        let account = self.account_mut(user)?;
        match (factor, &mut account.totp) {
            (PasswordFactor::None, None) => {}
            (PasswordFactor::Totp(step), Some(totp)) => totp.spend_step(&step, now)?,
            (PasswordFactor::Recovery(code), Some(totp)) => totp.spend_recovery(&code)?,
            _ => return Err(DbError::AuthenticationRejected),
        }
        let granted = self.grant_session(user, session, now)?;
        self.throttles.remove(&password.attempt);
        Ok(granted)
    }

    pub fn record_change<T>(
        &mut self,
        mutation: Mutation,
        now: Timestamp,
        action: AuditAction,
        value: T,
    ) -> Result<Committed<T>, DbError> {
        let result = match action {
            AuditAction::PasswordFailure | AuditAction::SignInDenied(_) => AuditResult::Denied,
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

#[derive(Clone)]
pub(super) struct Invite {
    pub hash: Arc<InviteTokenHash>,
    pub expires_at: Timestamp,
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
            totp: self.totp.as_ref().map(|totp| {
                EncryptedTotpSecret::from_ciphertext(
                    totp.enrollment.secret.as_ciphertext().to_vec(),
                )
            }),
        }
    }
}

pub(super) enum PasswordFactor {
    None,
    Totp(VerifiedTotpStep),
    Recovery(RecoveryCodeHash),
}

#[derive(Clone)]
pub(super) struct Totp {
    enrollment: Arc<TotpEnrollment>,
    last_step: u64,
    spent: BTreeSet<usize>,
}

impl Totp {
    pub fn new(enrollment: TotpEnrollment, now: Timestamp) -> Result<Self, DbError> {
        if !enrollment.confirmed_step.is_valid_at(now) {
            return Err(DbError::AuthenticationRejected);
        }
        let codes = &enrollment.recovery_codes;
        let mut duplicate = false;
        for (index, code) in codes.iter().enumerate() {
            for prior in &codes[..index] {
                duplicate |= code.ct_eq(prior);
            }
        }
        if codes.is_empty() || duplicate {
            return Err(DbError::InvalidInput);
        }
        Ok(Self {
            last_step: enrollment.confirmed_step.step,
            enrollment: enrollment.into(),
            spent: BTreeSet::new(),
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
        for (index, code) in self.enrollment.recovery_codes.iter().enumerate() {
            if code.ct_eq(presented) {
                matched = Some(index);
            }
        }
        if matched.is_some_and(|index| self.spent.insert(index)) {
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
