use super::*;
use crate::{
    ROUTES,
    http::{SessionCookies, Verifier, VerifyRequest},
    identity::totp::EnrollmentSession,
};
use braid_db::{
    AccountStatus, AuditAction, AuditResult, Db, EncryptedTotpSecret, IssuedCredential, LoginKey,
    Mutation, NewRecoveryCode, NewUser, NewWebSession, PageLimit, PageRequest, PasskeyName,
    PasswordHash, RecoveryCodeHash, Request, SetupTokenHash, TotpEnrollment, User,
    VerifiedTotpStep, WebSessionClient, WebSessionHash,
};
use braid_db_mem::MemDb;
use braid_rt::{Clock, Duration, Runtime};
use braid_types::{Actor, RecoveryCodeId, RequestId, Timestamp, WebSessionId};
use http::{HeaderMap, Uri, header};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use rt_sim::{SimRuntime, Simulation, Step};
use serde_json::Value;
use sha2::{Digest, Sha256};

// WebAuthn Level 3 §16.2, published ES256 public test key and credential ID.
const PRIVATE_KEY: &str = "6e68e7a58484a3264f66b77f5d6dc5bc36a47085b615c9727ab334e8c369c2ee";
const CREDENTIAL_ID: &str = "f91f391db4c9b2fde0ea70189cba3fb63f579ba6122b33ad94ff3ec330084be4";
const ORIGIN: &str = "https://example.org:7443";
const RP: &str = "example.org";
const CHALLENGE: &[u8] = &[0x42; 32];
const UP: u8 = 1;
const UV: u8 = 4;
const AT: u8 = 64;

fn subject(n: u8) -> UserId {
    UserId::from_timestamp(braid_types::Timestamp::from_unix_micros(0), [n; 10]).unwrap()
}

fn relying_party() -> PasskeyRelyingParty {
    PasskeyRelyingParty::from_public_url(&format!("{ORIGIN}/")).unwrap()
}

fn session_client() -> WebSessionClient {
    WebSessionClient::new("Passkey browser", "2001:db8::1".parse().unwrap())
}

fn key() -> SigningKey {
    SigningKey::from_slice(&hex::decode(PRIVATE_KEY).unwrap()).unwrap()
}

fn client_data(kind: &str, origin: &str, challenge: &[u8], cross_origin: bool) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "type": kind, "origin": origin, "challenge": Passki::base64_encode(challenge),
        "crossOrigin": cross_origin
    }))
    .unwrap()
}

fn auth_data(rp: &str, flags: u8, count: u32) -> Vec<u8> {
    let mut bytes = Sha256::digest(rp.as_bytes()).to_vec();
    bytes.push(flags);
    bytes.extend(count.to_be_bytes());
    bytes
}

fn credential_id() -> String {
    Passki::base64_encode(&hex::decode(CREDENTIAL_ID).unwrap())
}

fn registration_wire(origin: &str, challenge: &[u8], flags: u8, count: u32) -> Value {
    use ciborium::Value::{Bytes, Integer, Map, Text};
    let id = hex::decode(CREDENTIAL_ID).unwrap();
    let mut auth = auth_data(RP, flags | AT, count);
    auth.extend([0; 16]); // anonymous AAGUID
    auth.extend((id.len() as u16).to_be_bytes());
    auth.extend(id);
    let coordinates = key().verifying_key().to_sec1_point(false);
    let (x, y) = (coordinates.x().unwrap(), coordinates.y().unwrap());
    ciborium::into_writer(
        &Map(vec![
            (Integer(1.into()), Integer(2.into())),    // EC2
            (Integer(3.into()), Integer((-7).into())), // ES256
            (Integer((-1).into()), Integer(1.into())), // P-256
            (Integer((-2).into()), Bytes(x.to_vec())),
            (Integer((-3).into()), Bytes(y.to_vec())),
        ]),
        &mut auth,
    )
    .unwrap();
    let mut attestation = Vec::new();
    ciborium::into_writer(
        &Map(vec![
            (Text("fmt".into()), Text("none".into())),
            (Text("attStmt".into()), Map(vec![])),
            (Text("authData".into()), Bytes(auth)),
        ]),
        &mut attestation,
    )
    .unwrap();
    json!({
        "id": credential_id(), "rawId": credential_id(), "type": "public-key",
        "response": {
            "clientDataJSON": Passki::base64_encode(&client_data("webauthn.create", origin, challenge, false)),
            "attestationObject": Passki::base64_encode(&attestation),
            "transports": ["internal"]
        },
        "clientExtensionResults": {}
    })
}

