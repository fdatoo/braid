use super::*;

// Evaluate the same owned inputs twice without adding Clone or Debug to the
// credential types in the port. Compare non-opaque results, including errors.
macro_rules! same {
    ($pair:expr, |$db:ident| $call:expr) => {{
        let expected = {
            let $db = &$pair.reference;
            domain($call)
        };
        let actual = {
            let $db = &$pair.backend;
            domain($call)
        };
        assert_eq!(actual, expected, "{}", stringify!($call));
        actual
    }};
}

/// Compares a seeded M0 workload against a separate, fresh reference database.
/// The seed determines operation order, key contention, and fixture contents.
/// Use the in-memory adapter as the reference. Physical schema versions are
/// backend-specific, so the suite checks that they are readable and stable.
///
/// Panics on the first mismatch. The failing seed and operation are printed.
pub async fn pbt_m0_operations<B: Db, R: Db>(
    rt: &impl Runtime,
    backend: impl AsyncFn(TestClock) -> B,
    reference: impl AsyncFn(TestClock) -> R,
    seed: u64,
) {
    pbt_m0_operations_with_checkpoint(rt, backend, reference, seed, async |_, _, _| ()).await;
}

/// Runs the same differential workload with a quiescent checkpoint before
/// the first password replacement phase begins a pending sign-in.
pub async fn pbt_m0_operations_with_checkpoint<B: Db, R: Db>(
    rt: &impl Runtime,
    backend: impl AsyncFn(TestClock) -> B,
    reference: impl AsyncFn(TestClock) -> R,
    seed: u64,
    checkpoint: impl AsyncFnOnce(&B, &R, Timestamp),
) {
    eprintln!("M0 sequence seed {seed}");
    let clock = TestClock::new(rt);
    let mut pair = Pair {
        backend: backend(clock.clone()).await,
        reference: reference(clock.clone()).await,
        head: None,
    };
    let backend_schema = pair.backend.schema_version().await.unwrap();
    let reference_schema = pair.reference.schema_version().await.unwrap();
    pair.bootstrap().await;
    pair.changes().await;

    // Each lane prepares a realistic sequence on one account. Interleave
    // lane steps with operations on instance-wide keys and consumers.
    let mut generator = Seed(seed);
    let mut lanes: Vec<_> = (2..6).map(|id| (id, 0)).collect();
    let mut step = 0;
    let mut checkpoint = Some(checkpoint);
    while !lanes.is_empty() {
        if generator.pick(3) == 0 {
            eprintln!("step {step}: instance");
            pair.instance(step, &mut generator).await;
            pair.changes().await;
            step += 1;
        }
        let choice = generator.pick(lanes.len());
        let (user, phase) = &mut lanes[choice];
        let operation = ACCOUNT_OPERATIONS[*phase];
        eprintln!("step {step}: user {user}, {operation:?}");
        if matches!(operation, AccountOp::ReplacePassword)
            && let Some(checkpoint) = checkpoint.take()
        {
            checkpoint(&pair.backend, &pair.reference, clock.now()).await;
        }
        pair.account(*user, operation, &mut generator).await;
        *phase += 1;
        if *phase == ACCOUNT_OPERATIONS.len() {
            lanes.swap_remove(choice);
        }
        pair.changes().await;
        step += 1;
    }
    for variant in 0..12 {
        pair.instance(step + variant, &mut generator).await;
        pair.changes().await;
    }

    // Read with no intervening writes at the throttle deadline, then after
    // session expiry. Changes to the injected writer clock are data, not sleeps.
    clock.set(NOW + 15 * 60 - 1);
    let _ = same!(pair, |db| db.password_status(&attempt(999, 1)).await);
    clock.set(NOW + 15 * 60);
    let _ = same!(pair, |db| db.password_status(&attempt(999, 1)).await);
    let _ = same!(pair, |db| db
        .lookup_web_session(session_id(1), &session_hash(1))
        .await);
    let touched = same!(pair, |db| db
        .list_web_sessions(user_id(1), page(None, 1))
        .await)
    .unwrap()
    .items;
    assert_eq!(touched[0].last_used_at, Some(time(NOW + 15 * 60)));
    assert_eq!(touched[0].client.as_ref(), Some(&session(1).client));
    clock.set(NOW + 30 * 24 * 60 * 60);
    let _ = same!(pair, |db| {
        db.lookup_web_session(session_id(1), &session_hash(1)).await
    });
    let _ = same!(pair, |db| db
        .list_web_sessions(user_id(1), page(None, 1))
        .await);
    let _ = same!(pair, |db| {
        db.redeem_invite(
            request(900),
            InviteSelector([99; 16]),
            invite_token(99),
            new_user(99),
        )
        .await
    });
    pair.changes().await;
    assert_eq!(pair.backend.schema_version().await.unwrap(), backend_schema);
    assert_eq!(
        pair.reference.schema_version().await.unwrap(),
        reference_schema
    );

    // Re-read the whole logs. A new write may not overwrite a visible prefix.
    assert_eq!(
        outbox_since(&pair.backend, None).await,
        outbox_since(&pair.reference, None).await
    );
    assert_eq!(
        audit_since(&pair.backend, None).await,
        audit_since(&pair.reference, None).await
    );

    // Replay the bounded crash corpus without faults on both fresh adapters.
    drop(pair);
    let clock = TestClock::new(rt);
    let backend = backend(clock.clone()).await;
    let reference = reference(clock).await;
    for group in durability::groups(seed) {
        for operation in group {
            assert_eq!(
                operation.run(&backend).await.unwrap(),
                operation.run(&reference).await.unwrap()
            );
        }
        durability::assert_state(&backend, &reference).await;
    }
    durability::assert_invites(&backend, &reference).await;
}

