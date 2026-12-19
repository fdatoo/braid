use super::*;
use braid_db::{
    Db, InstanceRole, LoginKey, Mutation, NewUser, NewWebSession, PasswordAttempt, PasswordHash,
    PasswordProof, Request, SetupTokenHash, SignInAttempt, SignInOutcome, WebSessionHash,
};
use braid_db_mem::MemDb;
use braid_rt::{Clock, Runtime};
use braid_types::{Actor, RequestId, WebSessionId};
use rt_sim::{Simulation, Step};
use std::net::Ipv4Addr;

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
    let totp = profile(Secret::new_stack(RFC_SEED)).build().unwrap();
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
}

#[test]
fn enrollment_provisions_the_same_seed_in_text_uri_and_encrypted_record() {
    let rt = Simulation::new(42);
    let rng = rt.runtime();
    let user = account(1);
    let service = TotpService::new(&[9; 32]);
    let (pending, provisioning) = service
        .begin_enrollment(&user, "Braid Example", at(70), &rng)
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
    assert!(
        service
            .confirm_enrollment(&pending, &user, "wrong", at(59), &rng)
            .unwrap()
            .is_none()
    );
    assert!(
        service
            .confirm_enrollment(&pending, &user, &code, at(70), &rng)
            .unwrap()
            .is_none()
    );
    let (enrollment, _) = service
        .confirm_enrollment(&pending, &user, &code, at(59), &rng)
        .unwrap()
        .unwrap();
    assert_eq!(enrollment.confirmed_step.step, 1);
    // Queuing the write past the enrollment deadline cannot spend the step.
    assert_eq!(enrollment.confirmed_step.expires_at, at(70));
    let ciphertext = enrollment.secret.as_ciphertext();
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
        .begin_enrollment(&user, "Braid Example", at(70), &rng)
        .unwrap();
    assert_ne!(
        &ciphertext[1..1 + NONCE_BYTES],
        &again.secret.as_ciphertext()[1..1 + NONCE_BYTES]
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
fn ad_6_pending_enrollment_rejects_wrong_stale_or_disabled_accounts() {
    let rt = Simulation::new(7);
    let rng = rt.runtime();
    let service = TotpService::new(&[9; 32]);
    let user = account(1);
    let (draft, provisioning) = service
        .begin_enrollment(&user, "Braid", at(100), &rng)
        .unwrap();
    let app = from_manual_key(&provisioning);
    let code = app.generate(59).to_string();
    let (enrollment, _) = service
        .confirm_enrollment(&draft, &user, &code, at(59), &rng)
        .unwrap()
        .unwrap();
    let mut stale = user.clone();
    stale.auth_version += 1;
    let mut disabled = user;
    disabled.status = AccountStatus::Disabled;
    for invalid in [account(2), stale, disabled.clone()] {
        assert!(
            service
                .confirm_enrollment(&draft, &invalid, &code, at(59), &rng)
                .unwrap()
                .is_none()
        );
    }
    assert!(
        service
            .verify(&disabled, &enrollment.secret, &code, at(59))
            .unwrap()
            .is_none()
    );
}

#[test]
fn recovery_codes_match_the_shared_format_and_only_the_recovery_purpose() {
    let rt = Simulation::new(7);
    let rng = rt.runtime();
    let service = TotpService::new(&[9; 32]);
    let user = account(1);
    let (draft, provisioning) = service
        .begin_enrollment(&user, "Braid", at(100), &rng)
        .unwrap();
    let app = from_manual_key(&provisioning);
    let code = app.generate(59).to_string();
    let (enrollment, codes) = service
        .confirm_enrollment(&draft, &user, &code, at(59), &rng)
        .unwrap()
        .unwrap();
    assert_eq!(codes.iter().len(), 10);
    assert_eq!(enrollment.recovery_codes.len(), 10);
    for (i, (code, row)) in codes.iter().zip(&enrollment.recovery_codes).enumerate() {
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
            enrollment.recovery_codes[..i]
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
    let mut sim = Simulation::new(42);
    sim.jump_wall(at(59).as_unix_micros());
    let rt = sim.runtime();
    rt.clone().spawn_detached(async move {
        let db = MemDb::new(rt.clone());
        let fixture = account(1);
        let request = Request {
            id: RequestId::from_timestamp(at(0), [1; 10]).unwrap(),
        };
        let session = |n| NewWebSession {
            id: WebSessionId::from_timestamp(at(0), [n; 10]).unwrap(),
            hash: WebSessionHash::from_bytes([n; 32]),
            display_hint: [n; 4],
        };
        db.rotate_setup_token(
            request,
            IssuedCredential {
                hash: SetupTokenHash::from_bytes([1; 32]),
                display_hint: [1; 4],
            },
        )
        .await
        .unwrap();
        db.create_first_admin(
            request,
            SetupTokenHash::from_bytes([1; 32]),
            NewUser {
                id: fixture.id,
                username: fixture.username.clone(),
                email: None,
                password: PasswordHash::from_phc("unused test record".into()),
            },
            session(1),
        )
        .await
        .unwrap();
        let account = db
            .lookup_login(&fixture.username)
            .await
            .unwrap()
            .unwrap()
            .user;
        let service = TotpService::new(&[9; 32]);
        let (draft, provisioning) = service
            .begin_enrollment(&account, "Braid", at(100), &rt)
            .unwrap();
        let app = from_manual_key(&provisioning);
        let confirm = app.generate(59).to_string();
        let (enrollment, _) = service
            .confirm_enrollment(&draft, &account, &confirm, rt.now(), &rt)
            .unwrap()
            .unwrap();
        db.enroll_totp(
            Mutation {
                actor: Actor::User { user: account.id },
                request,
            },
            account.id,
            account.auth_version,
            enrollment,
        )
        .await
        .unwrap();

        let login = db.lookup_login(&fixture.username).await.unwrap().unwrap();
        let seed = login.totp.unwrap();
        let next = app.generate(60).to_string();
        for (id, code, should_grant) in [(2, &confirm, false), (3, &next, true), (4, &next, false)]
        {
            let factor = service
                .verify(&login.user, &seed, code, rt.now())
                .unwrap()
                .unwrap();
            let proposed = session(id);
            let cookie_id = proposed.id;
            let outcome = db
                .redeem_totp_step(
                    request,
                    SignInAttempt::Prepared {
                        proof: (
                            PasswordProof {
                                user: login.user.id,
                                auth_version: login.user.auth_version,
                                attempt: PasswordAttempt::new(
                                    fixture.username.clone(),
                                    Ipv4Addr::LOCALHOST.into(),
                                ),
                                expires_at: at(100),
                            },
                            factor,
                        ),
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
    assert_eq!(sim.step(), Step::Polled);
    assert_eq!(sim.step(), Step::Complete);
}