fn assertion_wire(client: &[u8], authenticator: &[u8], owner: UserId) -> Value {
    let mut message = authenticator.to_vec();
    message.extend(Sha256::digest(client));
    let signature: Signature = key().sign(&message);
    json!({
        "id": credential_id(), "rawId": credential_id(), "type": "public-key",
        "response": {
            "clientDataJSON": Passki::base64_encode(client),
            "authenticatorData": Passki::base64_encode(authenticator),
            "signature": Passki::base64_encode(signature.to_der().as_bytes()),
            "userHandle": Passki::base64_encode(owner.as_bytes())
        },
        "clientExtensionResults": {}
    })
}

fn registered(count: u32) -> StoredPasskey {
    relying_party()
        .verify_registration(
            CHALLENGE,
            subject(1),
            "alice",
            &serde_json::from_value(registration_wire(ORIGIN, CHALLENGE, UP | UV, count)).unwrap(),
        )
        .unwrap()
}

#[test]
fn derives_rp_and_exact_origin_from_public_url() {
    let rp = PasskeyRelyingParty::from_public_url("https://EXAMPLE.ORG:7443/forge").unwrap();
    assert_eq!(rp.0.rp_id, RP);
    assert_eq!(rp.0.rp_origins, [ORIGIN]);
    for url in [
        "http://example.org",
        "https://alice@example.org",
        "https://example.org?query",
        "https://example.org#fragment",
        "https://127.0.0.1",
        "file:///example.org",
    ] {
        assert!(PasskeyRelyingParty::from_public_url(url).is_err(), "{url}");
    }
    assert!(PasskeyRelyingParty::from_public_url("http://localhost:7420").is_ok());

    let registration = rp.registration_options(CHALLENGE, subject(1), "alice", &[]);
    let options = &registration["publicKey"];
    assert_eq!(options["rp"]["id"], RP);
    assert_eq!(
        options["user"]["id"],
        Passki::base64_encode(subject(1).as_bytes())
    );
    assert_eq!(options["challenge"], Passki::base64_encode(CHALLENGE));
    assert_eq!(options["attestation"], "none");
    assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
    assert_eq!(
        options["authenticatorSelection"]["userVerification"],
        "required"
    );
    let assertion = rp.authentication_options(CHALLENGE);
    assert_eq!(assertion["publicKey"]["rpId"], RP);
    assert_eq!(assertion["publicKey"]["userVerification"], "required");
    assert_eq!(assertion["publicKey"]["allowCredentials"], json!([]));
}

#[test]
fn registration_verifies_challenge_origin_uv_and_id() {
    let rp = relying_party();
    let verify = |response| rp.verify_registration(CHALLENGE, subject(1), "alice", &response);
    assert_eq!(registered(31).counter, 31);
    for wire in [
        registration_wire("https://example.org", CHALLENGE, UP | UV, 0),
        registration_wire("https://evil.example.org:7443", CHALLENGE, UP | UV, 0),
        registration_wire(ORIGIN, b"wrong challenge", UP | UV, 0),
        registration_wire(ORIGIN, CHALLENGE, UP, 0),
    ] {
        assert!(verify(serde_json::from_value(wire).unwrap()).is_err());
    }
    let mut wire = registration_wire(ORIGIN, CHALLENGE, UP | UV, 0);
    wire["rawId"] = json!("AA");
    assert!(verify(serde_json::from_value(wire).unwrap()).is_err());
}

#[test]
fn registration_accepts_only_an_empty_none_attestation_statement() {
    let rp = relying_party();
    let verify = |response| rp.verify_registration(CHALLENGE, subject(1), "alice", &response);
    let wire = registration_wire(ORIGIN, CHALLENGE, UP | UV, 0);
    let field = &wire["response"]["attestationObject"];
    let valid = Passki::base64_decode(field.as_str().unwrap()).unwrap();
    assert!(verify(serde_json::from_value(wire.clone()).unwrap()).is_ok());
    for (field, replacement) in [
        ("fmt", ciborium::Value::Text("packed".into())),
        (
            "attStmt",
            ciborium::Value::Map(vec![(
                ciborium::Value::Text("extra".into()),
                ciborium::Value::Null,
            )]),
        ),
    ] {
        let mut attestation: ciborium::Value = ciborium::from_reader(valid.as_slice()).unwrap();
        let member = attestation
            .as_map_mut()
            .unwrap()
            .iter_mut()
            .find(|(key, _)| key.as_text() == Some(field))
            .unwrap();
        member.1 = replacement;
        let mut invalid = Vec::new();
        ciborium::into_writer(&attestation, &mut invalid).unwrap();
        let mut wire = wire.clone();
        wire["response"]["attestationObject"] = json!(Passki::base64_encode(&invalid));
        assert!(verify(serde_json::from_value(wire).unwrap()).is_err());
    }
}

