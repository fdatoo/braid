use super::*;
use crate::{
    ROUTES, SessionResponse,
    http::{BucketPolicy, RateLimits, Server, output},
    registry::tests::{DB_PATH, instance_edit_key},
};
use braid_db::{
    AccountStatus, IssuedCredential, LoginKey, Mutation, NewPendingPassword, NewUser, PageLimit,
    PageRequest, PasswordAttempt, PasswordCompletion, PasswordFactor, PasswordHash, PasswordProof,
    PasswordStart, PendingPasswordHash, Request, SetupTokenHash, SignInAttempt, SignInOutcome,
};
use braid_db_mem::MemDb;
use braid_rt::{Duration, Runtime};
use braid_types::{ApiError, PendingPasswordId};
use futures_util::{
    future::{Either, select},
    io::{AsyncReadExt, AsyncWriteExt},
};
use proptest::prelude::*;
use rt_sim::{Simulation, Step};
use rt_tokio::Executor;
use std::{num::NonZeroU32, pin::pin};

mod account_routes;
mod instance_settings;

const SESSION_SECONDS: u64 = 30 * 24 * 60 * 60;
const WEB_ADDR: &str = "127.0.0.1:0";
const HEALTH: &str = "GET /healthz HTTP/1.1\r\nHost: localhost\r\n";

fn request() -> Request {
    Request {
        id: "0194504a-0000-7000-8000-000000000001".parse().unwrap(),
    }
}

fn login() -> LoginKey {
    LoginKey::new("admin").unwrap()
}

fn mutation(user: UserId) -> Mutation {
    Mutation {
        actor: Actor::User { user },
        request: request(),
    }
}

fn prepare(
    cookies: SessionCookies,
    user: UserId,
    rt: &impl Runtime,
    device: &str,
) -> PreparedWebSession {
    let client = WebSessionClient::new(device, "::ffff:127.0.0.1".parse().unwrap());
    cookies.prepare(user, client, rt).unwrap()
}

async fn claim(
    db: &MemDb,
    rt: &impl Runtime,
    cookies: SessionCookies,
) -> (UserId, WebSession, PreparedWebSession) {
    let user = UserId::from_timestamp(rt.now(), [3; 10]).unwrap();
    let prepared = prepare(cookies, user, rt, "Initial browser");
    let token = || SetupTokenHash::from_bytes([4; 32]);
    db.rotate_setup_token(
        request(),
        IssuedCredential {
            hash: token(),
            display_hint: [4; 4],
        },
    )
    .await
    .unwrap();
    let grant = db
        .create_first_admin(
            request(),
            token(),
            NewUser {
                id: user,
                username: login(),
                email: None,
                password: PasswordHash::from_phc("fixture".into()),
            },
            prepared.grant(),
        )
        .await
        .unwrap();
    (user, grant.value, prepared)
}

async fn pending_login(db: &MemDb, rt: &impl Runtime, user: UserId) -> PasswordCompletion {
    pending_login_for(db, rt, user, login(), 5).await
}

