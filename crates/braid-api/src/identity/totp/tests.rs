use super::*;
use braid_db::{
    AuditAction, Db, DbError, InstanceRole, LoginKey, Mutation, NewPendingPassword, NewUser,
    NewWebSession, PageLimit, PageRequest, PasswordAttempt, PasswordCompletion, PasswordHash,
    PasswordProof, PasswordStart, PendingPasswordHash, PendingPasswordPresentation, Request,
    SetupTokenHash, SignInAttempt, SignInOutcome, WebSessionClient, WebSessionHash,
};
use braid_db_mem::MemDb;
use braid_rt::{Clock, Runtime};
use braid_types::{Actor, PendingPasswordId, RequestId, WebSessionId};
use rt_sim::{SimRuntime, Simulation, Step};
use std::{net::Ipv4Addr, sync::Arc};

const RFC_SEED: [u8; SEED_BYTES] = *b"12345678901234567890";

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_unix_micros(seconds * 1_000_000)
}

fn account(n: u8) -> User {
    User {
        id: UserId::from_timestamp(at(0), [n; 10]).unwrap(),
        username: LoginKey::new("Alice+QA@example.test").unwrap(),
        email: None,
        role: InstanceRole::Member,
        status: AccountStatus::Enabled,
        auth_version: 1,
    }
}

fn request() -> Request {
    Request {
        id: RequestId::from_timestamp(at(0), [1; 10]).unwrap(),
    }
}

fn session_id(n: u8) -> WebSessionId {
    WebSessionId::from_timestamp(at(0), [n; 10]).unwrap()
}

fn new_session(n: u8) -> NewWebSession {
    NewWebSession {
        id: session_id(n),
        hash: WebSessionHash::from_bytes([n; 32]),
        display_hint: [n; 4],
        client: WebSessionClient::new("Test browser", Ipv4Addr::LOCALHOST.into()),
    }
}

fn page<C>() -> PageRequest<C> {
    PageRequest {
        after: None,
        limit: PageLimit::new(32).unwrap(),
    }
}

async fn start_continuation(
    db: &MemDb,
    user: &User,
    id: u8,
    rt: &SimRuntime,
) -> PendingPasswordPresentation {
    let source = Ipv4Addr::LOCALHOST.into();
    let expires_at = at(100);
    let minted = credentials::mint(
        CredentialKind::PendingPassword,
        CredentialSubject::Account(user.id),
        Some(expires_at),
        rt,
    )
    .unwrap();
    let id = PendingPasswordId::from_timestamp(rt.now(), [id; 10]).unwrap();
    let stored = minted.stored();
    assert_eq!(
        db.begin_password_sign_in(
            request(),
            PasswordProof {
                user: user.id,
                auth_version: user.auth_version,
                attempt: PasswordAttempt::new(user.username.clone(), source),
                expires_at,
            },
            NewPendingPassword {
                id,
                issued: IssuedCredential {
                    hash: PendingPasswordHash::from_bytes(*stored.digest().as_bytes()),
                    display_hint: stored.metadata().display_hint,
                },
            },
        )
        .await
        .unwrap()
        .value,
        PasswordStart::Pending
    );
    credentials::present_pending_password(id, minted.bearer(), source).unwrap()
}

async fn grant_second_session(db: &MemDb, user: &User, rt: &SimRuntime) {
    let pending = start_continuation(db, user, 2, rt).await;
    assert!(matches!(
        db.complete_password_sign_in(
            request(),
            SignInAttempt::Prepared {
                proof: PasswordCompletion {
                    pending,
                    factor: PasswordFactor::PasswordOnly
                },
                session: new_session(2),
            },
        )
        .await
        .unwrap()
        .value,
        SignInOutcome::Granted(_)
    ));
}

async fn provision(db: &MemDb) -> User {
    let fixture = account(1);
    db.rotate_setup_token(
        request(),
        IssuedCredential {
            hash: SetupTokenHash::from_bytes([1; 32]),
            display_hint: [1; 4],
        },
    )
    .await
    .unwrap();
    db.create_first_admin(
        request(),
        SetupTokenHash::from_bytes([1; 32]),
        NewUser {
            id: fixture.id,
            username: fixture.username,
            email: None,
            password: PasswordHash::from_phc("unused test record".into()),
        },
        new_session(1),
    )
    .await
    .unwrap();
    session_account(db, 1).await
}