struct Pair<B, R> {
    backend: B,
    reference: R,
    head: Option<OutboxSeq>,
}

#[derive(Clone, Copy, Debug)]
enum AccountOp {
    Provision,
    Throttle,
    PasswordSignIn,
    ReplacePassword,
    EnrollTotp,
    UseSecondFactors,
    Passkeys,
    RevokeSession,
    Disable,
}

const ACCOUNT_OPERATIONS: [AccountOp; 9] = [
    AccountOp::Provision,
    AccountOp::Throttle,
    AccountOp::PasswordSignIn,
    AccountOp::ReplacePassword,
    AccountOp::EnrollTotp,
    AccountOp::UseSecondFactors,
    AccountOp::Passkeys,
    AccountOp::RevokeSession,
    AccountOp::Disable,
];

impl<B: Db, R: Db> Pair<B, R> {
    async fn bootstrap(&self) {
        let _ = same!(self, |db| db.is_claimed().await);
        let _ = same!(self, |db| db
            .create_user(admin_mutation(1), new_user(1))
            .await);
        for token in [1, 2] {
            same!(self, |db| db
                .rotate_setup_token(request(token.into()), setup_issued(token))
                .await)
            .unwrap();
        }
        let _ = same!(self, |db| {
            db.create_first_admin(request(3), setup_token(1), new_user(1), session(1))
                .await
        });
        same!(self, |db| {
            db.create_first_admin(request(4), setup_token(2), new_user(1), session(1))
                .await
        })
        .unwrap();
        let _ = same!(self, |db| db.is_claimed().await);
        let _ = same!(self, |db| db
            .rotate_setup_token(request(5), setup_issued(3))
            .await);
        let _ = same!(self, |db| {
            db.create_first_admin(request(6), setup_token(2), new_user(9), session(9))
                .await
        });
        same!(self, |db| {
            db.issue_invite(
                admin_mutation(7),
                InviteSelector([99; 16]),
                invite_issued(99),
                time(NOW + 30),
            )
            .await
        })
        .unwrap();
        for id in 10..17 {
            let _ = same!(self, |db| db
                .record_password_failure(request(id), attempt(999, 1))
                .await);
        }
    }

    async fn changes(&mut self) {
        let events = outbox_since(&self.backend, self.head).await;
        let audit = audit_since(&self.backend, self.head).await;
        assert_eq!(events, outbox_since(&self.reference, self.head).await);
        assert_eq!(audit, audit_since(&self.reference, self.head).await);
        if let Some(last) = events.last() {
            self.head = Some(last.seq);
        }
    }