#[test]
fn assertion_requires_exact_origin_rp_uv_owner_and_signature() {
    let rp = relying_party();
    let stored = registered(4);
    let owner = subject(1);
    let auth = auth_data(RP, UP | UV, 5);
    let good = client_data("webauthn.get", ORIGIN, CHALLENGE, false);
    let verify = |wire| {
        rp.verify_authentication(
            CHALLENGE,
            owner,
            &serde_json::from_value(wire).unwrap(),
            &stored,
        )
    };
    assert_eq!(
        verify(assertion_wire(&good, &auth, owner)).unwrap().counter,
        5
    );
    for client in [
        client_data("webauthn.get", "https://example.org", CHALLENGE, false),
        client_data("webauthn.get", ORIGIN, b"wrong challenge", false),
        client_data("webauthn.get", ORIGIN, CHALLENGE, true),
        client_data("webauthn.create", ORIGIN, CHALLENGE, false),
    ] {
        assert!(verify(assertion_wire(&client, &auth, owner)).is_err());
    }
    let mut no_handle = assertion_wire(&good, &auth, owner);
    no_handle["response"]
        .as_object_mut()
        .unwrap()
        .remove("userHandle");
    let mut bad_signature = assertion_wire(&good, &auth, owner);
    bad_signature["response"]["signature"] = json!("AA");
    let mut client: Value = serde_json::from_slice(&good).unwrap();
    client["topOrigin"] = json!("https://other.example.org");
    let outside_frame = assertion_wire(&serde_json::to_vec(&client).unwrap(), &auth, owner);
    for wire in [
        assertion_wire(&good, &auth_data(RP, UP, 5), owner),
        assertion_wire(&good, &auth_data("wrong.example.org", UP | UV, 5), owner),
        assertion_wire(&good, &auth, subject(2)),
        no_handle,
        bad_signature,
        outside_frame,
    ] {
        assert!(verify(wire).is_err());
    }
}

#[test]
fn counterless_passkeys_work_but_non_increasing_nonzero_counters_are_rejected() {
    let rp = relying_party();
    let owner = subject(1);
    let data = client_data("webauthn.get", ORIGIN, CHALLENGE, false);
    let verify = |stored, counter| {
        let wire = assertion_wire(&data, &auth_data(RP, UP | UV, counter), owner);
        rp.verify_authentication(
            CHALLENGE,
            owner,
            &serde_json::from_value(wire).unwrap(),
            &registered(stored),
        )
    };
    for (stored, counter) in [(0, 0), (0, 1), (1, 4)] {
        assert_eq!(verify(stored, counter).unwrap().counter, counter);
    }
    for (stored, counter) in [(1, 0), (3, 2), (3, 3)] {
        assert!(matches!(
            verify(stored, counter),
            Err(CeremonyError::CounterRegression)
        ));
    }
}

fn request(n: u8) -> Request {
    Request {
        id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [n; 10]).unwrap(),
    }
}

fn page<C>() -> PageRequest<C> {
    PageRequest {
        after: None,
        limit: PageLimit::new(32).unwrap(),
    }
}

fn options_challenge(options: &Value) -> Vec<u8> {
    Passki::base64_decode(options["publicKey"]["challenge"].as_str().unwrap()).unwrap()
}

async fn account(db: &MemDb) -> User {
    db.lookup_login(&LoginKey::new("alice").unwrap())
        .await
        .unwrap()
        .unwrap()
        .user
}

