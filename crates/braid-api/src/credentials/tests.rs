use super::*;
use braid_db::{
    IssuedCredential, Mutation, NewUser, NewWebSession, PageLimit, PageRequest, PasswordHash,
    Request, SetupTokenHash, WebSession, WebSessionClient,
};
use braid_db_mem::MemDb;
use braid_rt::{Clock, Duration, Runtime};
use braid_types::{Actor, RequestId};
use rt_sim::{Simulation, Step};
use std::{
    future::{Future, ready},
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

fn subject(kind: CredentialKind, seed: [u8; 32]) -> CredentialSubject {
    match kind {
        CredentialKind::SetupToken
        | CredentialKind::PasskeyAuthentication
        | CredentialKind::PasskeyBrowser => CredentialSubject::Instance,
        CredentialKind::Invite => {
            CredentialSubject::Invite(InviteSelector(seed[..16].try_into().unwrap()))
        }
        CredentialKind::WebSession
        | CredentialKind::RecoveryCode
        | CredentialKind::PendingPassword
        | CredentialKind::TrustedDevice
        | CredentialKind::PasskeyRegistration => CredentialSubject::Account(
            UserId::from_timestamp(time(0), seed[..10].try_into().unwrap()).unwrap(),
        ),
    }
}

fn time(micros: i64) -> Timestamp {
    Timestamp::from_unix_micros(micros)
}

struct FixedEntropy([u8; 32]);

impl Rng for FixedEntropy {
    fn fill_bytes(&self, buffer: &mut [u8]) -> io::Result<()> {
        buffer.copy_from_slice(&self.0);
        Ok(())
    }
}

fn immediate<T>(operation: impl Future<Output = T>) -> T {
    match pin!(operation).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => panic!("test hook suspended"),
    }
}

#[test]
fn wa_6_purpose_matrix_against_endpoint_identity() {
    let sim = Simulation::new(6);
    let mut entropy = [0; 32];
    let kinds = CredentialKind::ALL;
    for case in 0..128 {
        sim.runtime().fill_bytes(&mut entropy).unwrap();
        // Reuse the exact same generated secret at every endpoint. Comparing
        // independently generated secrets could hide a missing hash domain.
        let rows: Vec<_> = kinds
            .iter()
            .map(|&kind| {
                mint(
                    kind,
                    subject(kind, entropy),
                    Some(time(2)),
                    &FixedEntropy(entropy),
                )
                .unwrap()
            })
            .collect();

        for (receiver, (&endpoint, row)) in kinds.iter().zip(&rows).enumerate() {
            for (issuer, issued) in rows.iter().enumerate() {
                let presented = issued.bearer();
                let payload = presented.rsplit_once('_').unwrap().1;
                assert_eq!(hex::decode(payload).unwrap(), entropy);
                let relabeled = format!("{}{payload}", endpoint.wire_prefix());
                let expected = (issuer == receiver).then(|| subject(endpoint, entropy));
                // The same secret was deliberately minted under every kind,
                // so compare against the issuer's digest, not the receiver's.
                let issuer_digest = *issued.stored().digest().as_bytes();
                let row_with_issuer_digest =
                    StoredCredential::from_storage(row.stored().metadata(), issuer_digest).unwrap();
                for bearer in [presented, &relabeled] {
                    // Check the digest API as well: writer-backed uses pass
                    // the digest to Db rather than calling StoredCredential::verify.
                    let digest_matches = endpoint
                        .digest(bearer)
                        .is_some_and(|digest| digest.as_bytes() == &issuer_digest);
                    assert_eq!(digest_matches, issuer == receiver, "digest case {case}");
                    let got =
                        immediate(
                            row_with_issuer_digest
                                .verify(endpoint, bearer, time(1), |_| ready(Ok::<_, ()>(true))),
                        )
                        .unwrap();
                    assert_eq!(got, expected, "case {case}, {issuer} -> {receiver}");
                }
                // A caller using the wrong stored row must fail as well.
                let result = immediate(issued.stored().verify(
                    endpoint,
                    presented,
                    time(1),
                    |_| ready(Ok::<_, ()>(true)),
                ))
                .unwrap();
                assert_eq!(result, expected);
            }
        }
    }
}

