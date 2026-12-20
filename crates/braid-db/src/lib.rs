//! M0 database port. No SQL, executor, credential verifier or authorization
//! decision belongs in this crate.

mod identity;
mod records;

#[cfg(feature = "conformance")]
pub mod conformance;

pub use identity::*;
pub use records::*;

use braid_types::{PendingPasswordId, RecoveryCodeId, Timestamp, UserId, WebSessionId};
pub use braid_types::{
    Versioned,
    flags::{Flag, FlagSnapshot},
};
use std::num::NonZeroU64;

/// Persistence key for a declared flag. Operators must resolve text to a
/// [`Flag`] at the boundary before constructing a key.
///
/// ```compile_fail,E0423
/// use braid_db::FlagKey;
/// let key = FlagKey("undeclared".to_owned());
/// ```
#[cfg_attr(
    not(feature = "conformance"),
    doc = "
The fixture constructor is not available without the conformance feature.

```compile_fail,E0432
use braid_db::conformance::fixture_flag;
let key = fixture_flag(\"undeclared\");
```"
)]
#[derive(Debug)]
pub struct FlagKey(String);

impl FlagKey {
    /// The name used in storage, audit and outbox records.
    pub fn name(&self) -> &str {
        &self.0
    }

    /// Consumes the key to preserve its name in a durable record.
    pub fn into_name(self) -> String {
        self.0
    }
}

impl From<Flag> for FlagKey {
    fn from(flag: Flag) -> Self {
        Self(flag.spec().name.to_owned())
    }
}

/// Transactional storage for the M0 domain.
///
/// Each operation observes one database snapshot. A domain write commits its
/// state changes, applicable audit entry and outbox event together. Success is
/// returned only after commit. Definitive errors leave all three unchanged.
/// Cancellation or [`DbError::CommitUnknown`] may leave a committed operation
/// with no reply, so callers must reconcile before retrying.
///
/// At commit time, the adapter samples its injected `braid_rt::Clock` inside
/// the writer, after any queue wait and before checking mutable preconditions.
/// Use that wall sample for expiry, TOTP windows, throttles, grants and audit
/// timestamps. Operations with a process-local deadline also sample the same
/// clock's monotonic time inside the writer. With group commit this is the
/// operation's execution time, not the end of the outer fsync. Time-sensitive
/// reads use the adapter clock while reading their snapshot, not a timestamp
/// supplied by a handler.
///
/// All web session grants use [`WebSession::for_grant`] for the 30-day expiry.
/// A normal sign-in records the newly authenticated user as actor. First
/// admin claim records an anonymous actor and the new admin as the target.
/// A denied session grant is a committed result: append an anonymous
/// `SignInDenied` audit entry with result `Denied` and its outbox row, without
/// changing credentials, throttles, or sessions. This includes verification
/// rejected by the service as well as stale, expired, disabled or replayed
/// credentials rejected by the writer. If the audit or outbox write fails,
/// roll back and return a storage error instead of a committed outcome.
///
/// The service authenticates, authorizes via `authz::decide`, and does slow
/// verification outside the transaction. The adapter rechecks each operation's
/// mutable preconditions inside the transaction. These methods are internal:
/// an account ID is not authority, a loaded record is not a permission
/// decision, and outbox rows must be authorized at delivery. Repository-owned
/// loaders added later must take their parent keys.
///
/// Like `braid_rt::Runtime`, the port uses static dispatch and does not
/// mandate boxing futures or a particular executor.
pub trait Db: Send + Sync {
    /// Reads whether the instance has already been claimed. This snapshot is
    /// advisory; rotation and first-admin creation check again in the writer.
    /// A read failure is not an unclaimed instance.
    fn is_claimed(&self) -> impl Future<Output = Result<bool, DbError>> + Send;