async fn provision(db: &MemDb, rt: &SimRuntime, count: u32) -> (PasskeyService, WebSessionId) {
    let owner = subject(1);
    let now = rt.now();
    let web = WebSessionId::from_timestamp(now, [1; 10]).unwrap();
    let setup = || SetupTokenHash::from_bytes([1; 32]);
    db.rotate_setup_token(
        request(1),
        IssuedCredential {
            hash: setup(),
            display_hint: [1; 4],
        },
    )
    .await
    .unwrap();
    db.create_first_admin(
        request(2),
        setup(),
        NewUser {
            id: owner,
            username: LoginKey::new("alice").unwrap(),
            email: None,
            password: PasswordHash::from_phc("fixture: never presented".into()),
        },
        NewWebSession {
            id: web,
            hash: WebSessionHash::from_bytes([2; 32]),
            display_hint: [2; 4],
            client: session_client(),
        },
    )
    .await
    .unwrap();
    db.enroll_totp(
        Mutation {
            request: request(3),
            actor: Actor::User { user: owner },
        },
        owner,
        account(db).await.auth_version,
        TotpEnrollment {
            session: web,
            monotonic_deadline: u64::MAX,
            secret: EncryptedTotpSecret::from_ciphertext(vec![0]),
            confirmed_step: VerifiedTotpStep {
                step: 0,
                valid_from: now,
                expires_at: Timestamp::from_unix_micros(now.as_unix_micros() + 1_000_000),
            },
            recovery_codes: vec![NewRecoveryCode {
                id: RecoveryCodeId::from_timestamp(now, [3; 10]).unwrap(),
                issued: IssuedCredential {
                    hash: RecoveryCodeHash::from_bytes([3; 32]),
                    display_hint: [3; 4],
                },
            }],
        },
    )
    .await
    .unwrap();
    let service = PasskeyService::from_public_url(ORIGIN, SessionCookies::default()).unwrap();
    let current = account(db).await;
    let enrollment = EnrollmentSession {
        id: web,
        account: &current,
    };
    let options = service
        .begin_registration(db, enrollment, rt)
        .await
        .unwrap()
        .unwrap();
    let response = serde_json::from_value(registration_wire(
        ORIGIN,
        &options_challenge(&options),
        UP | UV,
        count,
    ))
    .unwrap();
    let name = || PasskeyName::new("Laptop").unwrap();
    assert!(
        service
            .finish_registration(db, enrollment, request(4), name(), &response, rt)
            .await
            .unwrap()
    );
    assert!(
        !service
            .finish_registration(db, enrollment, request(5), name(), &response, rt)
            .await
            .unwrap()
    );
    (service, web)
}

fn response_for(started: &AuthenticationStarted, count: u32) -> AuthenticationCredential {
    let challenge = options_challenge(&started.options);
    serde_json::from_value(assertion_wire(
        &client_data("webauthn.get", ORIGIN, &challenge, false),
        &auth_data(RP, UP | UV, count),
        subject(1),
    ))
    .unwrap()
}

fn run<F: Future<Output = ()> + Send + 'static>(
    seed: u64,
    test: impl FnOnce(SimRuntime, MemDb) -> F,
) {
    let mut sim = Simulation::new(seed);
    let rt = sim.runtime();
    let db = MemDb::new(rt.clone());
    rt.clone().spawn_detached(test(rt, db));
    let done = (0..1000)
        .map(|_| sim.step())
        .find(|step| matches!(step, Step::Complete | Step::Stalled));
    assert_eq!(done, Some(Step::Complete), "seed {seed}");
}