    async fn account(&self, user: u64, operation: AccountOp, generator: &mut Seed) {
        let base = user * 100;
        let owner = user_id(user);
        let meta = |slot| admin_mutation(base + slot);
        let req = |slot| request(base + slot);
        let sid = |slot| session(base + slot);
        match operation {
            AccountOp::Provision => {
                if generator.pick(2) == 0 {
                    same!(self, |db| db.create_user(meta(0), new_user(user)).await).unwrap();
                } else {
                    let tag = user as u8;
                    let selector = InviteSelector([tag; 16]);
                    same!(self, |db| {
                        db.issue_invite(meta(0), selector, invite_issued(tag), time(NOW + 10))
                            .await
                    })
                    .unwrap();
                    same!(self, |db| {
                        db.redeem_invite(req(1), selector, invite_token(tag), new_user(user))
                            .await
                    })
                    .unwrap();
                }
                let duplicate = || NewUser {
                    username: alias(user),
                    ..new_user(base + 2)
                };
                let _ = same!(self, |db| db.create_user(meta(2), duplicate()).await);
            }
            AccountOp::Throttle => {
                for source in 1..=2 {
                    let bucket = attempt(user, source);
                    for failure in 0..generator.pick(8) {
                        let _ = same!(self, |db| {
                            db.record_password_failure(
                                req(3 + u64::from(source) * 8 + failure as u64),
                                bucket.clone(),
                            )
                            .await
                        });
                    }
                    let _ = same!(self, |db| db.password_status(&bucket).await);
                }
            }
            AccountOp::PasswordSignIn => {
                let version = self.auth_version(user).await;
                let source = 1 + generator.pick(3) as u8;
                let _ = self
                    .password_sign_in(
                        base + 28,
                        || proof(user, version, source, NOW + 10),
                        || PasswordFactor::PasswordOnly,
                    )
                    .await;
                let bucket = attempt(user, source);
                let _ = same!(self, |db| db.password_status(&bucket).await);
                // This pair was not throttled. Keep one known live session to
                // exercise parent scoping and revocation later in the lane.
                assert!(matches!(
                    self.password_sign_in(
                        base + 29,
                        || proof(user, version, 4, NOW + 10),
                        || PasswordFactor::PasswordOnly,
                    )
                    .await
                    .unwrap()
                    .value,
                    SignInOutcome::Granted(_)
                ));
                for hash in [base + 29, base + 30] {
                    let _ = same!(self, |db| {
                        db.lookup_web_session(session_id(base + 29), &session_hash(hash))
                            .await
                    });
                }
            }
            AccountOp::ReplacePassword => {
                let stale = self.auth_version(user).await;
                let value = generator.pick(1_000) as u64;
                let expires_at = NOW + 1 + generator.pick(30) as i64;
                let pending = |tag| {
                    let mut pending = pending_input(base + u64::from(tag), tag);
                    let mut bytes = [0; 32];
                    bytes[..3].copy_from_slice(&[user as u8, value as u8, tag]);
                    pending.issued.hash = PendingPasswordHash::from_bytes(bytes);
                    pending
                };
                let initial = same!(self, |db| db.list_web_sessions(owner, page(None, 10)).await);
                let accepted = same!(self, |db| db
                    .begin_password_sign_in(req(70), proof(user, stale, 4, expires_at), pending(1))
                    .await)
                .unwrap();
                assert_eq!(accepted.value, PasswordStart::Pending);
                assert_eq!(
                    same!(self, |db| db.list_web_sessions(owner, page(None, 10)).await),
                    initial,
                );
                same!(self, |db| db
                    .set_password(meta(30), owner, stale, password(value))
                    .await)
                .unwrap();
                let rejected = same!(self, |db| db
                    .begin_password_sign_in(req(71), proof(user, stale, 4, expires_at), pending(2))
                    .await)
                .unwrap();
                assert_eq!(rejected.value, PasswordStart::Rejected);
                let current = self.auth_version(user).await;
                let retry = same!(self, |db| db
                    .begin_password_sign_in(
                        req(72),
                        proof(user, current, 4, expires_at),
                        pending(2)
                    )
                    .await)
                .unwrap();
                assert_eq!(retry.value, PasswordStart::Pending);
                assert_eq!(
                    same!(self, |db| db.list_web_sessions(owner, page(None, 10)).await),
                    initial,
                );
                let _ = same!(self, |db| db.password_status(&attempt(user, 4)).await);
                let stale_completion = same!(self, |db| {
                    let obsolete = pending(1);
                    complete_password(
                        db,
                        req(31),
                        PendingPasswordPresentation {
                            id: obsolete.id,
                            hash: obsolete.issued.hash,
                            source: attempt(user, 4).source(),
                        },
                        PasswordFactor::PasswordOnly,
                        sid(31),
                    )
                    .await
                })
                .unwrap();
                assert_eq!(stale_completion.value, SignInOutcome::Rejected);
            }
            AccountOp::EnrollTotp => {
                let version = self.auth_version(user).await;
                let prepared = || TotpEnrollment {
                    session: session_id(base + 29),
                    ..enrollment()
                };
                let empty = || TotpEnrollment {
                    recovery_codes: vec![],
                    ..prepared()
                };
                let _ = same!(self, |db| db
                    .enroll_totp(meta(32), owner, version, empty())
                    .await);
                same!(self, |db| db
                    .enroll_totp(meta(33), owner, version, prepared())
                    .await)
                .unwrap();
                let _ = same!(self, |db| db
                    .remove_totp(
                        meta(34),
                        owner,
                        version,
                        TotpRemovalProof::RecoveryCode(recovery(2))
                    )
                    .await);
            }
            AccountOp::UseSecondFactors => {
                let version = self.auth_version(user).await;
                for (slot, step) in [(35, 10), (36, 11), (37, 11)] {
                    let _ = self
                        .password_sign_in(
                            base + slot,
                            || proof(user, version, 4, NOW + 10),
                            || totp_factor(user, version, step),
                        )
                        .await;
                }
                for (slot, code) in [(38, 3), (39, 1), (40, 1)] {
                    let _ = self
                        .password_sign_in(
                            base + slot,
                            || proof(user, version, 4, NOW + 10),
                            || PasswordFactor::RecoveryCode(recovery(code)),
                        )
                        .await;
                }
                same!(self, |db| db
                    .remove_totp(
                        meta(41),
                        owner,
                        version,
                        TotpRemovalProof::RecoveryCode(recovery(2))
                    )
                    .await)
                .unwrap();
            }
            AccountOp::Passkeys => self.passkeys(user, generator).await,
            AccountOp::RevokeSession => {
                let target = session_id(base + 29);
                let current = session_id(base + 59);
                let version = self.auth_version(user).await;
                let grant = self
                    .password_sign_in(
                        base + 59,
                        || proof(user, version, 4, NOW + 10),
                        || PasswordFactor::PasswordOnly,
                    )
                    .await
                    .unwrap();
                assert!(matches!(grant.value, SignInOutcome::Granted(_)));
                let caller = |slot| Mutation {
                    actor: Actor::User { user: owner },
                    request: req(slot),
                };
                let _ = same!(self, |db| db
                    .revoke_web_session(meta(60), session_id(1), target)
                    .await);
                same!(self, |db| db
                    .revoke_web_session(caller(61), current, target)
                    .await)
                .unwrap();
                let _ = same!(self, |db| db
                    .revoke_web_session(caller(62), current, target)
                    .await);
                same!(self, |db| db
                    .revoke_other_web_sessions(caller(66), current)
                    .await)
                .unwrap();
            }
            AccountOp::Disable => {
                let version = self.auth_version(user).await;
                let initial = same!(self, |db| {
                    start_password(db, base + 65, proof(user, version, 4, NOW + 10)).await
                })
                .unwrap();
                assert_eq!(initial.value, PasswordStart::Pending);
                same!(self, |db| db.disable_user(meta(63), owner).await).unwrap();
                let _ = same!(self, |db| db.disable_user(meta(64), owner).await);
                let version = self.auth_version(user).await;
                let denied = same!(self, |db| {
                    complete_password(
                        db,
                        req(65),
                        pending_presentation(base + 65, 4),
                        PasswordFactor::PasswordOnly,
                        sid(65),
                    )
                    .await
                })
                .unwrap();
                assert_eq!(denied.value, SignInOutcome::Rejected);
                let rejected = same!(self, |db| {
                    start_password(db, base + 66, proof(user, version, 4, NOW + 10)).await
                })
                .unwrap();
                assert_eq!(rejected.value, PasswordStart::Rejected);
            }
        }
        let _ = self.auth_version(user).await;
        let _ = same!(self, |db| login_view(db.lookup_login(&alias(user)).await));
        let mut cursor = None;
        loop {
            let result = same!(self, |db| db
                .list_web_sessions(owner, page(cursor, 1))
                .await)
            .unwrap();
            let Some(next) = result.next else { break };
            assert!(Some(next) > cursor, "session cursor did not advance");
            cursor = Some(next);
        }
    }