    /// Replaces the setup token digest and metadata atomically on each
    /// unclaimed boot. Rotation revokes the previous token in the same commit
    /// as the audit and outbox rows. The boot service generates a fresh token
    /// and may publish it only after this returns success. The adapter records
    /// `Actor::Braid` with the settings component, never a sentinel user.
    /// Returns `Conflict` if already claimed; leaves the token unchanged.
    fn rotate_setup_token(
        &self,
        request: Request,
        issued: IssuedCredential<SetupTokenHash>,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Reads the current setup token's metadata, or `None` before rotation or
    /// after claim. Only local operator tooling may call this; never expose
    /// this projection through the public setup route.
    fn setup_token_metadata(
        &self,
    ) -> impl Future<Output = Result<Option<SetupTokenMetadata>, DbError>> + Send;

    /// Checks the setup token digest in constant time on one read snapshot,
    /// before the service prepares the password hash. Returns `NotFound`
    /// if the instance is claimed, or `AuthenticationRejected` if there is
    /// no current match. The check neither consumes nor exposes the token.
    /// The claim writer must independently recheck both conditions.
    fn check_setup_token(
        &self,
        presented: &SetupTokenHash,
    ) -> impl Future<Output = Result<(), DbError>> + Send;

    /// Claims an instance with no accounts. Checks the current setup digest in
    /// constant time, consumes it, creates the enabled admin, grants the web
    /// session and records the audit and outbox rows in one transaction.
    /// A missing, stale or spent token or existing account returns
    /// `AuthenticationRejected`. ID conflicts return `Conflict` without
    /// spending the token.
    fn create_first_admin(
        &self,
        request: Request,
        token: SetupTokenHash,
        user: NewUser,
        session: NewWebSession,
    ) -> impl Future<Output = Result<Committed<WebSession>, DbError>> + Send;

    /// Provisions an enabled member with its password, audit and outbox rows.
    /// Returns `Conflict` on an unclaimed instance or duplicate ID or login
    /// key. Usernames and email aliases share one lookup namespace, so keys
    /// belonging to different accounts cannot collide across either field.
    fn create_user(
        &self,
        mutation: Mutation,
        user: NewUser,
    ) -> impl Future<Output = Result<Committed<User>, DbError>> + Send;

    /// Issues a single-use member invite from an authorized administrator on a
    /// claimed instance. Stores its selector, digest, display hint and expiry,
    /// plus audit and outbox rows in the same commit. The instance owns the
    /// invite; the issuing actor is recorded in audit.
    /// The service sends the link only after success. Returns `Conflict` for
    /// an unclaimed instance or duplicate selector, and `InvalidInput` if
    /// expiry is not strictly after the writer's operation time.
    fn issue_invite(
        &self,
        mutation: Mutation,
        selector: InviteSelector,
        issued: IssuedCredential<InviteTokenHash>,
        expires_at: Timestamp,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Lists the instance's live invites in selector order for an authorized
    /// administrator. No result contains a bearer or digest.
    fn list_invites(
        &self,
        page: PageRequest<InviteSelector>,
    ) -> impl Future<Output = Result<Page<InviteMetadata, InviteSelector>, DbError>> + Send;

    /// Revokes a live instance invite and records audit and outbox rows in the
    /// same transaction. Unknown, expired or terminal invites return
    /// `NotFound`. The selector remains reserved, as on redemption.
    fn revoke_invite(
        &self,
        mutation: Mutation,
        selector: InviteSelector,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Loads the invite by its public selector and checks the presented digest
    /// in constant time. Spending it, creating an enabled member (never an
    /// admin), and writing anonymous redemption audit and outbox rows are
    /// one transaction. Unknown, spent, revoked, wrong-digest or expired invites (at
    /// or past expiry at operation time) return `AuthenticationRejected`. User
    /// ID or login collisions return `Conflict` without spending the invite.
    ///
    /// There is no AD-5 consume-only form:
    /// ```compile_fail,E0061
    /// use braid_db::{Db, InviteSelector, InviteTokenHash, Request};
    /// fn ad_5_spend_without_user(
    ///     db: &impl Db, request: Request, selector: InviteSelector, token: InviteTokenHash,
    /// ) {
    ///     let _result = db.redeem_invite(request, selector, token);
    /// }
    /// ```
    fn redeem_invite(
        &self,
        request: Request,
        selector: InviteSelector,
        hash: InviteTokenHash,
        user: NewUser,
    ) -> impl Future<Output = Result<Committed<User>, DbError>> + Send;

    /// Disables an enabled account, invalidates pending proofs by changing the
    /// auth version, revokes all of its web sessions, and writes audit and
    /// outbox rows atomically. Unknown accounts return `NotFound`; an already
    /// disabled account returns `Conflict`. No sign-in operation enables users.
    fn disable_user(
        &self,
        mutation: Mutation,
        user: UserId,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Reads a password and optional TOTP snapshot for a normalized username or
    /// email. `None` means no matching account, not an unavailable store.
    /// Internally the snapshot includes disabled accounts but never grants
    /// access. The sign-in edge must not disclose account existence or status.
    fn lookup_login(
        &self,
        login: &LoginKey,
    ) -> impl Future<Output = Result<Option<Login>, DbError>> + Send;

    /// Reads the throttle bucket for a login and source. Absence means five
    /// attempts remain. A storage failure must not be treated as absence.
    fn password_status(
        &self,
        attempt: &PasswordAttempt,
    ) -> impl Future<Output = Result<PasswordStatus, DbError>> + Send;

    /// Applies [`PasswordThrottle::after_failure`] to the current pair and
    /// commits the result, anonymous denial audit and outbox row together,
    /// including for unknown logins. A fifth failure commits the pause as a
    /// successful write returning `Paused`, with a distinct `LockedOut` audit
    /// result and an opaque ID stable for the lifetime of the throttle bucket.
    /// For an already-paused pair,
    /// commit the denial audit and outbox row and return the existing
    /// `Paused` status without extending the pause.
    fn record_password_failure(
        &self,
        request: Request,
        attempt: PasswordAttempt,
    ) -> impl Future<Output = Result<Committed<PasswordStatus>, DbError>> + Send;

    /// Records a password sign-in denied without verifying the password,
    /// such as a request rejected on an observed pair pause. Commits an
    /// anonymous `SignInDenied(SignInMethod::Password)` audit entry with
    /// result `Denied` and its outbox row. Does not change throttles,
    /// credentials or account state. There is no pause recheck, even if
    /// the observed pause expires before the write.
    fn record_password_denial(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Records a pending password sign-in under a public continuation selector.
    /// Rechecks live account status, login ownership, auth version, proof
    /// expiry and pair throttle in the writer. The caller binds the proof to
    /// the trusted source address. The pending row carries the proof and
    /// uses its exclusive expiry.
    ///
    /// On success, insert the row and anonymous `PasswordAccepted` audit and
    /// outbox rows atomically. The result is pending regardless of enrollment.
    /// It cannot authenticate a request and cannot be listed as a web
    /// session. Do not change account state or clear pair failures.
    ///
    /// A stale, disabled, expired or mismatched proof commits `Rejected`; a
    /// live pair pause commits `PasswordPaused`. Both record anonymous
    /// `SignInDenied(SignInMethod::Password)` audit and outbox rows without
    /// modifying the pair or recording a pending proof.
    ///
    /// With a valid proof, a selector or digest already reserved by an
    /// unexpired row returns `Conflict`. An expired row reserves neither,
    /// even if cleanup has not removed it. Replacement commits with the new
    /// proof and its audit and outbox rows.
    ///
    /// Only [`Db::complete_password_sign_in`] may grant a session using this
    /// continuation.
    fn begin_password_sign_in(
        &self,
        request: Request,
        proof: PasswordProof,
        pending: NewPendingPassword,
    ) -> impl Future<Output = Result<Committed<PasswordStart>, DbError>> + Send;

    /// Reads the context for verifying MFA in one snapshot. Checks the
    /// selector, digest in constant time, trusted source, expiry, liveness,
    /// login ownership, account, auth version and pair throttle. Returns
    /// `None` on any rejection, including a pause. Does not consume the
    /// continuation or authorize a session.
    fn lookup_pending_password(
        &self,
        presented: &PendingPasswordPresentation,
    ) -> impl Future<Output = Result<Option<PendingPasswordContext>, DbError>> + Send;

    /// Lists the owner's unexpired, unrevoked continuations for their current
    /// authentication configuration in selector order. A temporary throttle
    /// does not hide a pending row. An unknown owner returns `NotFound`.
    fn list_pending_passwords(
        &self,
        owner: UserId,
        page: PageRequest<PendingPasswordId>,
    ) -> impl Future<Output = Result<Page<PendingPasswordMetadata, PendingPasswordId>, DbError>> + Send;

    /// Revokes a pending sign-in and records audit and outbox rows in the same
    /// transaction. Missing, wrong-owner, spent, revoked and expired rows
    /// return `NotFound` without audit or outbox effects. A row is expired
    /// at or after its deadline on the writer's clock, even if cleanup has
    /// not removed it. Does not change the throttle or account version.
    fn revoke_pending_password(
        &self,
        mutation: Mutation,
        owner: UserId,
        id: PendingPasswordId,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Replaces the password, advances the auth version and records the audit
    /// and outbox rows. Does not enable an account. A missing account is
    /// `NotFound`; a stale expected version is `Conflict`.
    fn set_password(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        password: PasswordHash,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Enrolls TOTP with the confirmation step already spent, installs the
    /// recovery set, advances the auth version and adds audit and outbox rows.
    /// Rechecks both the confirmation step's wall window and the draft's
    /// monotonic deadline after queueing. The draft deadline must use the
    /// writer's process-local clock origin. Rechecks that the same authenticated
    /// session belongs to the user and is still unrevoked and unexpired.
    /// Returns `AuthenticationRejected` on a failed time or session check,
    /// `NotFound` for a missing user, `Conflict` for a disabled user, existing
    /// enrollment or stale version, and `InvalidInput` for an empty recovery
    /// set or duplicate recovery IDs or digests. Compare recovery digests in
    /// constant time.
    fn enroll_totp(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        enrollment: TotpEnrollment,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Lists unspent, unrevoked recovery codes in identifier order under the
    /// owner. An unknown owner returns `NotFound`; no enrollment is an empty page.
    fn list_recovery_codes(
        &self,
        owner: UserId,
        page: PageRequest<RecoveryCodeId>,
    ) -> impl Future<Output = Result<Page<RecoveryCodeMetadata, RecoveryCodeId>, DbError>> + Send;

    /// Revokes one recovery code without removing TOTP or affecting other
    /// codes. Persists the change with audit and outbox rows. Missing,
    /// wrong-owner and terminal codes return `NotFound`.
    fn revoke_recovery_code(
        &self,
        mutation: Mutation,
        owner: UserId,
        id: RecoveryCodeId,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Checks and spends a fresh factor from the same live enrollment before
    /// removing TOTP and its recovery set, advancing the auth version, and
    /// writing audit and outbox rows in one transaction. The TOTP step must
    /// still be within its window and newer than the last spent step, or the
    /// recovery digest must match an unspent code in constant time. There is
    /// no factor spend on rollback.
    /// Returns `NotFound` for a missing user or enrollment, `Conflict` for
    /// stale version, and `AuthenticationRejected` for a disabled account or
    /// absent, expired or spent factor.
    ///
    /// ```compile_fail,E0061
    /// use braid_db::{Db, Mutation};
    /// use braid_types::UserId;
    /// fn remove_without_fresh_factor(db: &impl Db, mutation: Mutation, user: UserId) {
    ///     let _result = db.remove_totp(mutation, user, 1);
    /// }
    /// ```
    fn remove_totp(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        proof: TotpRemovalProof,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Completes password sign-in only with a live pending credential. The
    /// writer independently checks the same conditions as
    /// [`Db::lookup_pending_password`] and requires a factor if TOTP is
    /// enrolled. A TOTP step must match the enrolled subject and version, be
    /// inside its acceptance window and be newer than the stored step.
    /// Compare recovery codes in constant time against the live enrollment.
    ///
    /// Success consumes the continuation and any required factor, grants a
    /// 30-day session with the continuation's verified source address, clears
    /// only that pair's throttle and commits audit and outbox together.
    /// An invalid or spent credential commits an anonymous
    /// `Rejected`; a paused pair with an otherwise current continuation
    /// commits `PasswordPaused`. A service-side `Rejected` attempt records a
    /// password denial. Denials, duplicate session IDs (`Conflict`) and
    /// rolled-back writes do not consume credentials or change the throttle.
    ///
    /// There is no AD-5 consume-only form or password-proof bypass:
    /// ```compile_fail,E0063
    /// use braid_db::{Db, PasswordCompletion, Request, SignInAttempt};
    /// fn ad_5_consume_without_grant(db: &impl Db, request: Request, proof: PasswordCompletion) {
    ///     let _result = db.complete_password_sign_in(request, SignInAttempt::Prepared { proof });
    /// }
    /// ```
    ///
    /// ```compile_fail,E0308
    /// use braid_db::{Db, NewWebSession, PasswordProof, Request, SignInAttempt};
    /// fn bare_password_proof(db: &impl Db, request: Request, proof: PasswordProof, session: NewWebSession) {
    ///     let _result = db.complete_password_sign_in(
    ///         request, SignInAttempt::Prepared { proof, session },
    ///     );
    /// }
    /// ```
    fn complete_password_sign_in(
        &self,
        request: Request,
        attempt: SignInAttempt<PasswordCompletion>,
    ) -> impl Future<Output = Result<Committed<SignInOutcome>, DbError>> + Send;

    /// Registers a verified credential for the enabled user, advancing the
    /// auth version and writing audit and outbox rows. The caller verifies
    /// registration against a fresh challenge bound to the user and expected
    /// auth version. Advancing that version prevents reuse of the registration
    /// challenge. Rechecks that the initiating session belongs to the user
    /// and is still live, and that neither the monotonic nor wall deadline
    /// has elapsed. Either check failing is `AuthenticationRejected`.
    /// Missing user is `NotFound`; disabled user,
    /// stale version or duplicate credential ID (even under a different user)
    /// is `Conflict`.
    fn register_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        registration: PasskeyRegistration,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Changes the label of a passkey under its owner, recording audit and
    /// outbox rows without changing the credential's authentication version.
    /// A missing or wrong-owner key returns `NotFound`.
    fn rename_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        key: &PasskeyId,
        name: PasskeyName,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Removes a passkey under its owner, advances the auth version and adds
    /// audit and outbox rows. A missing or wrong-owner key returns `NotFound`.
    fn remove_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        key: &PasskeyId,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Reads a single credential snapshot for verification. A missing user or
    /// missing or wrong-owner credential returns `None`, not a storage error.
    fn get_passkey(
        &self,
        user: UserId,
        key: &PasskeyId,
    ) -> impl Future<Output = Result<Option<Passkey>, DbError>> + Send;

    /// Lists a user's passkeys in ascending credential ID order. An unknown
    /// user returns `NotFound`. No result may contain another user's passkey.
    fn list_passkeys(
        &self,
        user: UserId,
        page: PageRequest<PasskeyId>,
    ) -> impl Future<Output = Result<Page<PasskeyMetadata, PasskeyId>, DbError>> + Send;

    /// Grants a passkey-only session. Checks live owner, enabled state,
    /// account and key versions, and both challenge deadlines. Consumes the challenge
    /// even for authenticators without a signature counter. Consumption,
    /// credential state/version update, session grant, audit and outbox commit
    /// together. An invalid, previously consumed, expired or stale assertion
    /// commits `Rejected`; duplicate session IDs return `Conflict`.
    /// Consumed challenges must remain spent even if the wall clock steps
    /// backward (for example, prune only behind a persisted expiry floor).
    fn use_passkey(
        &self,
        request: Request,
        attempt: SignInAttempt<PasskeyProof>,
    ) -> impl Future<Output = Result<Committed<SignInOutcome>, DbError>> + Send;

    /// Records an anonymous, denied passkey sign-in after the verifier checked
    /// a valid signature with a non-increasing counter. Changes no credential,
    /// challenge or session state.
    fn record_passkey_counter_regression(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Authenticates a cookie in one read snapshot: load by session selector,
    /// compare its digest in constant time, and resolve the live account and
    /// role. Missing, wrong, revoked, expired and disabled all return `None`.
    /// Storage errors are distinct and must fail closed. On a successful
    /// lookup, skip the writer unless activity is due. Persist only a newer
    /// observation for a still-live session and enabled owner. Activity never
    /// extends expiry and does not create audit or outbox rows.
    fn lookup_web_session(
        &self,
        id: WebSessionId,
        hash: &WebSessionHash,
    ) -> impl Future<Output = Result<Option<User>, DbError>> + Send {
        self.lookup_web_session_with_activity(id, hash, WebSessionActivity::Record)
    }

    /// Authenticates as `lookup_web_session`, but allows the ingress to avoid
    /// recording activity for a request that failed CSRF verification.
    fn lookup_web_session_with_activity(
        &self,
        id: WebSessionId,
        hash: &WebSessionHash,
        activity: WebSessionActivity,
    ) -> impl Future<Output = Result<Option<User>, DbError>> + Send;

    /// Lists a user's live web sessions in ascending session ID order without
    /// digests. An unknown user returns `NotFound`. Expired or revoked sessions
    /// and sessions under other accounts are never returned. The caller
    /// supplies its authenticated user ID, never one from the request.
    fn list_web_sessions(
        &self,
        user: UserId,
        page: PageRequest<WebSessionId>,
    ) -> impl Future<Output = Result<Page<WebSession, WebSessionId>, DbError>> + Send;

    /// Revokes a web session (which may be `current`) under the user actor.
    /// `current` is the authenticated cookie selector, not request input.
    /// Rechecks that it is live and belongs to the enabled actor when
    /// committing the revocation, audit and outbox rows. Missing, already
    /// revoked and wrong-user targets return `NotFound`. An invalid current
    /// session returns `AuthenticationRejected` before any target lookup.
    fn revoke_web_session(
        &self,
        mutation: Mutation,
        current: WebSessionId,
        session: WebSessionId,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Revokes all other sessions under the user actor, including expired
    /// sessions that were never revoked. Preserves the live `current` session
    /// and rechecks its ownership and the actor's status as for single revoke.
    /// Returns the number revoked and records one audit and outbox pair, even
    /// when there were no other sessions.
    fn revoke_other_web_sessions(
        &self,
        mutation: Mutation,
        current: WebSessionId,
    ) -> impl Future<Output = Result<Committed<u64>, DbError>> + Send;

    /// Reads the audit trail in ascending sequence order from one snapshot.
    /// Audit retention is independent of outbox replay retention. An empty
    /// page is distinct from a storage failure.
    fn list_audit(
        &self,
        page: PageRequest<OutboxSeq>,
    ) -> impl Future<Output = Result<Page<AuditEntry, OutboxSeq>, DbError>> + Send {
        self.list_filtered_audit(page, AuditFilter::default())
    }

    /// Reads matching audit entries in ascending sequence order. Apply all
    /// predicates before the limit and cursor lookahead in one read snapshot.
    fn list_filtered_audit(
        &self,
        page: PageRequest<OutboxSeq>,
        filter: AuditFilter,
    ) -> impl Future<Output = Result<Page<AuditEntry, OutboxSeq>, DbError>> + Send;

    /// Commits a standalone instance invalidation event with its causing
    /// actor. This is not a way to attach an effect to an already committed
    /// domain write. A failed append publishes no event or position.
    fn append_outbox(
        &self,
        mutation: Mutation,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// The latest committed outbox position, independent of retention.
    /// `None` means no event has ever been committed.
    fn outbox_head(&self) -> impl Future<Output = Result<Option<OutboxSeq>, DbError>> + Send;

    /// Replays committed events in ascending instance sequence, strictly
    /// after the supplied cursor. Committed positions start at one, are
    /// gapless in commit order and are never reused. Returns `CursorExpired`
    /// instead of a partial replay when the cursor precedes the end of the
    /// pruned prefix; refetch state before replaying from the returned head.
    /// Returns `InvalidCursor` for a cursor ahead of the log. A cursor at the
    /// last pruned position is still replayable. Consumers checkpoint the last
    /// processed sequence even when `Page::next` is absent.
    fn read_outbox(
        &self,
        page: PageRequest<OutboxSeq>,
    ) -> impl Future<Output = Result<Page<OutboxEvent, OutboxSeq>, DbError>> + Send;

    /// Reads an internal consumer's last durably acknowledged sequence.
    /// `None` means it has never checkpointed; a read failure is distinct.
    fn subscriber_cursor(
        &self,
        subscriber: &SubscriberId,
    ) -> impl Future<Output = Result<Option<OutboxSeq>, DbError>> + Send;

    /// Durably advances a consumer after processing through `through` or
    /// rebuilding through that position. Compare-and-set against `expected`
    /// (including absence); returns `Conflict` for a stale expectation or
    /// regression, and `InvalidCursor` past the committed log. Repeating the
    /// current position with the correct expectation is a no-op. A
    /// checkpoint is delivery bookkeeping, not a domain effect: it emits no
    /// event, which would itself need to be delivered and acknowledged. A
    /// crash before the checkpoint may cause redelivery.
    fn advance_subscriber_cursor(
        &self,
        subscriber: &SubscriberId,
        expected: Option<OutboxSeq>,
        through: OutboxSeq,
    ) -> impl Future<Output = Result<(), DbError>> + Send;

    /// Deletes at most `limit` events from the oldest end of the log. In one
    /// transaction, retain the latest `keep_recent` positions and all events
    /// after any durable subscriber cursor. Supply every configured subscriber
    /// in `required`, including ones that have not checkpointed yet. If any
    /// required cursor is absent or there are no checkpoints, nothing is pruned.
    ///
    /// Returns the new replay floor if it moved. The floor and deletion
    /// commit together, without changing the log head, audit or checkpoints.
    fn prune_outbox(
        &self,
        required: &[SubscriberId],
        keep_recent: NonZeroU64,
        limit: PageLimit,
    ) -> impl Future<Output = Result<Option<OutboxSeq>, DbError>> + Send;

    /// Reads the current instance addresses and version. `None` means no
    /// settings have been saved, not a storage failure.
    fn instance_settings(
        &self,
    ) -> impl Future<Output = Result<Option<Versioned<InstanceSettings>>, DbError>> + Send;

    /// Saves instance addresses from the current browser session. The writer
    /// rechecks that the session belongs to an enabled instance admin. It
    /// compares the expected version (`None` for initial creation), writes
    /// audit and outbox rows and returns the new version in one commit.
    /// A stale expectation returns `Conflict` without changing settings.
    fn set_instance_settings(
        &self,
        mutation: Mutation,
        current: WebSessionId,
        expected: Option<u64>,
        settings: InstanceSettings,
    ) -> impl Future<Output = Result<Committed<u64>, DbError>> + Send;

    /// Reads all declared flags from one committed view. Hold the result
    /// for the whole flag-dependent request or step. Unknown historical
    /// keys are not inputs to decisions; storage errors are not defaults.
    fn flag_snapshot(&self) -> impl Future<Output = Result<FlagSnapshot, DbError>> + Send;

    /// Reads a single stored override. Use [`Self::flag_snapshot`] for
    /// effective values in requests and core steps.
    ///
    /// ```compile_fail,E0308
    /// use braid_db::Db;
    /// async fn raw_flag(db: &impl Db) {
    ///     let _ = db.feature_flag("undeclared").await;
    /// }
    /// ```
    fn feature_flag(
        &self,
        key: FlagKey,
    ) -> impl Future<Output = Result<Option<Versioned<bool>>, DbError>> + Send;

    /// Saves a feature flag with an expected version (`None` for initial
    /// creation) and records the change in audit and outbox rows. Returns the
    /// new version or `Conflict` if the expectation is stale.
    ///
    /// ```compile_fail,E0308
    /// use braid_db::{Db, Mutation};
    /// async fn raw_flag(db: &impl Db, mutation: Mutation) {
    ///     let _ = db.set_feature_flag(mutation, "undeclared", None, true).await;
    /// }
    /// ```
    fn set_feature_flag(
        &self,
        mutation: Mutation,
        key: FlagKey,
        expected: Option<u64>,
        value: bool,
    ) -> impl Future<Output = Result<Committed<u64>, DbError>> + Send;

    /// Reads the latest fully applied schema version (`0` if none have been
    /// applied). Does not migrate. A read failure must never be treated as 0.
    fn schema_version(&self) -> impl Future<Output = Result<u32, DbError>> + Send;
}
