//! M0 database port. No SQL, executor, credential verifier or authorization
//! decision belongs in this crate.

mod identity;
mod records;

pub use identity::*;
pub use records::*;

use braid_types::{Timestamp, UserId, WebSessionId};

/// Transactional storage for the M0 domain.
///
/// Each operation observes one database snapshot. A domain write commits its
/// state changes, applicable audit entry and outbox event together. Success is
/// returned only after commit. Definitive errors leave all three unchanged.
/// Cancellation or [`DbError::CommitUnknown`] may leave a committed operation
/// with no reply, so callers must reconcile before retrying.
///
/// All web session grants use [`WebSession::for_grant`] for the 30-day expiry.
/// A normal sign-in records the newly authenticated user as actor. First
/// admin claim records an anonymous actor and the new admin as the target.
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

    /// Replaces the setup token digest on each unclaimed boot and records its
    /// audit and outbox rows. The boot service generates a fresh token and may
    /// publish it only after this returns success. The adapter records
    /// `Actor::Braid` with the settings component, never a sentinel user.
    /// Returns `Conflict` if already claimed; leaves the token unchanged.
    fn rotate_setup_token(
        &self,
        request: Request,
        hash: SetupTokenHash,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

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
        now: Timestamp,
    ) -> impl Future<Output = Result<PasswordStatus, DbError>> + Send;

    /// Applies [`PasswordThrottle::after_failure`] to the current pair and
    /// commits the result, anonymous denial audit and outbox row together,
    /// including for unknown logins. A fifth failure commits the pause as a
    /// successful write returning `Paused`. An already-paused pair returns
    /// `PasswordPaused` without extending its pause or appending another event.
    fn record_password_failure(
        &self,
        request: Request,
        attempt: PasswordAttempt,
    ) -> impl Future<Output = Result<Committed<PasswordStatus>, DbError>> + Send;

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
    /// Returns `NotFound` for a missing user, `Conflict` for a disabled user,
    /// existing enrollment or stale version, and `InvalidInput` for an empty
    /// or duplicate recovery set. Compare recovery digests in constant time.
    fn enroll_totp(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        enrollment: TotpEnrollment,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Removes TOTP, its replay marker and all recovery codes, advances the
    /// auth version and writes audit and outbox rows. Returns `NotFound` for a
    /// missing user or enrollment and `Conflict` for stale version.
    fn remove_totp(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Grants a web session only for a verified password on an account
    /// without TOTP. All password grants recheck the enabled account, matching
    /// login, auth version, proof expiry and pair throttle at the supplied
    /// time. The caller verifies the proof is bound to the current source.
    /// Each successful grant clears only that pair's failures, writes a
    /// session expiring in 30 days, and records sign-in audit and outbox rows
    /// in one transaction. Returns `AuthenticationRejected` for invalid
    /// proofs or required MFA, `PasswordPaused` for active lockout, and
    /// `Conflict` for a duplicate session ID.
    fn create_web_session(
        &self,
        request: Request,
        password: PasswordProof,
        session: NewWebSession,
    ) -> impl Future<Output = Result<Committed<WebSession>, DbError>> + Send;

    /// Applies the same password grant checks as [`Db::create_web_session`],
    /// but requires an enrolled TOTP factor and a time step verified by the
    /// service against that enrollment at `request.now`. The step must be
    /// strictly newer than the stored step. Advancing the step, granting a
    /// session, clearing the throttle, and adding audit and outbox rows are
    /// indivisible; a failed grant does not spend the step. A missing
    /// enrollment or replay returns `AuthenticationRejected`. As with any
    /// password grant, the shared checks can return `PasswordPaused` for an
    /// active lockout or `Conflict` for a duplicate session ID.
    ///
    /// There is no AD-5 check-only or consume-only form:
    /// ```compile_fail,E0061
    /// use braid_db::{Db, PasswordProof, Request};
    /// fn ad_5_consume_without_grant(db: &impl Db, request: Request, proof: PasswordProof) {
    ///     let _result = db.redeem_totp_step(request, proof, 58);
    /// }
    /// ```
    fn redeem_totp_step(
        &self,
        request: Request,
        password: PasswordProof,
        verified_step: u64,
        session: NewWebSession,
    ) -> impl Future<Output = Result<Committed<WebSession>, DbError>> + Send;

    /// Applies the same password grant checks as [`Db::create_web_session`],
    /// but requires a recovery digest from the live enrollment. Finds the
    /// matching unspent digest with constant-time comparisons, spends it,
    /// grants a session, clears the throttle and adds audit and outbox rows in
    /// one transaction. An absent or spent code returns
    /// `AuthenticationRejected`; no code is spent on grant failure. The shared
    /// checks can return `PasswordPaused` or `Conflict` as in a password grant.
    ///
    /// ```compile_fail,E0061
    /// use braid_db::{Db, PasswordProof, RecoveryCodeHash, Request};
    /// fn ad_5_consume_without_grant(
    ///     db: &impl Db, request: Request, proof: PasswordProof, code: RecoveryCodeHash,
    /// ) {
    ///     let _result = db.redeem_recovery_code(request, proof, code);
    /// }
    /// ```
    fn redeem_recovery_code(
        &self,
        request: Request,
        password: PasswordProof,
        code: RecoveryCodeHash,
        session: NewWebSession,
    ) -> impl Future<Output = Result<Committed<WebSession>, DbError>> + Send;

    /// Registers a verified credential for the enabled user, advancing the
    /// auth version and writing audit and outbox rows. The caller verifies
    /// registration against a fresh challenge bound to the user and expected
    /// auth version. Advancing that version prevents reuse of the registration
    /// challenge. Missing user is `NotFound`; disabled user, stale version or
    /// duplicate credential ID (even under a different user) is `Conflict`.
    fn register_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        key: PasskeyId,
        state: PasskeyState,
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
    ) -> impl Future<Output = Result<Page<Passkey, PasskeyId>, DbError>> + Send;

    /// Grants a passkey-only session. Checks live owner, enabled state,
    /// account and key versions, and challenge expiry. Consumes the challenge
    /// even for authenticators without a signature counter. Consumption,
    /// credential state/version update, session grant, audit and outbox commit
    /// together. A previously consumed, expired or stale assertion returns
    /// `AuthenticationRejected`; duplicate session IDs return `Conflict`.
    /// Consumed challenges must remain spent even if the wall clock steps
    /// backward (for example, prune only behind a persisted expiry floor).
    fn use_passkey(
        &self,
        request: Request,
        proof: PasskeyProof,
        session: NewWebSession,
    ) -> impl Future<Output = Result<Committed<WebSession>, DbError>> + Send;

    /// Authenticates a cookie in one read snapshot: load by session selector,
    /// compare its digest in constant time, and resolve the live account and
    /// role. Missing, wrong, revoked, expired and disabled all return `None`.
    /// Storage errors are distinct and must fail closed.
    fn lookup_web_session(
        &self,
        id: WebSessionId,
        hash: &WebSessionHash,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<User>, DbError>> + Send;

    /// Lists a user's live web sessions in ascending session ID order without
    /// digests. An unknown user returns `NotFound`. Expired or revoked sessions
    /// and sessions under other accounts are never returned.
    fn list_web_sessions(
        &self,
        user: UserId,
        now: Timestamp,
        page: PageRequest<WebSessionId>,
    ) -> impl Future<Output = Result<Page<WebSession, WebSessionId>, DbError>> + Send;

    /// Revokes a web session under its user and records audit and outbox rows
    /// together. Missing, already revoked and wrong-user sessions all return
    /// `NotFound`.
    fn revoke_web_session(
        &self,
        mutation: Mutation,
        user: UserId,
        session: WebSessionId,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Reads the audit trail in ascending sequence order from one snapshot.
    /// Audit retention is independent of outbox replay retention. An empty
    /// page is distinct from a storage failure.
    fn list_audit(
        &self,
        page: PageRequest<OutboxSeq>,
    ) -> impl Future<Output = Result<Page<AuditEntry, OutboxSeq>, DbError>> + Send;

    /// Commits a standalone instance invalidation event with its causing
    /// actor. This is not a way to attach an effect to an already committed
    /// domain write. A failed append publishes no event or position.
    fn append_outbox(
        &self,
        mutation: Mutation,
    ) -> impl Future<Output = Result<Committed<()>, DbError>> + Send;

    /// Replays committed events in ascending instance sequence, strictly
    /// after the supplied cursor. Sequence numbers increase in commit order
    /// and are never reused. Returns `CursorExpired` instead of a partial
    /// replay when the cursor precedes the end of the pruned prefix; refetch
    /// state before replaying from the returned head. Returns `InvalidCursor`
    /// for a cursor ahead of the log. A cursor at the last pruned position is
    /// still replayable. Consumers checkpoint the last processed sequence even
    /// when `Page::next` is absent.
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

    /// Reads the current instance addresses and version. `None` means no
    /// settings have been saved, not a storage failure.
    fn instance_settings(
        &self,
    ) -> impl Future<Output = Result<Option<Versioned<InstanceSettings>>, DbError>> + Send;

    /// Saves instance addresses with an expected version (`None` for initial
    /// creation), writes audit and outbox rows and returns the new version.
    /// A stale expectation returns `Conflict` without changing settings.
    fn set_instance_settings(
        &self,
        mutation: Mutation,
        expected: Option<u64>,
        settings: InstanceSettings,
    ) -> impl Future<Output = Result<Committed<u64>, DbError>> + Send;

    /// Reads the value and version for a known flag name. `None` means no
    /// stored override; a read failure must not become the default.
    fn feature_flag(
        &self,
        name: &str,
    ) -> impl Future<Output = Result<Option<Versioned<bool>>, DbError>> + Send;

    /// Saves a feature flag with an expected version (`None` for initial
    /// creation) and records the change in audit and outbox rows. Returns the
    /// new version or `Conflict` if the expectation is stale.
    fn set_feature_flag(
        &self,
        mutation: Mutation,
        name: &str,
        expected: Option<u64>,
        value: bool,
    ) -> impl Future<Output = Result<Committed<u64>, DbError>> + Send;

    /// Reads the latest fully applied schema version (`0` if none have been
    /// applied). Does not migrate. A read failure must never be treated as 0.
    fn schema_version(&self) -> impl Future<Output = Result<u32, DbError>> + Send;
}
