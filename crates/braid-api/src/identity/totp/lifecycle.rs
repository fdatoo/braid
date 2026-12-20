use super::{
    RecoveryCodes, TotpError, TotpProvisioning, TotpService, mint_recovery_codes, profile,
    verified_step,
};
use braid_db::{
    AccountStatus, Db, DbError, EncryptedTotpSecret, Mutation, Request, TotpEnrollment, User,
};
use braid_rt::{Clock, Rng};
use braid_types::{Actor, Timestamp, UserId, WebSessionId};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Mutex,
};

const DRAFT_TTL_MICROS: u64 = 5 * 60 * 1_000_000;
const DRAFT_CAPACITY: usize = 1024;

/// Request context from the edge after authenticating a live web session and
/// authorizing self-service enrollment. Both fields must come from that same
/// request's authentication result, never its body or a cached decision.
#[derive(Clone, Copy)]
pub struct EnrollmentSession<'a> {
    /// The authenticated session selector, not a bearer.
    pub id: WebSessionId,
    /// Live owner of the authenticated session.
    pub account: &'a User,
}

/// Public selector for a draft, not proof of ownership. It distinguishes
/// successive drafts from the same session.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TotpDraftId([u8; 16]);

impl TotpDraftId {
    /// Wraps the public selector from the confirmation form.
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Public bytes to pass back with the confirmation code.
    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

#[derive(Default)]
pub(super) struct Drafts(Mutex<BTreeMap<WebSessionId, Draft>>);

struct Draft {
    id: TotpDraftId,
    owner: UserId,
    auth_version: u64,
    wall_expiry: Timestamp,
    deadline: u64,
    secret: EncryptedTotpSecret,
}

impl Draft {
    fn is_live(&self, now: Timestamp, elapsed: u64) -> bool {
        now < self.wall_expiry && elapsed < self.deadline
    }
}

impl TotpService {
    /// Creates a five-minute draft, replacing any prior draft for the same
    /// session. A full store refuses new sessions rather than evicting other
    /// owners' live drafts. A disabled account gets no draft. Reveal
    /// provisioning only to this session. The runtime must share its
    /// monotonic clock origin with the database writer.
    pub fn begin_enrollment(
        &self,
        session: EnrollmentSession<'_>,
        issuer: &str,
        runtime: &(impl Clock + Rng + ?Sized),
    ) -> Result<Option<(TotpDraftId, TotpProvisioning)>, TotpError> {
        if session.account.status != AccountStatus::Enabled {
            return Ok(None);
        }
        let (secret, provisioning) = self.prepare_provisioning(session.account, issuer, runtime)?;
        let mut bytes = [0; 16];
        runtime.fill_bytes(&mut bytes).map_err(TotpError::Entropy)?;
        let id = TotpDraftId::from_bytes(bytes);
        let mut drafts = self.drafts.0.lock().map_err(|_| TotpError::DraftStore)?;
        let now = runtime.now();
        let elapsed = runtime.monotonic_micros();
        drafts.retain(|_, draft| draft.is_live(now, elapsed));
        if drafts.len() >= DRAFT_CAPACITY && !drafts.contains_key(&session.id) {
            return Err(TotpError::DraftCapacity);
        }
        let wall_expiry = now
            .as_unix_micros()
            .checked_add(DRAFT_TTL_MICROS.cast_signed())
            .map(Timestamp::from_unix_micros)
            .ok_or(TotpError::Clock)?;
        let deadline = elapsed
            .checked_add(DRAFT_TTL_MICROS)
            .ok_or(TotpError::Clock)?;
        drafts.insert(
            session.id,
            Draft {
                id,
                owner: session.account.id,
                auth_version: session.account.auth_version,
                wall_expiry,
                deadline,
                secret,
            },
        );
        Ok(Some((id, provisioning)))
    }