#[test]
fn wa_6_checks_before_resolving_subject() {
    for &kind in CredentialKind::ALL {
        let entropy = [0xab; 32];
        let owner = subject(kind, entropy);
        let issued = mint(kind, owner, Some(time(2)), &FixedEntropy(entropy)).unwrap();
        let row = issued.stored();
        let digest = *row.digest().as_bytes();
        let mut revoked = row.metadata();
        revoked.revoked = true;
        let revoked = StoredCredential::from_storage(revoked, digest).unwrap();
        let wrong_secret = mint(kind, owner, Some(time(2)), &FixedEntropy([0xcd; 32])).unwrap();
        let short = &issued.bearer()[..issued.bearer().len() - 1];
        let noncanonical = format!("{}{}", kind.wire_prefix(), "AB".repeat(32));
        for (row, bearer, now) in [
            (row, issued.bearer(), time(2)),
            (row, issued.bearer(), time(3)),
            (&revoked, issued.bearer(), time(1)),
            (row, wrong_secret.bearer(), time(1)),
            (row, short, time(1)),
            (row, &noncanonical, time(1)),
        ] {
            assert_eq!(
                immediate(row.verify(
                    kind,
                    bearer,
                    now,
                    |_| -> std::future::Ready<Result<bool, ()>> {
                        panic!("invalid credential reached the live check")
                    }
                )),
                Ok(None)
            );
        }
        assert_eq!(
            immediate(row.verify(kind, issued.bearer(), time(1), |resolved| {
                assert_eq!(resolved, owner);
                ready(Err("live store unavailable"))
            })),
            Err("live store unavailable")
        );
        let display = row.metadata().display_prefix();
        assert!(issued.bearer().starts_with(&display));
        assert_eq!(display.len(), kind.wire_prefix().len() + 8);
    }
}

#[test]
fn wa_6_mint_refuses_entropy_failure_and_invalid_subject() {
    struct Failed;

    impl Rng for Failed {
        fn fill_bytes(&self, buffer: &mut [u8]) -> io::Result<()> {
            buffer[0] = 42;
            Err(io::Error::other("entropy unavailable"))
        }
    }

    assert!(matches!(
        mint(CredentialKind::SetupToken, CredentialSubject::Instance, None, &Failed),
        Err(error) if error.kind() == io::ErrorKind::Other
    ));
    assert!(matches!(
        mint(CredentialKind::WebSession, CredentialSubject::Instance, Some(time(2)), &Failed),
        Err(error) if error.kind() == io::ErrorKind::InvalidInput
    ));
    assert!(matches!(
        mint(CredentialKind::WebSession, subject(CredentialKind::WebSession, [1; 32]), None, &Failed),
        Err(error) if error.kind() == io::ErrorKind::InvalidInput
    ));
}

fn finish(sim: &mut Simulation) {
    for _ in 0..200 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => panic!("simulation stalled:\n{}", sim.trace()),
            _ => {}
        }
    }
    panic!("simulation step limit exceeded:\n{}", sim.trace());
}

#[test]
fn wa_5_every_kind_rechecks_live_authority_on_next_request() {
    for seed in crate::simulation_seeds() {
        let mut sim = Simulation::new(seed);
        let rt = sim.runtime();
        let client = rt.clone();
        rt.spawn_detached(async move {
            for &kind in CredentialKind::ALL {
                let owner = subject(kind, [0x42; 32]);
                let issued = mint(kind, owner, Some(time(1_000)), &client).unwrap();
                let live = Arc::new(AtomicBool::new(true));
                let first = issued
                    .stored()
                    .verify(kind, issued.bearer(), client.now(), |resolved| {
                        assert_eq!(resolved, owner);
                        ready(Ok::<_, ()>(live.load(Ordering::SeqCst)))
                    })
                    .await;
                assert_eq!(first, Ok(Some(owner)));
                let admin = live.clone();
                let timer = client.clone();
                client
                    .spawn(async move {
                        timer.sleep(Duration::from_micros(1)).await;
                        admin.store(false, Ordering::SeqCst);
                    })
                    .join()
                    .await
                    .unwrap();
                let second = issued
                    .stored()
                    .verify(kind, issued.bearer(), client.now(), |resolved| {
                        assert_eq!(resolved, owner);
                        ready(Ok::<_, ()>(live.load(Ordering::SeqCst)))
                    })
                    .await;
                assert_eq!(second, Ok(None), "{kind:?} accepted after live revocation");
            }
        });
        finish(&mut sim);
    }
}