async fn session_account(db: &MemDb, n: u8) -> User {
    db.lookup_web_session(session_id(n), &WebSessionHash::from_bytes([n; 32]))
        .await
        .unwrap()
        .unwrap()
}

fn authorized(account: &User, n: u8) -> EnrollmentSession<'_> {
    EnrollmentSession {
        id: session_id(n),
        account,
    }
}

fn simulate<F: Future<Output = ()> + Send + 'static>(
    seed: u64,
    workload: impl FnOnce(SimRuntime) -> F,
) {
    let mut sim = Simulation::new(seed);
    sim.jump_wall(at(59).as_unix_micros());
    let rt = sim.runtime();
    rt.clone().spawn_detached(workload(rt));
    for _ in 0..100 {
        match sim.step() {
            Step::Complete => return,
            Step::Polled | Step::AdvancedTime => {}
            Step::Stalled => panic!("enrollment workload stalled"),
        }
    }
    panic!("enrollment workload did not settle");
}

#[test]
fn ad_5_enrollment_confirmation_race_returns_one_committed_recovery_set() {
    for seed in crate::simulation_seeds() {
        simulate(seed, async move |rt| {
            let db = Arc::new(MemDb::new(rt.clone()));
            let service = Arc::new(TotpService::new(&[9; 32]));
            let user = provision(&db).await;
            let (draft, provisioning) = service
                .begin_enrollment(authorized(&user, 1), "Braid", &rt)
                .unwrap()
                .unwrap();
            let code = from_manual_key(&provisioning).generate(59).to_string();
            let start = braid_rt::broadcast::channel(std::num::NonZeroUsize::MIN);
            let contenders = [0; 3].map(|_| {
                let (rt, db, service, user, code) = (
                    rt.clone(),
                    db.clone(),
                    service.clone(),
                    user.clone(),
                    code.clone(),
                );
                let mut gate = start.subscribe();
                rt.clone().spawn(async move {
                    gate.recv().await.unwrap();
                    service
                        .confirm_enrollment(
                            &*db,
                            request(),
                            authorized(&user, 1),
                            draft,
                            &code,
                            &rt,
                        )
                        .await
                        .unwrap()
                })
            });
            assert!(start.publish(()));
            let mut issued = Vec::new();
            for contender in contenders {
                issued.extend(contender.join().await.unwrap());
            }
            assert_eq!(issued.len(), 1);
            let metadata = db.list_recovery_codes(user.id, page()).await.unwrap().items;
            assert_eq!(metadata.len(), 10);
            let mut stored_hints: Vec<_> = metadata
                .iter()
                .map(|row| hex::encode(row.display_hint))
                .collect();
            let mut issued_hints: Vec<_> = issued[0]
                .iter()
                .map(|bearer| bearer.strip_prefix("brd_recovery_").unwrap()[..8].to_owned())
                .collect();
            stored_hints.sort_unstable();
            issued_hints.sort_unstable();
            assert_eq!(stored_hints, issued_hints);

            let audit = db.list_audit(page()).await.unwrap().items;
            let events = db.read_outbox(page()).await.unwrap().items;
            assert_eq!(audit.len(), 3);
            assert_eq!(events.len(), 3);
            assert_eq!(audit[2].action, AuditAction::TotpEnrolled(user.id));
            assert_eq!(audit[2].seq, events[2].seq);
            let login = db.lookup_login(&user.username).await.unwrap().unwrap();
            assert_eq!(login.user.auth_version, user.auth_version + 1);
            assert!(login.totp.is_some());
        });
    }
}