    /// Takes the matching draft before checking its code in the current
    /// 30-second step or writing, so simultaneous
    /// confirmations cannot prepare separate issuances. Any attempt that takes
    /// a draft invalidates it, even on a bad code, cancellation or write error.
    /// Only a committed enrollment can return recovery plaintext.
    ///
    /// `None` covers missing, expired, stale and rejected confirmations. The
    /// writer rechecks the account version, session liveness and both time
    /// limits. The runtime must share its monotonic clock origin with the
    /// writer and the runtime used to open the draft.
    pub async fn confirm_enrollment(
        &self,
        db: &impl Db,
        request: Request,
        session: EnrollmentSession<'_>,
        id: TotpDraftId,
        code: &str,
        runtime: &(impl Clock + Rng + ?Sized),
    ) -> Result<Option<RecoveryCodes>, TotpError> {
        let draft = {
            let mut drafts = self.drafts.0.lock().map_err(|_| TotpError::DraftStore)?;
            let Entry::Occupied(entry) = drafts.entry(session.id) else {
                return Ok(None);
            };
            let draft = entry.get();
            if draft.id != id
                || draft.owner != session.account.id
                || draft.auth_version != session.account.auth_version
            {
                return Ok(None);
            }
            entry.remove()
        };
        let now = runtime.now();
        if !draft.is_live(now, runtime.monotonic_micros())
            || session.account.status != AccountStatus::Enabled
        {
            return Ok(None);
        }
        let totp = profile(self.open(draft.owner, &draft.secret)?)
            .with_skew(0)
            .build()
            .expect("fixed TOTP profile with a 20-byte seed");
        let Some(mut step) = verified_step(&totp, code, now)? else {
            return Ok(None);
        };
        step.expires_at = step.expires_at.min(draft.wall_expiry);
        let (recovery_codes, issuance) = mint_recovery_codes(draft.owner, now, runtime)?;
        let mutation = Mutation {
            request,
            actor: Actor::User { user: draft.owner },
        };
        match db
            .enroll_totp(
                mutation,
                draft.owner,
                draft.auth_version,
                TotpEnrollment {
                    session: session.id,
                    monotonic_deadline: draft.deadline,
                    secret: draft.secret,
                    confirmed_step: step,
                    recovery_codes,
                },
            )
            .await
        {
            Ok(_) => Ok(Some(issuance)),
            Err(DbError::AuthenticationRejected | DbError::Conflict | DbError::NotFound) => {
                Ok(None)
            }
            Err(error) => Err(TotpError::Database(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use braid_rt::{Duration, Runtime};
    use rt_sim::{Simulation, Step};

    #[test]
    fn full_store_preserves_other_sessions_and_reclaims_expired_drafts() {
        let mut sim = Simulation::new(7);
        let runtime = sim.runtime();
        let now = runtime.now();
        let user = UserId::from_timestamp(now, [1; 10]).unwrap();
        let account = User {
            id: user,
            username: braid_db::LoginKey::new("owner").unwrap(),
            email: None,
            role: braid_db::InstanceRole::Member,
            status: AccountStatus::Enabled,
            auth_version: 1,
        };
        let session = |n: u16| {
            let mut entropy = [0; 10];
            entropy[..2].copy_from_slice(&n.to_be_bytes());
            EnrollmentSession {
                id: WebSessionId::from_timestamp(now, entropy).unwrap(),
                account: &account,
            }
        };
        let service = TotpService::new(&[9; 32]);
        let capacity = u16::try_from(DRAFT_CAPACITY).unwrap();
        for n in 0..capacity {
            service.drafts.0.lock().unwrap().insert(
                session(n).id,
                Draft {
                    id: TotpDraftId::from_bytes([n as u8; 16]),
                    owner: user,
                    auth_version: 1,
                    wall_expiry: Timestamp::from_unix_micros(DRAFT_TTL_MICROS.cast_signed()),
                    deadline: DRAFT_TTL_MICROS,
                    secret: EncryptedTotpSecret::from_ciphertext(Vec::new()),
                },
            );
        }
        assert!(matches!(
            service.begin_enrollment(session(capacity), "Braid", &runtime),
            Err(TotpError::DraftCapacity)
        ));
        assert!(
            service
                .begin_enrollment(session(0), "Braid", &runtime)
                .unwrap()
                .is_some()
        );
        assert_eq!(service.drafts.0.lock().unwrap().len(), DRAFT_CAPACITY);
        let timer = runtime.clone();
        runtime.spawn_detached(async move {
            timer.sleep(Duration::from_micros(DRAFT_TTL_MICROS)).await;
        });
        assert_eq!(sim.step(), Step::Polled);
        assert_eq!(sim.step(), Step::AdvancedTime);
        // A wall-clock rollback must not extend a draft's process-local TTL.
        sim.jump_wall(-DRAFT_TTL_MICROS.cast_signed());
        assert_eq!(runtime.now(), now);
        assert!(
            service
                .begin_enrollment(session(capacity), "Braid", &runtime)
                .unwrap()
                .is_some()
        );
        assert_eq!(service.drafts.0.lock().unwrap().len(), 1);
    }
}