async fn pending_login_for(
    db: &MemDb,
    rt: &impl Runtime,
    user: UserId,
    login: LoginKey,
    tag: u8,
) -> PasswordCompletion {
    let account = db.lookup_login(&login).await.unwrap().unwrap();
    let source = "127.0.0.1".parse().unwrap();
    let expires_at = Timestamp::from_unix_micros(rt.now().as_unix_micros() + 5_000_000);
    let id = PendingPasswordId::from_timestamp(rt.now(), [tag; 10]).unwrap();
    let token = mint(
        CredentialKind::PendingPassword,
        CredentialSubject::Account(user),
        Some(expires_at),
        rt,
    )
    .unwrap();
    let started = db
        .begin_password_sign_in(
            request(),
            PasswordProof {
                user,
                auth_version: account.user.auth_version,
                attempt: PasswordAttempt::new(login, source),
                expires_at,
            },
            NewPendingPassword {
                id,
                issued: IssuedCredential {
                    hash: PendingPasswordHash::from_bytes(*token.stored().digest().as_bytes()),
                    display_hint: token.stored().metadata().display_hint,
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(started.value, PasswordStart::Pending);
    PasswordCompletion {
        pending: crate::credentials::present_pending_password(id, token.bearer(), source).unwrap(),
        factor: PasswordFactor::PasswordOnly,
    }
}

async fn grant_again(
    db: &MemDb,
    proof: PasswordCompletion,
    prepared: &PreparedWebSession,
) -> SignInOutcome {
    db.complete_password_sign_in(
        request(),
        SignInAttempt::Prepared {
            proof,
            session: prepared.grant(),
        },
    )
    .await
    .unwrap()
    .value
}

fn issue(prepared: PreparedWebSession, grant: &WebSession, now: Timestamp) -> HeaderMap {
    let headers = prepared.issue(grant, now).unwrap();
    let reply = SessionResponse::with_session(serde_json::json!({}), headers);
    output::success(reply.encode().unwrap())
        .into_parts()
        .0
        .headers
}

fn pair(headers: &HeaderMap) -> &str {
    headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split_once(';')
        .unwrap()
        .0
}

fn csrf(headers: &HeaderMap) -> &str {
    headers[CSRF_HEADER].to_str().unwrap()
}

async fn exchange(rt: &impl Runtime, addr: SocketAddr, request: &str) -> String {
    let mut stream = rt.connect_tcp(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

fn check_error(response: &str, status: u16, code: ErrorCode) {
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with(&format!("HTTP/1.1 {status} ")));
    let error: ApiError = serde_json::from_str(body).unwrap();
    assert_eq!(error.code, code);
    assert!(
        head.lines()
            .any(|line| line == format!("x-request-id: {}", error.request_id))
    );
    assert!(!head.contains("set-cookie:"));
}

fn simulate<F: Future<Output = ()> + Send + 'static>(
    seed: u64,
    work: impl FnOnce(rt_sim::SimRuntime) -> F,
) {
    let mut sim = Simulation::new(seed);
    let rt = sim.runtime();
    rt.spawn_detached(work(rt.clone()));
    for _ in 0..512 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => break,
            _ => {}
        }
    }
    panic!("session simulation did not complete:\n{}", sim.trace());
}

#[test]
fn live_session_issuance_and_loss_of_access_on_next_request() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor
        .block_on(rt.timeout(Duration::from_secs(10), async {
            let db = MemDb::new(rt.clone());
            let cookies = SessionCookies::default();
            let (user, session, prepared) = claim(&db, &rt, cookies).await;
            let headers = issue(prepared, &session, session.created_at);
            let cookie = &headers[header::SET_COOKIE];
            assert!(cookie.is_sensitive());
            assert!(headers[CSRF_HEADER].is_sensitive());
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert_eq!(
                cookie.to_str().unwrap().split_once(';').unwrap().1,
                " Path=/; Max-Age=2592000; HttpOnly; SameSite=Lax; Secure"
            );
            let value = pair(&headers)
                .strip_prefix("__Host-braid_session=")
                .unwrap();
            let (id, secret) = value.split_once('.').unwrap();
            assert_eq!(id.parse::<WebSessionId>().unwrap(), session.id);
            let encoded = secret.strip_prefix("brd_web_").unwrap();
            assert_eq!(encoded.len(), 64);
            let mut listed = db
                .list_web_sessions(
                    user,
                    PageRequest {
                        after: None,
                        limit: PageLimit::new(10).unwrap(),
                    },
                )
                .await
                .unwrap()
                .items;
            assert_eq!(listed.pop().as_ref(), Some(&session));
            let client = session.client.as_ref().unwrap();
            assert_eq!(client.device_description(), "Initial browser");
            assert_eq!(
                client.ip_address(),
                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
            );
            assert_eq!(session.last_used_at, Some(session.created_at));
            assert!(listed.is_empty());
            assert_eq!(hex::encode(session.display_hint), &encoded[..8]);
            assert_eq!(csrf(&headers).len(), 64);
            let mut cleared = HeaderMap::new();
            cookies.clear().apply(&mut cleared);
            assert_eq!(
                cleared[header::SET_COOKIE],
                "__Host-braid_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure"
            );
            assert_eq!(cleared[header::CACHE_CONTROL], "no-store");
            assert!(!cleared.contains_key(CSRF_HEADER));

            let prepared = prepare(cookies, user, &rt, "Second browser");
            let proof = pending_login(&db, &rt, user).await;
            let SignInOutcome::Granted(second) = grant_again(&db, proof, &prepared).await else {
                panic!("enabled account did not get a second session")
            };
            assert_eq!(
                second.client.as_ref().unwrap().device_description(),
                "Second browser"
            );
            let current = second.id;
            let second = issue(prepared, &second, rt.now());
            let server = Server::bind(rt.clone(), WEB_ADDR.parse().unwrap(), db.clone(), cookies)
                .await
                .unwrap();
            let addr = server.local_addr().unwrap();
            let wire = format!("{HEALTH}Cookie: unrelated=ok; {}\r\n\r\n", pair(&headers));
            let client = async {
                let accepted = exchange(&rt, addr, &wire).await;
                assert!(accepted.starts_with("HTTP/1.1 200 OK\r\n"));
                assert!(!accepted.contains(secret));
                db.revoke_web_session(mutation(user), current, session.id)
                    .await
                    .unwrap();
                check_error(&exchange(&rt, addr, &wire).await, 401, REJECTED);
                let wire = format!("{HEALTH}Cookie: {}\r\n\r\n", pair(&second));
                assert!(
                    exchange(&rt, addr, &wire)
                        .await
                        .starts_with("HTTP/1.1 200 ")
                );
                db.disable_user(mutation(user), user).await.unwrap();
                check_error(&exchange(&rt, addr, &wire).await, 401, REJECTED);
            };
            assert!(matches!(
                select(pin!(server.serve()), pin!(client)).await,
                Either::Right(_)
            ));
        }))
        .unwrap();
}

