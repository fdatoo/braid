use crate::{SqliteDb, accounts, effects, factors, settings, sign_in};
use braid_db::{
    AuditAction, AuditEntry, AuditFilter, AuditResult, Committed, Db, DbError, FlagKey,
    FlagSnapshot, InstanceSettings, InviteMetadata, InviteSelector, InviteTokenHash,
    IssuedCredential, Login, LoginKey, Mutation, NewPendingPassword, NewUser, NewWebSession,
    OutboxEvent, OutboxSeq, Page, PageLimit, PageRequest, Passkey, PasskeyId, PasskeyMetadata,
    PasskeyName, PasskeyProof, PasskeyRegistration, PasswordAttempt, PasswordCompletion,
    PasswordHash, PasswordProof, PasswordStart, PasswordStatus, PendingPasswordContext,
    PendingPasswordHash, PendingPasswordMetadata, PendingPasswordPresentation,
    RecoveryCodeMetadata, Request, SetupTokenHash, SetupTokenMetadata, SignInAttempt, SignInMethod,
    SignInOutcome, SubscriberId, TotpEnrollment, TotpRemovalProof, User, Versioned, WebSession,
    WebSessionHash,
};
use braid_types::{Actor, PendingPasswordId, RecoveryCodeId, Timestamp, UserId, WebSessionId};

impl Db for SqliteDb {
    async fn is_claimed(&self) -> Result<bool, DbError> {
        self.read(|tx| accounts::is_claimed(tx)).await
    }

