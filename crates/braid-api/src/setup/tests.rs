use super::*;
use crate::{
    ROUTES,
    http::{Verified, Verifier, VerifyRequest},
};
use braid_db::{AuditAction, InstanceRole, LoginKey, OutboxKind, PageLimit, PageRequest};
use braid_db_mem::MemDb;
use braid_rt::{Duration, Runtime};
use braid_types::{Actor, RequestId};
use http::{HeaderMap, HeaderValue, header};
use proptest::prelude::*;
use rt_sim::{SimRuntime, Simulation, Step};
use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const TOKEN: &str = "brd_setup_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn request(n: u8) -> Request {
    Request {
        id: RequestId::from_timestamp(Timestamp::from_unix_micros(0), [n; 10]).unwrap(),
    }
}

fn operator_origin() -> Uri {
    Uri::from_static("http://[::1]:7420")
}

fn claim_body(token: &str, username: &str) -> SetupClaimBody {
    let bytes = serde_json::to_vec(&serde_json::json!({
        "token": token, "username": username, "email": "Operator@Example.NET", "password": " first password ",
    }))
    .unwrap();
    SetupClaimBody::parse_json(&bytes).unwrap()
}

fn page<C>() -> PageRequest<C> {
    PageRequest {
        after: None,
        limit: PageLimit::new(25).unwrap(),
    }
}

fn client(n: u8) -> WebSessionClient {
    let address = Ipv4Addr::new(192, 0, 2, n).to_ipv6_mapped();
    WebSessionClient::new(&format!("Setup browser {n}"), address.into())
}

fn browser_cookie(grant: FirstAdminGrant, now: Timestamp, name: &str) -> HeaderMap {
    let mut response = HeaderMap::new();
    grant.issue(now).unwrap().apply(&mut response);
    let cookie = &response[header::SET_COOKIE];
    assert!(cookie.is_sensitive());
    assert!(response["x-csrf-token"].is_sensitive());
    assert_eq!(response[header::CACHE_CONTROL], "no-store");
    let pair = cookie.to_str().unwrap().split_once("; ").unwrap().0;
    assert!(pair.starts_with(name));
    let mut headers = HeaderMap::new();
    let mut value = HeaderValue::from_str(pair).unwrap();
    value.set_sensitive(true);
    headers.insert(header::COOKIE, value);
    headers.insert(header::HOST, HeaderValue::from_static("localhost"));
    headers
}

async fn verify_cookie(
    db: &MemDb,
    cookies: SessionCookies,
    headers: &HeaderMap,
) -> Result<Verified, ErrorCode> {
    cookies
        .verify(
            db,
            VerifyRequest {
                id: request(9).id,
                peer: "127.0.0.1:7420".parse().unwrap(),
                route: ROUTES[0].spec(),
                uri: &Uri::from_static("/healthz"),
                headers,
            },
        )
        .await
}

struct NeverHash;

impl SetupPasswordHasher for NeverHash {
    async fn hash(&self, _: SetupPasswordHashJob) -> io::Result<PasswordHash> {
        panic!("an unverified setup token must not reach password hashing")
    }
}

struct ScriptHasher {
    runtime: SimRuntime,
    started: AtomicUsize,
}

impl SetupPasswordHasher for ScriptHasher {
    async fn hash(&self, job: SetupPasswordHashJob) -> io::Result<PasswordHash> {
        self.started.fetch_add(1, Ordering::Relaxed);
        let runtime = self.runtime.clone();
        self.runtime
            .spawn(async move {
                runtime.sleep(Duration::from_millis(2)).await;
                drop(job);
                PasswordHash::from_phc("scripted setup password hash".into())
            })
            .join()
            .await
            .map_err(io::Error::other)
    }
}

fn simulate<F: Future<Output = ()> + Send + 'static>(
    seed: u64,
    workload: impl FnOnce(SimRuntime) -> F,
) {
    let mut sim = Simulation::new(seed);
    let rt = sim.runtime();
    rt.spawn_detached(workload(rt.clone()));
    for _ in 0..128 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => panic!("setup workload stalled with seed {seed}"),
            Step::Polled | Step::AdvancedTime => {}
        }
    }
    panic!("setup workload did not settle with seed {seed}");
}