#[test]
fn cannot_issue_headers_for_another_or_already_expired_grant() {
    simulate(13, |rt| async move {
        let db = MemDb::new(rt.clone());
        let cookies = SessionCookies::default();
        let (user, committed, prepared) = claim(&db, &rt, cookies).await;
        let unrelated = prepare(cookies, user, &rt, "Unrelated browser");
        assert_eq!(
            unrelated.issue(&committed, rt.now()).err(),
            Some(ErrorCode::Internal)
        );
        assert_eq!(
            prepared.issue(&committed, committed.expires_at).err(),
            Some(REJECTED)
        );
    });
}

#[test]
fn dst_session_wire_binds_csrf_and_passes_only_the_verified_selector() {
    for seed in crate::simulation_seeds() {
        simulate(seed, |rt| async move {
            let db = MemDb::new(rt.clone());
            let cookies = SessionCookies::default();
            let (user, session, prepared) = claim(&db, &rt, cookies).await;
            let first = issue(prepared, &session, rt.now());
            let prepared = prepare(cookies, user, &rt, "Second browser");
            let SignInOutcome::Granted(other_session) =
                grant_again(&db, pending_login(&db, &rt, user).await, &prepared).await
            else {
                panic!("expected second session")
            };
            let second = issue(prepared, &other_session, rt.now());
            let server = Server::bind(rt.clone(), WEB_ADDR.parse().unwrap(), db.clone(), cookies)
                .await
                .unwrap();
            let addr = server.local_addr().unwrap();
            let client = async {
                let send = |headers: String| {
                    let rt = &rt;
                    async move {
                        exchange(rt, addr, &format!(
                            "POST {DB_PATH} HTTP/1.1\r\nHost: localhost\r\nIf-Match: \"0\"\r\n{headers}\r\n"
                        )).await
                    }
                };
                let cookie = format!("Cookie: {}\r\n", pair(&first));
                let before = db.feature_flag(instance_edit_key()).await.unwrap();
                for proof in [
                    String::new(),
                    format!("X-CSRF-Token: {}\r\n", csrf(&second)),
                    format!(
                        "X-CSRF-Token: {}\r\nX-CSRF-Token: {}\r\n",
                        csrf(&first),
                        csrf(&first)
                    ),
                    format!("X-CSRF-Token: {},{}\r\n", csrf(&first), csrf(&first)),
                ] {
                    check_error(
                        &send(format!("{cookie}{proof}")).await,
                        403,
                        ErrorCode::Forbidden,
                    );
                }
                check_error(
                    &send(format!("X-CSRF-Token: {}\r\n", csrf(&first))).await,
                    401,
                    REJECTED,
                );
                for invalid in [
                    format!("{cookie}{cookie}"),
                    format!("Cookie: {}; {}\r\n", pair(&first), pair(&second)),
                    format!("Cookie: {SECURE_NAME}=invalid\r\n"),
                    format!("{cookie}Authorization: Bearer invalid\r\n"),
                    format!(
                        "Cookie: {}\r\n",
                        pair(&first).replace("brd_web_", "brd_pending_")
                    ),
                    format!(
                        "Cookie: {}\r\n",
                        pair(&first)
                            .replace(&session.id.to_string(), &other_session.id.to_string())
                    ),
                ] {
                    check_error(&send(invalid).await, 401, REJECTED);
                }
                assert_eq!(db.feature_flag(instance_edit_key()).await.unwrap(), before);
                let accepted = send(format!(
                    "{cookie}X-CSRF-Token: {}\r\nUser-Agent: Test browser/1\r\nX-Forwarded-For: 192.0.2.1\r\n",
                    csrf(&first),
                )).await;
                let (head, body) = accepted.split_once("\r\n\r\n").unwrap();
                assert!(head.starts_with("HTTP/1.1 200 "));
                let body: serde_json::Value = serde_json::from_str(body).unwrap();
                assert_eq!(body["session"], session.id.to_string());
                assert_eq!(body["device"], "Test browser/1");
                assert_eq!(body["address"], "127.0.0.1");
                assert!(!head.contains(csrf(&first)));
                assert!(
                    db.feature_flag(instance_edit_key())
                        .await
                        .unwrap()
                        .unwrap()
                        .value
                );

                let get = format!("{HEALTH}{cookie}\r\n");
                rt.sleep(Duration::from_secs(SESSION_SECONDS) - Duration::from_micros(1))
                    .await;
                assert!(exchange(&rt, addr, &get).await.starts_with("HTTP/1.1 200 "));
                let used = db
                    .list_web_sessions(
                        user,
                        PageRequest {
                            after: None,
                            limit: PageLimit::new(10).unwrap(),
                        },
                    )
                    .await
                    .unwrap()
                    .items
                    .into_iter()
                    .find(|row| row.id == session.id)
                    .unwrap();
                assert_eq!(used.last_used_at, Some(rt.now()));
                assert_eq!(used.client, session.client);
                assert_eq!(used.expires_at, session.expires_at);
                rt.sleep(Duration::from_micros(1)).await;
                check_error(&exchange(&rt, addr, &get).await, 401, REJECTED);
            };
            assert!(matches!(
                select(pin!(server.serve()), pin!(client)).await,
                Either::Right(_)
            ));
        });
    }
}