    async fn rotate_setup_token(
        &self,
        request: Request,
        issued: IssuedCredential<SetupTokenHash>,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| accounts::rotate_setup_token(tx, now, request, issued))
            .await
    }

    async fn setup_token_metadata(&self) -> Result<Option<SetupTokenMetadata>, DbError> {
        self.read(|tx| accounts::setup_token_metadata(tx)).await
    }

    async fn check_setup_token(&self, presented: &SetupTokenHash) -> Result<(), DbError> {
        let presented = SetupTokenHash::from_bytes(*presented.as_bytes());
        self.read(move |tx| accounts::check_setup_token(tx, &presented))
            .await
    }

    async fn create_first_admin(
        &self,
        request: Request,
        token: SetupTokenHash,
        user: NewUser,
        session: NewWebSession,
    ) -> Result<Committed<WebSession>, DbError> {
        self.write(move |tx, now| {
            accounts::create_first_admin(tx, now, request, token, user, session)
        })
        .await
    }

    async fn create_user(
        &self,
        mutation: Mutation,
        user: NewUser,
    ) -> Result<Committed<User>, DbError> {
        self.write(move |tx, now| accounts::create_user(tx, now, mutation, user))
            .await
    }

    async fn issue_invite(
        &self,
        mutation: Mutation,
        selector: InviteSelector,
        issued: IssuedCredential<InviteTokenHash>,
        expires_at: Timestamp,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| {
            accounts::issue_invite(tx, now, mutation, selector, issued, expires_at)
        })
        .await
    }

    async fn list_invites(
        &self,
        page: PageRequest<InviteSelector>,
    ) -> Result<Page<InviteMetadata, InviteSelector>, DbError> {
        self.read_at(move |tx, now| accounts::list_invites(tx, now, page))
            .await
    }

    async fn revoke_invite(
        &self,
        mutation: Mutation,
        selector: InviteSelector,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| accounts::revoke_invite(tx, now, mutation, selector))
            .await
    }

    async fn redeem_invite(
        &self,
        request: Request,
        selector: InviteSelector,
        hash: InviteTokenHash,
        user: NewUser,
    ) -> Result<Committed<User>, DbError> {
        self.write(move |tx, now| accounts::redeem_invite(tx, now, request, selector, hash, user))
            .await
    }

    async fn disable_user(
        &self,
        mutation: Mutation,
        user: UserId,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| accounts::disable_user(tx, now, mutation, user))
            .await
    }

    async fn lookup_login(&self, login: &LoginKey) -> Result<Option<Login>, DbError> {
        let login = login.clone();
        self.read(move |tx| accounts::lookup_login(tx, &login))
            .await
    }

    async fn password_status(&self, attempt: &PasswordAttempt) -> Result<PasswordStatus, DbError> {
        let attempt = attempt.clone();
        self.read_at(move |tx, now| sign_in::password_status(tx, now, &attempt))
            .await
    }

    async fn record_password_failure(
        &self,
        request: Request,
        attempt: PasswordAttempt,
    ) -> Result<Committed<PasswordStatus>, DbError> {
        self.write(move |tx, now| sign_in::record_password_failure(tx, now, request, attempt))
            .await
    }

    async fn record_password_denial(&self, request: Request) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| {
            sign_in::record_denial(tx, now, request, SignInMethod::Password, ())
        })
        .await
    }

    async fn set_password(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        password: PasswordHash,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| {
            accounts::set_password(tx, now, mutation, user, expected_auth_version, password)
        })
        .await
    }

    async fn begin_password_sign_in(
        &self,
        request: Request,
        proof: PasswordProof,
        pending: NewPendingPassword,
    ) -> Result<Committed<PasswordStart>, DbError> {
        self.write(move |tx, now| sign_in::begin_password_sign_in(tx, now, request, proof, pending))
            .await
    }

    async fn lookup_pending_password(
        &self,
        presented: &PendingPasswordPresentation,
    ) -> Result<Option<PendingPasswordContext>, DbError> {
        let presented = PendingPasswordPresentation {
            id: presented.id,
            hash: PendingPasswordHash::from_bytes(*presented.hash.as_bytes()),
            source: presented.source,
        };
        self.read_at(move |tx, now| sign_in::lookup_pending_password(tx, now, &presented))
            .await
    }

    async fn list_pending_passwords(
        &self,
        owner: UserId,
        page: PageRequest<PendingPasswordId>,
    ) -> Result<Page<PendingPasswordMetadata, PendingPasswordId>, DbError> {
        self.read_at(move |tx, now| sign_in::list_pending_passwords(tx, now, owner, page))
            .await
    }

    async fn revoke_pending_password(
        &self,
        mutation: Mutation,
        owner: UserId,
        id: PendingPasswordId,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| sign_in::revoke_pending_password(tx, now, mutation, owner, id))
            .await
    }

    async fn enroll_totp(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        enrollment: TotpEnrollment,
    ) -> Result<Committed<()>, DbError> {
        let clock = self.clock.clone();
        self.write(move |tx, now| {
            factors::enroll_totp(
                tx,
                now,
                clock.monotonic_micros(),
                mutation,
                user,
                expected_auth_version,
                enrollment,
            )
        })
        .await
    }

    async fn list_recovery_codes(
        &self,
        owner: UserId,
        page: PageRequest<RecoveryCodeId>,
    ) -> Result<Page<RecoveryCodeMetadata, RecoveryCodeId>, DbError> {
        self.read(move |tx| factors::list_recovery_codes(tx, owner, page))
            .await
    }

    async fn revoke_recovery_code(
        &self,
        mutation: Mutation,
        owner: UserId,
        id: RecoveryCodeId,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| factors::revoke_recovery_code(tx, now, mutation, owner, id))
            .await
    }

    async fn remove_totp(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        proof: TotpRemovalProof,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| {
            factors::remove_totp(tx, now, mutation, user, expected_auth_version, proof)
        })
        .await
    }

    async fn complete_password_sign_in(
        &self,
        request: Request,
        attempt: SignInAttempt<PasswordCompletion>,
    ) -> Result<Committed<SignInOutcome>, DbError> {
        self.write(move |tx, now| sign_in::complete_password_sign_in(tx, now, request, attempt))
            .await
    }

    async fn register_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        expected_auth_version: u64,
        registration: PasskeyRegistration,
    ) -> Result<Committed<()>, DbError> {
        let clock = self.clock.clone();
        self.write(move |tx, now| {
            factors::register_passkey(
                tx,
                now,
                clock.monotonic_micros(),
                mutation,
                user,
                expected_auth_version,
                registration,
            )
        })
        .await
    }

    async fn rename_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        key: &PasskeyId,
        name: PasskeyName,
    ) -> Result<Committed<()>, DbError> {
        let key = key.clone();
        self.write(move |tx, now| factors::rename_passkey(tx, now, mutation, user, key, name))
            .await
    }

    async fn remove_passkey(
        &self,
        mutation: Mutation,
        user: UserId,
        key: &PasskeyId,
    ) -> Result<Committed<()>, DbError> {
        let key = key.clone();
        self.write(move |tx, now| factors::remove_passkey(tx, now, mutation, user, key))
            .await
    }

    async fn get_passkey(&self, user: UserId, key: &PasskeyId) -> Result<Option<Passkey>, DbError> {
        let key = key.clone();
        self.read(move |tx| factors::get_passkey(tx, user, key))
            .await
    }

    async fn list_passkeys(
        &self,
        user: UserId,
        page: PageRequest<PasskeyId>,
    ) -> Result<Page<PasskeyMetadata, PasskeyId>, DbError> {
        self.read(move |tx| factors::list_passkeys(tx, user, page))
            .await
    }

    async fn use_passkey(
        &self,
        request: Request,
        attempt: SignInAttempt<PasskeyProof>,
    ) -> Result<Committed<SignInOutcome>, DbError> {
        let clock = self.clock.clone();
        self.write(move |tx, now| {
            factors::use_passkey(tx, now, clock.monotonic_micros(), request, attempt)
        })
        .await
    }

    async fn record_passkey_counter_regression(
        &self,
        request: Request,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| {
            effects::record(
                tx,
                Mutation {
                    actor: Actor::Anonymous,
                    request,
                },
                now,
                AuditAction::PasskeyCounterRegression,
                AuditResult::Denied,
                (),
            )
        })
        .await
    }

    async fn lookup_web_session_with_activity(
        &self,
        id: WebSessionId,
        hash: &WebSessionHash,
        activity: braid_db::WebSessionActivity,
    ) -> Result<Option<User>, DbError> {
        let hash = WebSessionHash::from_bytes(*hash.as_bytes());
        let found = self
            .read_at(move |tx, now| {
                Ok(
                    sign_in::lookup_session(tx, now, id, hash)?.map(|(user, created, last)| {
                        (
                            user,
                            last,
                            (activity == braid_db::WebSessionActivity::Record
                                && WebSession::activity_due(created, last, now))
                            .then_some(now),
                        )
                    }),
                )
            })
            .await?;
        let Some((user, last, due)) = found else {
            return Ok(None);
        };
        if let Some(observed) = due {
            self.write(move |tx, now| sign_in::touch_session(tx, now, id, last, observed))
                .await?;
        }
        Ok(Some(user))
    }

    async fn list_web_sessions(
        &self,
        user: UserId,
        page: PageRequest<WebSessionId>,
    ) -> Result<Page<WebSession, WebSessionId>, DbError> {
        self.read_at(move |tx, now| sign_in::list_sessions(tx, now, user, page))
            .await
    }

    async fn revoke_web_session(
        &self,
        mutation: Mutation,
        current: WebSessionId,
        session: WebSessionId,
    ) -> Result<Committed<()>, DbError> {
        self.write(move |tx, now| sign_in::revoke_session(tx, now, mutation, current, session))
            .await
    }

    async fn revoke_other_web_sessions(
        &self,
        mutation: Mutation,
        current: WebSessionId,
    ) -> Result<Committed<u64>, DbError> {
        self.write(move |tx, now| sign_in::revoke_other_sessions(tx, now, mutation, current))
            .await
    }

    async fn list_filtered_audit(
        &self,
        page: PageRequest<OutboxSeq>,
        filter: AuditFilter,
    ) -> Result<Page<AuditEntry, OutboxSeq>, DbError> {
        self.read(move |tx| effects::list_audit(tx, page, filter, i64::MAX))
            .await
    }

    async fn append_outbox(&self, mutation: Mutation) -> Result<Committed<()>, DbError> {
        self.write(move |tx, _| effects::invalidate(tx, mutation))
            .await
    }

    async fn outbox_head(&self) -> Result<Option<OutboxSeq>, DbError> {
        self.read(effects::outbox_head).await
    }

    async fn read_outbox(
        &self,
        page: PageRequest<OutboxSeq>,
    ) -> Result<Page<OutboxEvent, OutboxSeq>, DbError> {
        self.read(move |tx| effects::read_outbox(tx, page)).await
    }

    async fn subscriber_cursor(
        &self,
        subscriber: &SubscriberId,
    ) -> Result<Option<OutboxSeq>, DbError> {
        let subscriber = subscriber.clone();
        self.read(move |tx| effects::subscriber_cursor(tx, &subscriber))
            .await
    }

    async fn advance_subscriber_cursor(
        &self,
        subscriber: &SubscriberId,
        expected: Option<OutboxSeq>,
        through: OutboxSeq,
    ) -> Result<(), DbError> {
        let subscriber = subscriber.clone();
        self.write(move |tx, _| {
            effects::advance_subscriber_cursor(tx, &subscriber, expected, through)
        })
        .await
    }

    async fn prune_outbox(
        &self,
        required: &[SubscriberId],
        keep_recent: std::num::NonZeroU64,
        limit: PageLimit,
    ) -> Result<Option<OutboxSeq>, DbError> {
        let required = required.to_vec();
        self.write(move |tx, _| effects::prune_outbox(tx, &required, keep_recent, limit))
            .await
    }

    async fn instance_settings(&self) -> Result<Option<Versioned<InstanceSettings>>, DbError> {
        self.read(|tx| settings::instance_settings(tx)).await
    }

    async fn set_instance_settings(
        &self,
        mutation: Mutation,
        current: WebSessionId,
        expected: Option<u64>,
        settings: InstanceSettings,
    ) -> Result<Committed<u64>, DbError> {
        self.write(move |tx, now| {
            settings::set_instance_settings(tx, now, mutation, current, expected, settings)
        })
        .await
    }

    async fn flag_snapshot(&self) -> Result<FlagSnapshot, DbError> {
        self.read(settings::flag_snapshot).await
    }

    async fn feature_flag(&self, key: FlagKey) -> Result<Option<Versioned<bool>>, DbError> {
        self.read(move |tx| settings::feature_flag(tx, &key)).await
    }

    async fn set_feature_flag(
        &self,
        mutation: Mutation,
        key: FlagKey,
        expected: Option<u64>,
        value: bool,
    ) -> Result<Committed<u64>, DbError> {
        self.write(move |tx, now| {
            settings::set_feature_flag(tx, now, mutation, key, expected, value)
        })
        .await
    }

    async fn schema_version(&self) -> Result<u32, DbError> {
        self.read(|tx| settings::schema_version(tx)).await
    }
}