#[test]
fn wa_5_web_session_rejected_after_committed_revocation() {
    check_web_session_after_authority_loss(AuthorityLoss::SessionRevoked);
}

#[test]
fn wa_5_web_session_rejected_after_account_disabled() {
    check_web_session_after_authority_loss(AuthorityLoss::AccountDisabled);
}

#[derive(Clone, Copy)]
enum AuthorityLoss {
    SessionRevoked,
    AccountDisabled,
}

fn check_web_session_after_authority_loss(loss: AuthorityLoss) {
    for seed in crate::simulation_seeds() {
        let mut sim = Simulation::new(seed);
        let rt = sim.runtime();
        let client = rt.clone();
        rt.spawn_detached(async move {
            let db = MemDb::new(client.clone());
            let now = client.now();
            let user = UserId::from_timestamp(now, [1; 10]).unwrap();
            let id = WebSessionId::from_timestamp(now, [2; 10]).unwrap();
            let request = Request {
                id: RequestId::from_timestamp(now, [3; 10]).unwrap(),
            };
            let setup = mint(
                CredentialKind::SetupToken,
                CredentialSubject::Instance,
                None,
                &client,
            )
            .unwrap();
            let expires_at = WebSession::expiry_for_grant(now).unwrap();
            let device = WebSessionClient::new("Test browser", "192.0.2.10".parse().unwrap());
            let cookie = mint(
                CredentialKind::WebSession,
                CredentialSubject::Account(user),
                Some(expires_at),
                &client,
            )
            .unwrap();
            let setup_digest = || SetupTokenHash::from_bytes(*setup.stored().digest().as_bytes());
            db.rotate_setup_token(
                request,
                IssuedCredential {
                    hash: setup_digest(),
                    display_hint: setup.stored().metadata().display_hint,
                },
            )
            .await
            .unwrap();
            db.create_first_admin(
                request,
                setup_digest(),
                NewUser {
                    id: user,
                    username: braid_db::LoginKey::new("admin").unwrap(),
                    email: None,
                    password: PasswordHash::from_phc("test fixture".into()),
                },
                NewWebSession {
                    id,
                    hash: WebSessionHash::from_bytes(*cookie.stored().digest().as_bytes()),
                    display_hint: cookie.stored().metadata().display_hint,
                    client: device.clone(),
                },
            )
            .await
            .unwrap();
            let page = || PageRequest {
                after: None,
                limit: PageLimit::new(10).unwrap(),
            };
            let listed = db.list_web_sessions(user, page()).await.unwrap();
            let debug = format!("{listed:?}");
            let digest = cookie.stored().digest().as_bytes();
            assert!(!debug.contains(cookie.bearer()));
            assert!(!debug.contains(&hex::encode(digest)));
            assert!(!debug.contains(&format!("{digest:?}")));
            assert_eq!(
                listed.items,
                [
                    WebSession::for_grant(id, now, cookie.stored().metadata().display_hint, device)
                        .unwrap()
                ]
            );
            assert_eq!(
                authenticate_web_session(&db, id, cookie.bearer())
                    .await
                    .unwrap()
                    .unwrap()
                    .id,
                user
            );
            let writer = db.clone();
            client
                .spawn(async move {
                    let mutation = Mutation {
                        actor: Actor::User { user },
                        request,
                    };
                    match loss {
                        AuthorityLoss::SessionRevoked => {
                            writer.revoke_web_session(mutation, id, id).await
                        }
                        AuthorityLoss::AccountDisabled => writer.disable_user(mutation, user).await,
                    }
                })
                .join()
                .await
                .unwrap()
                .unwrap();
            assert!(
                authenticate_web_session(&db, id, cookie.bearer())
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(
                db.list_web_sessions(user, page())
                    .await
                    .unwrap()
                    .items
                    .is_empty()
            );
        });
        finish(&mut sim);
    }
}