#[test]
fn dst_session_wire_charges_rejected_cookies_to_the_peer() {
    for seed in crate::simulation_seeds() {
        simulate(seed, |rt| async move {
            let db = MemDb::new(rt.clone());
            let cookies = SessionCookies::default();
            let (_, session, prepared) = claim(&db, &rt, cookies).await;
            let issued = issue(prepared, &session, rt.now());
            let server = Server::bind_with_rate_limits(
                rt.clone(),
                WEB_ADDR.parse().unwrap(),
                db.clone(),
                cookies,
                RateLimits {
                    anonymous: BucketPolicy::new(NonZeroU32::MIN, NonZeroU32::new(60).unwrap()),
                    ..RateLimits::default()
                },
            )
            .await
            .unwrap();
            let addr = server.local_addr().unwrap();
            let client = async {
                let post =
                    format!("POST {DB_PATH} HTTP/1.1\r\nHost: localhost\r\nIf-Match: \"0\"\r\n");
                let first = exchange(
                    &rt,
                    addr,
                    &format!("{post}Cookie: {SECURE_NAME}=malformed\r\n\r\n"),
                )
                .await;
                check_error(&first, 401, REJECTED);
                let limited = exchange(&rt, addr, &format!(
                    "{post}Cookie: {SECURE_NAME}=different\r\nX-Forwarded-For: 192.0.2.1\r\n\r\n"
                )).await;
                check_error(&limited, 429, ErrorCode::RateLimited);
                assert!(
                    limited
                        .split_once("\r\n\r\n")
                        .unwrap()
                        .0
                        .lines()
                        .any(|header| header == "retry-after: 1")
                );
                assert!(
                    db.feature_flag(instance_edit_key())
                        .await
                        .unwrap()
                        .is_none()
                );

                let valid = exchange(
                    &rt,
                    addr,
                    &format!(
                        "{post}Cookie: {}\r\nX-CSRF-Token: {}\r\n\r\n",
                        pair(&issued),
                        csrf(&issued)
                    ),
                )
                .await;
                assert!(valid.starts_with("HTTP/1.1 200 "));
                assert!(
                    db.feature_flag(instance_edit_key())
                        .await
                        .unwrap()
                        .unwrap()
                        .value
                );
            };
            assert!(matches!(
                select(pin!(server.serve()), pin!(client)).await,
                Either::Right(_)
            ));
        });
    }
}