#[test]
fn dst_d48_unclaimed_restart_rotates_and_invalidates_old_token_before_hashing() {
    for seed in crate::simulation_seeds() {
        simulate(seed, async |rt| {
            let db = MemDb::new(rt.clone());
            let setup = FirstRunSetup::default();
            let old = rotate_on_startup(&db, request(1), operator_origin(), &rt)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(old.url().to_string(), "http://[::1]:7420/setup");
            assert!(SetupToken::parse(old.token()).is_some());

            let db = db.crash_and_restart(rt.clone()).unwrap();
            let current = rotate_on_startup(&db, request(2), operator_origin(), &rt)
                .await
                .unwrap()
                .unwrap();
            assert!(current.token() != old.token());
            assert!(matches!(
                setup
                    .claim(
                        &db,
                        &rt,
                        &NeverHash,
                        request(3),
                        client(3),
                        claim_body(old.token(), "admin")
                    )
                    .await,
                Err(SetupError::TokenRejected)
            ));
            assert!(!db.is_claimed().await.unwrap());
            let hasher = ScriptHasher {
                runtime: rt.clone(),
                started: AtomicUsize::new(0),
            };
            let granted = setup
                .claim(
                    &db,
                    &rt,
                    &hasher,
                    request(4),
                    client(4),
                    claim_body(current.token(), "Admin"),
                )
                .await
                .unwrap();
            assert_eq!(hasher.started.load(Ordering::Relaxed), 1);
            let session = granted.session().clone();
            let cookie = browser_cookie(granted, rt.now(), "__Host-braid_session=");
            let verified = verify_cookie(&db, SessionCookies::default(), &cookie)
                .await
                .unwrap();
            assert_eq!(verified.web_session, Some(session.id));
            let user = db
                .lookup_login(&LoginKey::new("admin").unwrap())
                .await
                .unwrap()
                .unwrap()
                .user;
            assert_eq!(verified.actor, Actor::User { user: user.id });
            assert_eq!(user.role, InstanceRole::Admin);
            assert_eq!(user.username.as_str(), "admin");
            assert_eq!(user.email.unwrap().as_str(), "operator@example.net");
            assert_eq!(
                session.expires_at.as_unix_micros(),
                30 * 24 * 60 * 60 * 1_000_000 + rt.now().as_unix_micros()
            );
            assert_eq!(session.client, Some(client(4)));
            assert!(db.setup_token_metadata().await.unwrap().is_none());
            assert!(matches!(require_open(&db).await, Err(SetupError::NotFound)));
            assert!(matches!(
                verify_setup_token(&db, &SetupToken::parse(current.token()).unwrap()).await,
                Err(SetupError::NotFound)
            ));
            assert!(matches!(
                setup
                    .claim(
                        &db,
                        &rt,
                        &NeverHash,
                        request(5),
                        client(5),
                        claim_body(current.token(), "another")
                    )
                    .await,
                Err(SetupError::NotFound)
            ));
            let db = db.crash_and_restart(rt.clone()).unwrap();
            assert!(
                rotate_on_startup(&db, request(6), operator_origin(), &rt)
                    .await
                    .unwrap()
                    .is_none()
            );
            let audit = db.list_audit(page()).await.unwrap().items;
            assert_eq!(audit.len(), 3);
            assert_eq!(audit[2].action, AuditAction::InstanceClaimed(user.id));
        });
    }
}