#[test]
fn ad_5_failed_confirmation_does_not_publish_or_allow_reusing_the_draft() {
    simulate(42, async |rt| {
        let db = MemDb::new(rt.clone());
        let service = TotpService::new(&[9; 32]);
        let user = provision(&db).await;
        let session = authorized(&user, 1);
        let (draft, provisioning) = service
            .begin_enrollment(session, "Braid", &rt)
            .unwrap()
            .unwrap();
        let code = from_manual_key(&provisioning).generate(59).to_string();
        let audit = db.list_audit(page()).await.unwrap().items;
        let outbox = db.read_outbox(page()).await.unwrap().items;
        db.fail_next_transaction().unwrap();
        assert!(matches!(
            service
                .confirm_enrollment(&db, request(), session, draft, &code, &rt)
                .await,
            Err(TotpError::Database(DbError::Storage(_)))
        ));
        assert!(
            service
                .confirm_enrollment(&db, request(), session, draft, &code, &rt)
                .await
                .unwrap()
                .is_none()
        );
        let login = db.lookup_login(&user.username).await.unwrap().unwrap();
        assert!(login.totp.is_none());
        assert_eq!(login.user.auth_version, user.auth_version);
        assert!(
            db.list_recovery_codes(user.id, page())
                .await
                .unwrap()
                .items
                .is_empty()
        );
        assert_eq!(db.list_audit(page()).await.unwrap().items, audit);
        assert_eq!(db.read_outbox(page()).await.unwrap().items, outbox);
    });
}

#[test]
fn invalid_or_expired_confirmation_does_not_leave_a_live_draft() {
    simulate(42, async |rt| {
        let db = MemDb::new(rt.clone());
        let service = TotpService::new(&[9; 32]);
        let user = provision(&db).await;
        let session = authorized(&user, 1);
        let (draft, provisioning) = service
            .begin_enrollment(session, "Braid", &rt)
            .unwrap()
            .unwrap();
        let code = from_manual_key(&provisioning).generate(59).to_string();
        assert!(
            service
                .confirm_enrollment(&db, request(), session, draft, "wrong", &rt)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            service
                .confirm_enrollment(&db, request(), session, draft, &code, &rt)
                .await
                .unwrap()
                .is_none()
        );

        let (draft, provisioning) = service
            .begin_enrollment(session, "Braid", &rt)
            .unwrap()
            .unwrap();
        rt.sleep(braid_rt::Duration::from_secs(300)).await;
        let code = from_manual_key(&provisioning).generate(359).to_string();
        assert!(
            service
                .confirm_enrollment(&db, request(), session, draft, &code, &rt)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            db.lookup_login(&user.username)
                .await
                .unwrap()
                .unwrap()
                .totp
                .is_none()
        );
        assert!(
            db.list_recovery_codes(user.id, page())
                .await
                .unwrap()
                .items
                .is_empty()
        );
    });
}

#[test]
fn ad_5_writer_rechecks_draft_deadline_even_while_the_code_is_valid() {
    use std::sync::atomic::{AtomicI64, Ordering};

    #[derive(Clone)]
    struct WriterClock {
        wall: Arc<AtomicI64>,
        runtime: SimRuntime,
    }
    impl Clock for WriterClock {
        fn now(&self) -> Timestamp {
            Timestamp::from_unix_micros(self.wall.load(Ordering::Relaxed))
        }
        fn monotonic_micros(&self) -> u64 {
            self.runtime.monotonic_micros()
        }
    }
    simulate(42, async |rt| {
        let clock = WriterClock {
            wall: Arc::new(AtomicI64::new(at(59).as_unix_micros())),
            runtime: rt.clone(),
        };
        let db = MemDb::new(clock.clone());
        let service = TotpService::new(&[9; 32]);
        let user = provision(&db).await;
        let session = authorized(&user, 1);
        let (draft, provisioning) = service
            .begin_enrollment(session, "Braid", &rt)
            .unwrap()
            .unwrap();
        rt.sleep(braid_rt::Duration::from_secs(299)).await;
        let app = from_manual_key(&provisioning);
        let code = app.generate(358).to_string();
        assert!(verified_step(&app, &code, at(359)).unwrap().is_some());
        clock
            .wall
            .store(at(359).as_unix_micros(), Ordering::Relaxed);
        assert!(
            service
                .confirm_enrollment(&db, request(), session, draft, &code, &rt)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            db.lookup_login(&user.username)
                .await
                .unwrap()
                .unwrap()
                .totp
                .is_none()
        );
        assert_eq!(db.list_audit(page()).await.unwrap().items.len(), 2);
    });
}