    async fn password_sign_in(
        &self,
        id: u64,
        proof: impl Fn() -> PasswordProof,
        factor: impl Fn() -> PasswordFactor,
    ) -> Result<Committed<SignInOutcome>, Rejection> {
        let begun = same!(self, |db| start_password(db, id, proof()).await)?;
        let value = match begun.value {
            PasswordStart::Pending => {
                return same!(self, |db| {
                    complete_password(
                        db,
                        request(id),
                        PendingPasswordPresentation {
                            source: proof().attempt.source(),
                            ..pending_presentation(id, 1)
                        },
                        factor(),
                        session(id),
                    )
                    .await
                });
            }
            PasswordStart::Rejected => SignInOutcome::Rejected,
            PasswordStart::PasswordPaused { until } => SignInOutcome::PasswordPaused { until },
        };
        Ok(Committed {
            seq: begun.seq,
            value,
        })
    }

    async fn auth_version(&self, user: u64) -> u64 {
        same!(self, |db| login_view(db.lookup_login(&login(user)).await))
            .unwrap()
            .unwrap()
            .0
            .auth_version
    }

    async fn passkeys(&self, user: u64, generator: &mut Seed) {
        let base = user * 100;
        let owner = user_id(user);
        let key = |i| PasskeyId::from_bytes(vec![user as u8, i]);
        let pack = generator.pick(256) as u8;
        for (i, id) in [42, 43].into_iter().enumerate() {
            let version = self.auth_version(user).await;
            same!(self, |db| {
                db.register_passkey(
                    admin_mutation(base + id),
                    owner,
                    version,
                    PasskeyRegistration {
                        id: key(i as u8),
                        name: PasskeyName::new("Hardware key").unwrap(),
                        state: PasskeyState::from_bytes(vec![pack, i as u8]),
                        session: session_id(base + 29),
                        expires_at: time(NOW + 30),
                        monotonic_deadline: u64::MAX,
                    },
                )
                .await
            })
            .unwrap();
        }
        let passkey = same!(self, |db| passkey_view(
            db.get_passkey(owner, &key(0)).await
        ))
        .unwrap()
        .unwrap();
        let _ = same!(self, |db| passkey_view(
            db.get_passkey(user_id(1), &key(0)).await
        ));
        for cursor in [None, Some(key(0)), Some(key(1))] {
            let _ = same!(self, |db| db
                .list_passkeys(owner, page(cursor.clone(), 1))
                .await);
        }
        same!(self, |db| db
            .rename_passkey(
                admin_mutation(base + 68),
                owner,
                &key(0),
                PasskeyName::new("Renamed").unwrap(),
            )
            .await)
        .unwrap();
        for id in [44, 45, 46] {
            let snapshot = same!(self, |db| passkey_view(
                db.get_passkey(owner, &key(0)).await
            ))
            .unwrap()
            .unwrap();
            // Replay the challenge even with the new versions from a live read.
            let version = if id == 46 { passkey.2 } else { snapshot.2 };
            let mut challenge_id = [0; 32];
            challenge_id[..3].copy_from_slice(&[user as u8, pack, u8::from(id == 46)]);
            let _ = same!(self, |db| {
                db.use_passkey(
                    request(base + id),
                    SignInAttempt::Prepared {
                        proof: PasskeyProof {
                            user: owner,
                            auth_version: snapshot.1,
                            key: key(0),
                            key_version: version,
                            challenge_id,
                            expires_at: time(NOW + 30),
                            monotonic_deadline: u64::MAX,
                            updated_state: PasskeyState::from_bytes(vec![pack, id as u8]),
                        },
                        session: session(base + id),
                    },
                )
                .await
            });
        }
        let _ = same!(self, |db| db
            .use_passkey(request(base + 47), SignInAttempt::Rejected)
            .await);
        let _ = same!(self, |db| {
            db.remove_passkey(admin_mutation(base + 48), user_id(1), &key(0))
                .await
        });
        same!(self, |db| db
            .remove_passkey(admin_mutation(base + 49), owner, &key(0))
            .await)
        .unwrap();
        let _ = same!(self, |db| passkey_view(
            db.get_passkey(owner, &key(0)).await
        ));
    }