#[test]
fn dst_d48_two_verified_claims_grant_exactly_one_admin_and_session() {
    for seed in crate::simulation_seeds() {
        simulate(seed, async |rt| {
            let db = Arc::new(MemDb::new(rt.clone()));
            let output = rotate_on_startup(db.as_ref(), request(1), operator_origin(), &rt)
                .await
                .unwrap()
                .unwrap();
            let hasher = Arc::new(ScriptHasher {
                runtime: rt.clone(),
                started: AtomicUsize::new(0),
            });
            let claim = |n, name| {
                let (db, rt, hasher) = (db.clone(), rt.clone(), hasher.clone());
                let body = claim_body(output.token(), name);
                // Separate frontends, each with a bounded worker. Both may
                // prepare work against the same authoritative storage snapshot.
                async move {
                    FirstRunSetup::default()
                        .claim(
                            db.as_ref(),
                            &rt,
                            hasher.as_ref(),
                            request(n),
                            client(n),
                            body,
                        )
                        .await
                }
            };
            let a = rt.spawn(claim(2, "alice"));
            let b = rt.spawn(claim(3, "bob"));
            let (user, loser, source, granted) =
                match (a.join().await.unwrap(), b.join().await.unwrap()) {
                    (Ok(granted), Err(SetupError::NotFound)) => ("alice", "bob", 2, granted),
                    (Err(SetupError::NotFound), Ok(granted)) => ("bob", "alice", 3, granted),
                    _ => panic!("the writer did not grant exactly one claim"),
                };
            assert_eq!(hasher.started.load(Ordering::Relaxed), 2);
            let session = granted.session().clone();
            let cookie = browser_cookie(granted, rt.now(), "__Host-braid_session=");
            let verified = verify_cookie(&db, SessionCookies::default(), &cookie)
                .await
                .unwrap();
            assert_eq!(verified.web_session, Some(session.id));
            let admin = db
                .lookup_login(&LoginKey::new(user).unwrap())
                .await
                .unwrap()
                .unwrap()
                .user;
            assert_eq!(verified.actor, Actor::User { user: admin.id });
            assert_eq!(admin.username.as_str(), user);
            assert_eq!(session.client, Some(client(source)));
            assert!(
                db.lookup_login(&LoginKey::new(loser).unwrap())
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                db.list_web_sessions(admin.id, page()).await.unwrap().items,
                [session]
            );
            let audit = db.list_audit(page()).await.unwrap().items;
            assert_eq!(audit.len(), 2);
            assert_eq!(audit[1].action, AuditAction::InstanceClaimed(admin.id));
            let outbox = db.read_outbox(page()).await.unwrap().items;
            assert_eq!(outbox.len(), audit.len());
            assert_eq!(outbox[1].seq, audit[1].seq);
            assert_eq!(outbox[1].kind, OutboxKind::Change(audit[1].action.clone()));
        });
    }
}