#[test]
fn wa_5_revocation_during_confirmation_prevents_enrollment_and_plaintext() {
    use std::{
        pin::pin,
        sync::atomic::{AtomicBool, Ordering},
        task::{Context, Poll, Waker},
    };

    struct RevokeOnMint<'a> {
        runtime: &'a SimRuntime,
        db: &'a MemDb,
        user: UserId,
        fired: AtomicBool,
    }

    impl Clock for RevokeOnMint<'_> {
        fn now(&self) -> Timestamp {
            self.runtime.now()
        }

        fn monotonic_micros(&self) -> u64 {
            self.runtime.monotonic_micros()
        }
    }

    impl Rng for RevokeOnMint<'_> {
        fn fill_bytes(&self, bytes: &mut [u8]) -> io::Result<()> {
            // The first recovery entropy draw follows successful code
            // verification and precedes submission of the enrollment write.
            if !self.fired.swap(true, Ordering::Relaxed) {
                let revoke = self.db.revoke_web_session(
                    Mutation {
                        actor: Actor::User { user: self.user },
                        request: request(),
                    },
                    session_id(1),
                    session_id(1),
                );
                assert!(matches!(
                    pin!(revoke).poll(&mut Context::from_waker(Waker::noop())),
                    Poll::Ready(Ok(_))
                ));
            }
            self.runtime.fill_bytes(bytes)
        }
    }

    simulate(42, async |rt| {
        let db = MemDb::new(rt.clone());
        let service = TotpService::new(&[9; 32]);
        let user = provision(&db).await;
        grant_second_session(&db, &user, &rt).await;
        let session = authorized(&user, 1);
        let (draft, provisioning) = service
            .begin_enrollment(session, "Braid", &rt)
            .unwrap()
            .unwrap();
        let code = from_manual_key(&provisioning).generate(59).to_string();
        let on_mint = RevokeOnMint {
            runtime: &rt,
            db: &db,
            user: user.id,
            fired: AtomicBool::new(false),
        };
        assert!(
            service
                .confirm_enrollment(&db, request(), session, draft, &code, &on_mint)
                .await
                .unwrap()
                .is_none()
        );
        assert!(on_mint.fired.load(Ordering::Relaxed));
        let audit = db.list_audit(page()).await.unwrap().items;
        let events = db.read_outbox(page()).await.unwrap().items;
        assert_eq!(audit.len(), 5);
        assert_eq!(events.len(), 5);
        assert_eq!(
            audit[4].action,
            AuditAction::WebSessionRevoked(user.id, session_id(1))
        );
        assert_eq!(events[4].seq, audit[4].seq);
        assert_eq!(session_account(&db, 2).await, user);
        assert!(
            db.lookup_login(&user.username)
                .await
                .unwrap()
                .unwrap()
                .totp
                .is_none()
        );
        assert!(
            db.list_recovery_codes(user.id, page())
                .await
                .unwrap()
                .items
                .is_empty()
        );
    });
}