#[test]
fn dst_passkey_grants_without_password_or_totp_and_audits_the_counter() {
    for seed in crate::simulation_seeds() {
        run(seed, async |rt, db| {
            let (service, bootstrap) = provision(&db, &rt, 3).await;
            let first = service.begin_authentication(&rt).unwrap();
            let wrong_browser = service.begin_authentication(&rt).unwrap();
            let response = response_for(&first, 4);
            assert!(
                service
                    .finish_authentication(
                        &db,
                        request(6),
                        wrong_browser.browser_binding(),
                        &response,
                        session_client(),
                        &rt
                    )
                    .await
                    .unwrap()
                    .is_none()
            );
            let metadata = db
                .list_passkeys(subject(1), page())
                .await
                .unwrap()
                .items
                .remove(0);
            assert_eq!(metadata.name.as_str(), "Laptop");
            assert_eq!(metadata.last_used_at, None);
            let owner = Actor::User { user: subject(1) };
            let rename = db
                .rename_passkey(
                    Mutation {
                        request: request(7),
                        actor: owner.clone(),
                    },
                    subject(1),
                    &metadata.id,
                    PasskeyName::new("Work laptop").unwrap(),
                )
                .await
                .unwrap();
            rt.sleep(Duration::from_millis(10)).await;
            let granted = service
                .finish_authentication(
                    &db,
                    request(8),
                    first.browser_binding(),
                    &response,
                    session_client(),
                    &rt,
                )
                .await
                .unwrap()
                .unwrap();
            let session = granted.session().clone();
            assert_ne!(session.id, bootstrap);
            assert_eq!(session.client, Some(session_client()));
            let mut headers = HeaderMap::new();
            granted.issue(rt.now()).unwrap().apply(&mut headers);
            assert!(headers[header::SET_COOKIE].is_sensitive());
            assert!(headers["x-csrf-token"].is_sensitive());
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            let cookie = headers[header::SET_COOKIE].to_str().unwrap();
            assert!(cookie.ends_with("; HttpOnly; SameSite=Lax; Secure"));
            let pair = cookie.split_once(';').unwrap().0;
            assert!(pair.starts_with("__Host-braid_session="));
            let mut request_headers = HeaderMap::new();
            request_headers.insert(header::COOKIE, pair.parse().unwrap());
            let verified = SessionCookies::default()
                .verify(
                    &db,
                    VerifyRequest {
                        id: request(8).id,
                        peer: "127.0.0.1:7420".parse().unwrap(),
                        route: ROUTES[0].spec(),
                        uri: &Uri::from_static("/healthz"),
                        headers: &request_headers,
                    },
                )
                .await
                .unwrap();
            assert_eq!(verified.actor, owner);
            assert_eq!(verified.web_session, Some(session.id));
            assert!(
                service
                    .finish_authentication(
                        &db,
                        request(9),
                        first.browser_binding(),
                        &response,
                        session_client(),
                        &rt,
                    )
                    .await
                    .unwrap()
                    .is_none()
            );
            let used = db
                .list_passkeys(subject(1), page())
                .await
                .unwrap()
                .items
                .remove(0);
            assert_eq!(used.name.as_str(), "Work laptop");
            assert_eq!(used.created_at, metadata.created_at);
            assert_eq!(used.last_used_at, Some(session.created_at));
            assert!(used.last_used_at > Some(used.created_at));

            let backwards = service.begin_authentication(&rt).unwrap();
            assert!(
                service
                    .finish_authentication(
                        &db,
                        request(10),
                        backwards.browser_binding(),
                        &response_for(&backwards, 3),
                        session_client(),
                        &rt,
                    )
                    .await
                    .unwrap()
                    .is_none()
            );
            let audit = db.list_audit(page()).await.unwrap().items;
            let denial = audit.last().unwrap();
            assert_eq!(denial.action, AuditAction::PasskeyCounterRegression);
            assert_eq!(denial.actor, Actor::Anonymous);
            assert_eq!(denial.result, AuditResult::Denied);
            assert_eq!(
                db.list_passkeys(subject(1), page()).await.unwrap().items,
                [used]
            );
            assert_eq!(
                db.list_web_sessions(subject(1), page())
                    .await
                    .unwrap()
                    .items
                    .len(),
                2
            );
            assert_eq!(
                audit
                    .iter()
                    .find(|row| row.seq == rename.seq)
                    .unwrap()
                    .action,
                AuditAction::PasskeyRenamed(subject(1))
            );

            db.remove_passkey(
                Mutation {
                    request: request(11),
                    actor: owner,
                },
                subject(1),
                &metadata.id,
            )
            .await
            .unwrap();
            let removed = service.begin_authentication(&rt).unwrap();
            assert!(
                service
                    .finish_authentication(
                        &db,
                        request(12),
                        removed.browser_binding(),
                        &response_for(&removed, 5),
                        session_client(),
                        &rt,
                    )
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(
                db.list_passkeys(subject(1), page())
                    .await
                    .unwrap()
                    .items
                    .is_empty()
            );
        });
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(24))]
    #[test]
    fn ad_6_disabled_account_never_gets_a_passkey_session(
        seed in proptest::num::u64::ANY, counter in 0..u32::MAX, disable_before_challenge in proptest::bool::ANY,
    ) {
        run(seed, async move |rt, db| {
            let (service, _) = provision(&db, &rt, 0).await;
            let disable = || db.disable_user(Mutation {
                request: request(6), actor: Actor::User { user: subject(1) },
            }, subject(1));
            if disable_before_challenge {
                disable().await.unwrap();
            }
            let started = service.begin_authentication(&rt).unwrap();
            let response = response_for(&started, counter);
            if !disable_before_challenge {
                disable().await.unwrap();
            }
            let disabled = account(&db).await;
            assert_eq!(disabled.status, AccountStatus::Disabled);
            assert!(service.finish_authentication(&db, request(7), started.browser_binding(), &response, session_client(), &rt).await.unwrap().is_none());
            assert_eq!(account(&db).await, disabled);
            assert!(db.list_web_sessions(subject(1), page()).await.unwrap().items.is_empty());
            assert_eq!(db.list_passkeys(subject(1), page()).await.unwrap().items[0].last_used_at, None);
        });
    }
}