#[test]
fn only_explicit_loopback_development_omits_secure() {
    assert!(SessionCookies::localhost_http("0.0.0.0:7420".parse().unwrap()).is_err());
    assert!(SessionCookies::localhost_http("192.0.2.2:7420".parse().unwrap()).is_err());
    let cookies = SessionCookies::localhost_http("[::1]:7420".parse().unwrap()).unwrap();
    simulate(12, move |rt| async move {
        let db = MemDb::new(rt.clone());
        let (_, session, prepared) = claim(&db, &rt, cookies).await;
        let later = Timestamp::from_unix_micros(session.created_at.as_unix_micros() + 2_000_000);
        let headers = issue(prepared, &session, later);
        assert!(pair(&headers).starts_with("braid_session_dev="));
        assert_eq!(
            headers[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split_once(';')
                .unwrap()
                .1,
            " Path=/; Max-Age=2591998; HttpOnly; SameSite=Lax"
        );
        let mut clear = HeaderMap::new();
        cookies.clear().apply(&mut clear);
        assert_eq!(
            clear[header::SET_COOKIE],
            "braid_session_dev=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax"
        );
        let uri = "/healthz".parse().unwrap();
        let route = ROUTES[0].spec();
        for (host, peer, accepted) in [
            ("localhost:7420", "127.0.0.1:1000", true),
            ("[::1]:7420", "[::1]:1000", true),
            ("127.0.0.1", "127.0.0.1:1000", true),
            ("outside.test", "127.0.0.1:1000", false),
            ("localhost", "192.0.2.1:1000", false),
        ] {
            let mut input = HeaderMap::new();
            input.insert(header::COOKIE, pair(&headers).parse().unwrap());
            input.insert(header::HOST, host.parse().unwrap());
            input.insert("x-forwarded-host", HeaderValue::from_static("localhost"));
            let result = cookies
                .verify(
                    &db,
                    VerifyRequest {
                        id: request().id,
                        peer: peer.parse().unwrap(),
                        route,
                        uri: &uri,
                        headers: &input,
                    },
                )
                .await;
            if accepted {
                assert_eq!(result.unwrap().web_session, Some(session.id));
            } else {
                assert_eq!(result.err(), Some(REJECTED));
            }
        }
    });
}

proptest! {
    #[test]
    fn ad_6_disabled_accounts_neither_reuse_nor_gain_cookies(seed: u64, disabled: bool) {
        simulate(seed, move |rt| async move {
            let db = MemDb::new(rt.clone());
            let cookies = SessionCookies::default();
            let (user, session, prepared) = claim(&db, &rt, cookies).await;
            let issued = issue(prepared, &session, rt.now());
            let proof = pending_login(&db, &rt, user).await;
            if disabled {
                db.disable_user(mutation(user), user).await.unwrap();
            }
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, pair(&issued).parse().unwrap());
            let result = cookies.verify(&db, VerifyRequest {
                id: request().id,
                peer: WEB_ADDR.parse().unwrap(),
                route: ROUTES[0].spec(),
                uri: &"/healthz".parse().unwrap(),
                headers: &headers,
            }).await;
            let prepared = prepare(cookies, user, &rt, "Second browser");
            let grant = grant_again(&db, proof, &prepared).await;
            let account = db.lookup_login(&login()).await.unwrap().unwrap().user;
            if disabled {
                assert_eq!(result.err(), Some(REJECTED));
                assert_eq!(grant, SignInOutcome::Rejected);
                assert_eq!(account.status, AccountStatus::Disabled);
            } else {
                assert_eq!(result.unwrap().web_session, Some(session.id));
                assert!(matches!(grant, SignInOutcome::Granted(_)));
                assert_eq!(account.status, AccountStatus::Enabled);
            }
        });
    }
}