#[test]
fn enrollment_draft_is_scoped_to_its_session_and_cannot_be_replayed_into_a_replacement() {
    simulate(42, async |rt| {
        let db = MemDb::new(rt.clone());
        let service = TotpService::new(&[9; 32]);
        let user = provision(&db).await;
        grant_second_session(&db, &user, &rt).await;
        let other_login = session_account(&db, 2).await;
        let session = authorized(&user, 1);
        let other = authorized(&other_login, 2);
        let (old, _) = service
            .begin_enrollment(session, "Braid", &rt)
            .unwrap()
            .unwrap();
        let (draft, provisioning) = service
            .begin_enrollment(session, "Braid", &rt)
            .unwrap()
            .unwrap();
        let code = from_manual_key(&provisioning).generate(59).to_string();
        for (submitted_by, identifier) in [(other, draft), (session, old)] {
            assert!(
                service
                    .confirm_enrollment(&db, request(), submitted_by, identifier, &code, &rt)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        assert!(
            service
                .confirm_enrollment(&db, request(), session, draft, &code, &rt)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            service
                .confirm_enrollment(&db, request(), session, draft, &code, &rt)
                .await
                .unwrap()
                .is_none()
        );
    });
}

#[test]
fn ad_6_stale_draft_or_disabled_account_cannot_enroll() {
    for disable in [false, true] {
        simulate(42, async move |rt| {
            let db = MemDb::new(rt.clone());
            let service = TotpService::new(&[9; 32]);
            let user = provision(&db).await;
            let session = authorized(&user, 1);
            let (draft, provisioning) = service
                .begin_enrollment(session, "Braid", &rt)
                .unwrap()
                .unwrap();
            let code = from_manual_key(&provisioning).generate(59).to_string();
            let mutation = Mutation {
                actor: Actor::User { user: user.id },
                request: request(),
            };
            if disable {
                db.disable_user(mutation, user.id).await.unwrap();
            } else {
                db.set_password(
                    mutation,
                    user.id,
                    user.auth_version,
                    PasswordHash::from_phc("new record".into()),
                )
                .await
                .unwrap();
                let fresh = session_account(&db, 1).await;
                assert!(
                    service
                        .confirm_enrollment(
                            &db,
                            request(),
                            authorized(&fresh, 1),
                            draft,
                            &code,
                            &rt
                        )
                        .await
                        .unwrap()
                        .is_none()
                );
            }
            // Even an in-flight request authenticated before the update
            // cannot enroll using the old account version.
            let audit = db.list_audit(page()).await.unwrap().items;
            assert!(
                service
                    .confirm_enrollment(&db, request(), session, draft, &code, &rt)
                    .await
                    .unwrap()
                    .is_none()
            );
            let login = db.lookup_login(&user.username).await.unwrap().unwrap();
            assert!(login.totp.is_none());
            assert_eq!(login.user.status == AccountStatus::Disabled, disable);
            assert!(
                db.list_recovery_codes(user.id, page())
                    .await
                    .unwrap()
                    .items
                    .is_empty()
            );
            assert_eq!(db.list_audit(page()).await.unwrap().items, audit);
        });
    }
}

fn from_manual_key(provisioning: &TotpProvisioning) -> Totp {
    Builder::new()
        .with_secret(Secret::try_from_base32(provisioning.manual_key()).unwrap())
        .build()
        .unwrap()
}

#[test]
fn rfc_6238_appendix_b_sha1_with_six_digits() {
    // In the six-digit profile the last six digits of the RFC's eight-digit
    // codes are the expected result, including leading zeroes.
    let totp = profile(Secret::new_stack(RFC_SEED)).build().unwrap();
    for (now, code) in [
        (59, "287082"),
        (1_111_111_109, "081804"),
        (1_111_111_111, "050471"),
        (1_234_567_890, "005924"),
        (2_000_000_000, "279037"),
        (20_000_000_000, "353130"),
    ] {
        let verified = verified_step(&totp, code, at(now)).unwrap().unwrap();
        assert_eq!(verified.step, u64::try_from(now / 30).unwrap());
    }
    for invalid in ["94287082", "28708", "28708 ", "+87082", "２87082"] {
        assert!(verified_step(&totp, invalid, at(59)).unwrap().is_none());
    }
}

#[test]
fn ad_5_proof_window_follows_matched_step_not_verification_time() {
    let totp = profile(Secret::new_stack(RFC_SEED))
        .with_skew(1)
        .build()
        .unwrap();
    // The RFC's first vector is for step 1. It can be presented at step
    // 0, 1 or 2, but a proof prepared in any of them expires at second 90.
    let last_micros = Timestamp::from_unix_micros(at(90).as_unix_micros() - 1);
    for arrival in [at(0), at(59), last_micros] {
        let proof = verified_step(&totp, "287082", arrival).unwrap().unwrap();
        assert_eq!(proof.step, 1);
        assert_eq!(proof.valid_from, at(0));
        assert_eq!(proof.expires_at, at(90));
        assert!(proof.is_valid_at(last_micros));
        assert!(!proof.is_valid_at(at(90)));
        assert!(!proof.is_valid_at(at(-1)));
    }
    assert!(verified_step(&totp, "287082", at(90)).unwrap().is_none());
    let too_early = Timestamp::from_unix_micros(at(1_111_111_050).as_unix_micros() - 1);
    assert!(verified_step(&totp, "081804", too_early).unwrap().is_none());
    assert!(
        verified_step(&totp, "081804", at(1_111_111_050))
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        verified_step(&totp, "287082", at(-1)),
        Err(TotpError::Clock)
    ));

    let enrollment = profile(Secret::new_stack(RFC_SEED))
        .with_skew(0)
        .build()
        .unwrap();
    assert!(
        verified_step(&enrollment, "287082", at(29))
            .unwrap()
            .is_none()
    );
    let proof = verified_step(&enrollment, "287082", at(59))
        .unwrap()
        .unwrap();
    assert_eq!(proof.valid_from, at(30));
    assert_eq!(proof.expires_at, at(60));
    assert!(!proof.is_valid_at(at(60)));
    assert!(
        verified_step(&enrollment, "287082", at(60))
            .unwrap()
            .is_none()
    );
}

#[test]
fn enrollment_provisions_the_same_seed_in_text_uri_and_encrypted_record() {
    let rt = Simulation::new(42);
    let rng = rt.runtime();
    let user = account(1);
    let service = TotpService::new(&[9; 32]);
    let (encrypted, provisioning) = service
        .prepare_provisioning(&user, "Braid Example", &rng)
        .unwrap();
    assert_eq!(provisioning.manual_key().len(), 32);
    assert!(
        provisioning
            .manual_key()
            .bytes()
            .all(|byte| matches!(byte, b'A'..=b'Z' | b'2'..=b'7'))
    );
    let uri = provisioning.uri();
    assert_eq!(
        uri,
        format!(
            "otpauth://totp/Braid%20Example:alice%2Bqa%40example%2Etest?secret={}&issuer=Braid%20Example",
            provisioning.manual_key()
        )
    );
    assert!(provisioning.qr_svg().contains("<svg"));
    assert!(!provisioning.qr_svg().contains(uri));
    let app = from_manual_key(&provisioning);
    let code = app.generate(59).to_string();
    let ciphertext = encrypted.as_ciphertext();
    assert!(
        !ciphertext
            .windows(SEED_BYTES)
            .any(|bytes| bytes == app.secret().as_bytes())
    );
    let restored = EncryptedTotpSecret::from_ciphertext(ciphertext.to_vec());
    let checked = service
        .verify(&user, &restored, &code, at(59))
        .unwrap()
        .unwrap();
    assert_eq!(checked.step, 1);
    assert_eq!(checked.expires_at, at(90));

    assert!(matches!(
        service.verify(&account(2), &restored, &code, at(59)),
        Err(TotpError::Storage)
    ));
    assert!(matches!(
        TotpService::new(&[8; 32]).verify(&user, &restored, &code, at(59)),
        Err(TotpError::Storage)
    ));
    let (again, _) = service
        .prepare_provisioning(&user, "Braid Example", &rng)
        .unwrap();
    assert_ne!(
        &ciphertext[1..1 + NONCE_BYTES],
        &again.as_ciphertext()[1..1 + NONCE_BYTES]
    );

    for invalid in [
        ciphertext[..ciphertext.len() - 1].to_vec(),
        changed(ciphertext, 0),
        changed(ciphertext, 1),
        changed(ciphertext, 1 + NONCE_BYTES),
        changed(ciphertext, ciphertext.len() - 1),
    ] {
        assert!(matches!(
            service.verify(
                &user,
                &EncryptedTotpSecret::from_ciphertext(invalid),
                &code,
                at(59)
            ),
            Err(TotpError::Storage),
        ));
    }
}

fn changed(ciphertext: &[u8], index: usize) -> Vec<u8> {
    let mut invalid = ciphertext.to_vec();
    invalid[index] ^= 1;
    invalid
}

#[test]
fn ad_6_verification_refuses_a_disabled_account() {
    let rt = Simulation::new(7);
    let rng = rt.runtime();
    let service = TotpService::new(&[9; 32]);
    let user = account(1);
    let (secret, provisioning) = service.prepare_provisioning(&user, "Braid", &rng).unwrap();
    let app = from_manual_key(&provisioning);
    let code = app.generate(59).to_string();
    let mut disabled = user;
    disabled.status = AccountStatus::Disabled;
    assert!(
        service
            .verify(&disabled, &secret, &code, at(59))
            .unwrap()
            .is_none()
    );
}

#[test]
fn recovery_codes_match_the_shared_format_and_only_the_recovery_purpose() {
    let rt = Simulation::new(7);
    let rng = rt.runtime();
    let user = account(1);
    let (rows, codes) = mint_recovery_codes(user.id, at(59), &rng).unwrap();
    assert_eq!(codes.iter().len(), 10);
    assert_eq!(rows.len(), 10);
    for (i, (code, row)) in codes.iter().zip(&rows).enumerate() {
        let hex = code.strip_prefix("brd_recovery_").unwrap();
        assert_eq!(hex.len(), 64);
        assert!(
            hex.bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        );
        let hash = &row.issued.hash;
        assert!(hash.ct_eq(&recovery_code_hash(code).unwrap()));
        assert_eq!(hex::encode(row.issued.display_hint), hex[..8]);
        let meta = codes.0[i].stored().metadata();
        assert_eq!(meta.subject, CredentialSubject::Account(user.id));
        assert_eq!(meta.kind, CredentialKind::RecoveryCode);
        assert!(meta.expires_at.is_none());
        assert!(
            rows[..i]
                .iter()
                .all(|other| other.id != row.id && !hash.ct_eq(&other.issued.hash))
        );
        for &kind in CredentialKind::ALL {
            if kind != CredentialKind::RecoveryCode {
                assert!(kind.digest(code).is_none());
                let retagged = format!("{}{hex}", kind.wire_prefix());
                assert!(recovery_code_hash(&retagged).is_none());
                assert_ne!(kind.digest(&retagged).unwrap().as_bytes(), hash.as_bytes());
            }
        }
    }
}

#[test]
fn ad_5_writer_spends_confirmation_and_only_grants_one_session_for_the_next_step() {
    simulate(42, async |rt| {
        let db = MemDb::new(rt.clone());
        let account = provision(&db).await;
        let service = TotpService::new(&[9; 32]);
        let session = authorized(&account, 1);
        let (draft, provisioning) = service
            .begin_enrollment(session, "Braid", &rt)
            .unwrap()
            .unwrap();
        let app = from_manual_key(&provisioning);
        let confirm = app.generate(59).to_string();
        assert!(
            service
                .confirm_enrollment(&db, request(), session, draft, &confirm, &rt)
                .await
                .unwrap()
                .is_some()
        );

        let login = db.lookup_login(&account.username).await.unwrap().unwrap();
        let next = app.generate(60).to_string();
        for (id, code, should_grant) in [(2, &confirm, false), (3, &next, true), (4, &next, false)]
        {
            let pending = start_continuation(&db, &login.user, id, &rt).await;
            let context = db.lookup_pending_password(&pending).await.unwrap().unwrap();
            let factor = service
                .verify_pending(&context, code, rt.now())
                .unwrap()
                .unwrap();
            let proposed = new_session(id);
            let cookie_id = proposed.id;
            let outcome = db
                .complete_password_sign_in(
                    request(),
                    SignInAttempt::Prepared {
                        proof: PasswordCompletion { pending, factor },
                        session: proposed,
                    },
                )
                .await
                .unwrap()
                .value;
            assert!(if should_grant {
                matches!(outcome, SignInOutcome::Granted(_))
            } else {
                matches!(outcome, SignInOutcome::Rejected)
            });
            assert_eq!(
                db.lookup_web_session(cookie_id, &WebSessionHash::from_bytes([id; 32]))
                    .await
                    .unwrap()
                    .is_some(),
                should_grant,
            );
        }
    });
}