    async fn instance(&self, step: u64, generator: &mut Seed) {
        let metadata = mutation(1_000 + step);
        let current = same!(self, |db| db.instance_settings().await).unwrap();
        let expected = current.as_ref().map(|v| v.version);
        let next = generator.pick(1_000) as u64;
        let edited = same!(self, |db| db
            .set_instance_settings(
                admin_mutation(1_000 + step),
                session_id(1),
                expected,
                settings(next)
            )
            .await)
        .unwrap();
        assert_eq!(edited.value, expected.unwrap_or_default() + 1);
        assert_eq!(
            same!(self, |db| db
                .set_instance_settings(
                    admin_mutation(1_000 + step),
                    session_id(1),
                    expected,
                    settings(next + 1)
                )
                .await)
            .unwrap_err(),
            Rejection::Conflict
        );
        assert_eq!(
            same!(self, |db| db.instance_settings().await).unwrap(),
            Some(Versioned {
                value: settings(next),
                version: edited.value,
            })
        );

        let name = ["conformance-alpha", "conformance-beta"][generator.pick(2)];
        let expected = same!(self, |db| db.feature_flag(fixture_flag(name)).await)
            .unwrap()
            .map(|v| v.version);
        let value = generator.pick(2) == 0;
        let _ = same!(self, |db| db
            .set_feature_flag(metadata.clone(), fixture_flag(name), expected, value)
            .await);
        let _ = same!(self, |db| db.feature_flag(fixture_flag(name)).await);
        let appended = same!(self, |db| db.append_outbox(metadata.clone()).await).unwrap();

        let consumer = SubscriberId::new(format!("worker-{}", generator.pick(3))).unwrap();
        let prior = same!(self, |db| db.subscriber_cursor(&consumer).await).unwrap();
        for (expected, through) in [
            (prior, seq(appended.seq.get() + 1)),
            (prior, appended.seq),
            (None, appended.seq),
            (Some(appended.seq), appended.seq),
            (Some(appended.seq), seq(1)),
        ] {
            let _ = same!(self, |db| db
                .advance_subscriber_cursor(&consumer, expected, through)
                .await);
        }
        let _ = same!(self, |db| db.subscriber_cursor(&consumer).await);
        let limit = 1 + generator.pick(5) as u16;
        let after = OutboxSeq::new(generator.pick(appended.seq.get() as usize + 2) as i64);
        let _ = same!(self, |db| db.read_outbox(page(after, limit)).await);
        let _ = same!(self, |db| db.list_audit(page(after, limit)).await);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Rejection {
    NotFound,
    Conflict,
    AuthenticationRejected,
    PasswordPaused(Timestamp),
    InvalidInput,
    InvalidCursor,
    CursorExpired(OutboxSeq),
}

fn domain<T>(result: Result<T, DbError>) -> Result<T, Rejection> {
    result.map_err(|error| match error {
        DbError::NotFound => Rejection::NotFound,
        DbError::Conflict => Rejection::Conflict,
        DbError::AuthenticationRejected => Rejection::AuthenticationRejected,
        DbError::PasswordPaused { until } => Rejection::PasswordPaused(until),
        DbError::InvalidInput => Rejection::InvalidInput,
        DbError::InvalidCursor => Rejection::InvalidCursor,
        DbError::CursorExpired { resume_after } => Rejection::CursorExpired(resume_after),
        error => panic!("unexpected infrastructure error: {error:?}"),
    })
}

type LoginView = (User, String, Option<Vec<u8>>);
type KeyView = (PasskeyId, u64, u64, Vec<u8>);

fn login_view(result: Result<Option<Login>, DbError>) -> Result<Option<LoginView>, DbError> {
    result.map(|value| {
        value.map(|login| {
            (
                login.user,
                login.password.as_phc().to_owned(),
                login.totp.map(|secret| secret.as_ciphertext().to_vec()),
            )
        })
    })
}

fn passkey_fields(key: Passkey) -> KeyView {
    (
        key.id,
        key.auth_version,
        key.version,
        key.state.as_bytes().to_vec(),
    )
}

fn passkey_view(result: Result<Option<Passkey>, DbError>) -> Result<Option<KeyView>, DbError> {
    result.map(|value| value.map(passkey_fields))
}