#[test]
fn dst_d48_failed_rotation_and_claim_publish_no_credentials() {
    simulate(42, async |rt| {
        let db = MemDb::new(rt.clone());
        db.fail_next_transaction().unwrap();
        assert!(matches!(
            rotate_on_startup(&db, request(1), operator_origin(), &rt).await,
            Err(SetupError::Database(DbError::Storage(_)))
        ));
        assert!(db.setup_token_metadata().await.unwrap().is_none());
        assert!(db.list_audit(page()).await.unwrap().items.is_empty());

        let rotated = rotate_on_startup(&db, request(2), operator_origin(), &rt)
            .await
            .unwrap()
            .unwrap();
        let token = SetupToken::parse(rotated.token()).unwrap();
        db.fail_next_transaction().unwrap();
        assert!(matches!(
            rotate_on_startup(&db, request(3), operator_origin(), &rt).await,
            Err(SetupError::Database(DbError::Storage(_)))
        ));
        verify_setup_token(&db, &token).await.unwrap();

        let setup = FirstRunSetup::default();
        let hasher = ScriptHasher {
            runtime: rt.clone(),
            started: AtomicUsize::new(0),
        };
        db.fail_next_transaction().unwrap();
        assert!(matches!(
            setup
                .claim(
                    &db,
                    &rt,
                    &hasher,
                    request(4),
                    client(4),
                    claim_body(rotated.token(), "admin")
                )
                .await,
            Err(SetupError::Database(DbError::Storage(_)))
        ));
        assert!(!db.is_claimed().await.unwrap());
        assert!(
            db.lookup_login(&LoginKey::new("admin").unwrap())
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(db.read_outbox(page()).await.unwrap().items.len(), 1);
        verify_setup_token(&db, &token).await.unwrap();

        let result = setup
            .claim(
                &db,
                &rt,
                &hasher,
                request(5),
                client(5),
                claim_body(rotated.token(), "admin"),
            )
            .await
            .unwrap();
        let id = result.session().id;
        let cookie = browser_cookie(result, rt.now(), "__Host-braid_session=");
        assert_eq!(
            verify_cookie(&db, SessionCookies::default(), &cookie)
                .await
                .unwrap()
                .web_session,
            Some(id),
        );
    });
}

#[test]
fn dst_d48_setup_cookie_requires_the_committed_selector_and_expires_at_the_deadline() {
    simulate(42, async |rt| {
        let db = MemDb::new(rt.clone());
        let cookies = SessionCookies::localhost_http("127.0.0.1:7420".parse().unwrap()).unwrap();
        let setup = FirstRunSetup::new(cookies);
        let output = rotate_on_startup(&db, request(1), operator_origin(), &rt)
            .await
            .unwrap()
            .unwrap();
        let hasher = ScriptHasher {
            runtime: rt.clone(),
            started: AtomicUsize::new(0),
        };
        let granted = setup
            .claim(
                &db,
                &rt,
                &hasher,
                request(2),
                client(2),
                claim_body(output.token(), "admin"),
            )
            .await
            .unwrap();
        let admin = db
            .lookup_login(&LoginKey::new("admin").unwrap())
            .await
            .unwrap()
            .unwrap()
            .user;
        let session = granted.session().clone();
        let wrong = FirstAdminGrant {
            session: session.clone(),
            prepared: cookies.prepare(admin.id, client(3), &rt).unwrap(),
        };
        assert!(matches!(wrong.issue(rt.now()), Err(ErrorCode::Internal)));

        let cookie = browser_cookie(granted, rt.now(), "braid_session_dev=");
        rt.sleep(Duration::from_secs(30 * 24 * 60 * 60) - Duration::from_micros(1))
            .await;
        assert_eq!(
            rt.now().as_unix_micros() + 1,
            session.expires_at.as_unix_micros()
        );
        let verified = verify_cookie(&db, cookies, &cookie).await.unwrap();
        assert_eq!(verified.actor, Actor::User { user: admin.id });
        assert_eq!(verified.web_session, Some(session.id));
        assert!(verified.principal.unwrap().instance_admin);
        rt.sleep(Duration::from_micros(1)).await;
        assert_eq!(rt.now(), session.expires_at);
        assert!(matches!(
            verify_cookie(&db, cookies, &cookie).await,
            Err(ErrorCode::Unauthenticated)
        ));
    });
}

#[test]
fn dst_d48_rotation_during_hashing_blocks_the_stale_claim() {
    simulate(42, async |rt| {
        let db = Arc::new(MemDb::new(rt.clone()));
        let setup = Arc::new(FirstRunSetup::default());
        let hasher = Arc::new(ScriptHasher {
            runtime: rt.clone(),
            started: AtomicUsize::new(0),
        });
        let old = rotate_on_startup(db.as_ref(), request(1), operator_origin(), &rt)
            .await
            .unwrap()
            .unwrap();
        let stale = rt.spawn({
            let (setup, db, hasher, rt) = (setup.clone(), db.clone(), hasher.clone(), rt.clone());
            let body = claim_body(old.token(), "admin");
            async move {
                setup
                    .claim(
                        db.as_ref(),
                        &rt,
                        hasher.as_ref(),
                        request(2),
                        client(2),
                        body,
                    )
                    .await
            }
        });
        rt.sleep(Duration::from_millis(1)).await;
        assert_eq!(hasher.started.load(Ordering::Relaxed), 1);
        assert!(matches!(
            setup
                .claim(
                    db.as_ref(),
                    &rt,
                    &NeverHash,
                    request(3),
                    client(3),
                    claim_body(old.token(), "other")
                )
                .await,
            Err(SetupError::Busy)
        ));
        let current = rotate_on_startup(db.as_ref(), request(4), operator_origin(), &rt)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            stale.join().await.unwrap(),
            Err(SetupError::TokenRejected)
        ));
        assert!(!db.is_claimed().await.unwrap());
        verify_setup_token(db.as_ref(), &SetupToken::parse(current.token()).unwrap())
            .await
            .unwrap();
    });
}

#[test]
fn dst_d48_cancelled_request_keeps_the_hash_slot_until_worker_finishes() {
    simulate(42, async |rt| {
        let db = MemDb::new(rt.clone());
        let output = rotate_on_startup(&db, request(1), operator_origin(), &rt)
            .await
            .unwrap()
            .unwrap();
        let setup = FirstRunSetup::default();
        let hasher = ScriptHasher {
            runtime: rt.clone(),
            started: AtomicUsize::new(0),
        };
        let result = rt
            .timeout(
                Duration::from_millis(1),
                setup.claim(
                    &db,
                    &rt,
                    &hasher,
                    request(2),
                    client(2),
                    claim_body(output.token(), "admin"),
                ),
            )
            .await;
        assert!(result.is_err());
        assert_eq!(hasher.started.load(Ordering::Relaxed), 1);
        assert!(matches!(
            setup
                .claim(
                    &db,
                    &rt,
                    &NeverHash,
                    request(3),
                    client(3),
                    claim_body(output.token(), "admin")
                )
                .await,
            Err(SetupError::Busy)
        ));
        rt.sleep(Duration::from_millis(2)).await;
        assert!(!db.is_claimed().await.unwrap());
        assert!(
            setup
                .claim(
                    &db,
                    &rt,
                    &hasher,
                    request(4),
                    client(4),
                    claim_body(output.token(), "admin")
                )
                .await
                .is_ok()
        );
    });
}

proptest! {
    #[test]
    fn wa_7_setup_claim_rejects_non_scalar_duplicates_and_unknown_keys(value in ".{0,100}") {
        let text = serde_json::to_string(&value).unwrap();
        let good = [("token", TOKEN), ("username", "admin"), ("email", "admin@example.net"), ("password", "secret")];
        for (index, (name, valid)) in good.iter().enumerate() {
            let other = good.iter().enumerate().filter(|&(i, _)| i != index)
                .map(|(_, (key, value))| format!(r#""{key}":"{value}""#))
                .collect::<Vec<_>>().join(",");
            for bad in [format!("[{text}]"), format!("{{\"nested\":{text}}}"), "null".into()] {
                let input = format!(r#"{{{other},"{name}":{bad}}}"#);
                prop_assert!(SetupClaimBody::parse_json(input.as_bytes()).is_err());
            }
            let input = format!(r#"{{{other},"{name}":"{valid}","{name}":"{valid}"}}"#);
            prop_assert!(SetupClaimBody::parse_json(input.as_bytes()).is_err());
        }
        let input = format!(r#"{{"token":"{TOKEN}","username":"admin","password":"secret","role":{text}}}"#);
        prop_assert!(SetupClaimBody::parse_json(input.as_bytes()).is_err());
    }
}

#[test]
fn wa_7_setup_form_requires_token_and_never_echoes_password() {
    assert!(SetupClaimBody::parse_json(br#"{"username":"admin","password":"private"}"#).is_err());
    let positional = format!(r#"["{TOKEN}","admin","private"]"#);
    assert!(SetupClaimBody::parse_json(positional.as_bytes()).is_err());
    let oversized = vec![b' '; SetupClaimBody::MAX_BODY_BYTES + 1];
    assert!(SetupClaimBody::parse_json(&oversized).is_err());
    let private = format!(
        r#"{{"token":"{TOKEN}","username":"admin","password":"private","instance_url":[]}}"#
    );
    let Err(error) = SetupClaimBody::parse_json(private.as_bytes()) else {
        panic!("step two is not part of the claim body");
    };
    assert!(!error.to_string().contains("private"));
    assert!(!format!("{error:?}").contains(TOKEN));
}

#[test]
fn wa_7_setup_request_schema_describes_optional_scalar_email() {
    let schema = serde_json::to_value(schemars::schema_for!(SetupClaimBody)).unwrap();
    assert_eq!(schema["additionalProperties"], false);
    let required = schema["required"].as_array().unwrap();
    assert_eq!(required.len(), 3);
    for key in ["token", "username", "password"] {
        assert!(required.contains(&key.into()));
    }
    assert_eq!(schema["properties"]["email"]["type"], "string");
    let input = format!(r#"{{"token":"{TOKEN}","username":" admin ","password":" secret "}}"#);
    let body = SetupClaimBody::parse_json(input.as_bytes()).unwrap();
    assert!(body.email.is_none());
    assert_eq!(body.username.as_str(), "admin");
    assert_eq!(body.password.as_bytes(), b" secret ");
}

#[test]
fn d48_operator_url_has_only_the_setup_path_on_the_configured_origin() {
    assert_eq!(
        setup_url(Uri::from_static("https://forge.example.net")).unwrap(),
        Uri::from_static("https://forge.example.net/setup")
    );
    for bad in [
        "/setup",
        "https://user:password@forge.example.net/",
        "https://forge.example.net/?token=private",
        "https://forge.example.net/other",
        "ftp://forge.example.net/",
    ] {
        assert!(
            bad.parse()
                .ok()
                .and_then(|uri| setup_url(uri).ok())
                .is_none()
        );
    }
}
