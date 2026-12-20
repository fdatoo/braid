use crate::{
    PasswordStarter,
    http::{BucketPolicy, DrainOutcome, PasswordOrigin, RateLimits, Server, SessionCookies},
    identity::{
        PasswordOutcome, PasswordRequest, PasswordSignIn, PasswordSignInBody, PasswordSignInError,
        PasswordVerification, PasswordVerifier, totp::TotpService,
    },
    registry::tests::{DatabaseFixture, ScriptedPassword, enroll_fixture},
};
use braid_db::{AuditAction, AuditResult, Db, Mutation, PageLimit, PageRequest, SignInMethod};
use braid_db_mem::MemDb;
use braid_rt::{Clock, Duration, Runtime, oneshot};
use braid_types::{Actor, RequestId};
use futures_util::{
    future::join,
    io::{AsyncReadExt, AsyncWriteExt},
};
use rt_sim::{SimRuntime, Simulation, Step};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    pin::{Pin, pin},
    sync::{Arc, Mutex},
};

const ORIGIN: &str = "https://forge.example";
const PASSWORD: &str = "/api/v1/auth/sign-in/password";
const COMPLETE: &str = "/api/v1/auth/sign-in/password/complete";
const LIST: &str = "/api/v1/account/sessions";
const TOTP_START: &str = "/api/v1/account/totp/start";
const TOTP_CONFIRM: &str = "/api/v1/account/totp/confirm";
const FORM: &str = r#"{"login":"ADMIN","password":"hidden-password-marker"}"#;
const STALE: &str = "__Host-braid_session=stale";
const PENDING: &str = "__Host-braid_pending_password";
const SESSION: &str = "__Host-braid_session";

struct Starter<V> {
    db: Arc<MemDb>,
    rt: SimRuntime,
    shell: PasswordSignIn,
    verifier: Arc<V>,
}

impl<V: PasswordVerifier + 'static> PasswordStarter for Starter<V> {
    fn start(
        &self,
        request: PasswordRequest,
        body: PasswordSignInBody,
    ) -> Pin<Box<dyn Future<Output = Result<PasswordOutcome, PasswordSignInError>> + Send + '_>>
    {
        Box::pin(self.shell.start(
            Arc::clone(&self.db),
            &self.rt,
            Arc::clone(&self.verifier),
            request,
            body,
        ))
    }

    fn drain(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(self.shell.drain())
    }
}

async fn bind<V: PasswordVerifier + 'static>(
    rt: &SimRuntime,
    db: MemDb,
    totp: TotpService,
    verifier: V,
) -> Server<SimRuntime, MemDb, SessionCookies> {
    let ample = BucketPolicy::new(100.try_into().unwrap(), 100.try_into().unwrap());
    let server = Server::bind_with_rate_limits(
        rt.clone(),
        "127.0.0.1:0".parse().unwrap(),
        db,
        SessionCookies::default(),
        RateLimits {
            sign_in: ample,
            ..RateLimits::default()
        },
    )
    .await
    .unwrap()
    .behind_https_ingress();
    let shared = server.shared_database();
    server.with_password_sign_in(
        PasswordOrigin::from_uri(&ORIGIN.parse().unwrap()).unwrap(),
        Starter {
            db: shared,
            rt: rt.clone(),
            shell: PasswordSignIn::default(),
            verifier: Arc::new(verifier),
        },
        totp,
    )
}

fn simulate<F: Future<Output = ()> + Send + 'static>(task: impl Fn(SimRuntime) -> F) {
    for seed in crate::simulation_seeds() {
        let mut sim = Simulation::new(seed);
        let rt = sim.runtime();
        rt.spawn_detached(task(rt.clone()));
        let mut complete = false;
        for _ in 0..3000 {
            match sim.step() {
                Step::Complete => {
                    complete = true;
                    break;
                }
                Step::Stalled => panic!("password HTTP stalled at seed {seed}"),
                _ => {}
            }
        }
        assert!(
            complete,
            "password HTTP exceeded the step budget at seed {seed}"
        );
    }
}

fn post(path: &str, origin: &str, cookie: &str, body: &str) -> String {
    format!(
        "POST {path} HTTP/1.1\r\nHost: forge.example\r\n{origin}Cookie: {cookie}\r\nX-Forwarded-For: 192.0.2.99\r\nX-Request-ID: hidden-request-marker\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    )
}

const SAME_ORIGIN: &str = "Origin: https://forge.example\r\n";

fn enrollment_post(path: &str, cookie: &str, csrf: &str, body: &str) -> String {
    post(
        path,
        &format!("{SAME_ORIGIN}X-CSRF-Token: {csrf}\r\n"),
        cookie,
        body,
    )
}

async fn request(rt: &impl Runtime, addr: SocketAddr, wire: &str) -> String {
    let mut socket = rt.connect_tcp(addr).await.unwrap();
    socket.write_all(wire.as_bytes()).await.unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).await.unwrap();
    response
}

async fn complete(rt: &impl Runtime, addr: SocketAddr, pending: &str, body: &str) -> String {
    request(rt, addr, &post(COMPLETE, SAME_ORIGIN, pending, body)).await
}

fn status(response: &str, expected: u16) {
    assert!(
        response.starts_with(&format!("HTTP/1.1 {expected} ")),
        "unexpected password HTTP status"
    );
    assert!(
        response
            .lines()
            .any(|line| line == "cache-control: no-store")
    );
    assert!(!response.contains("hidden-"));
}

fn header<'a>(response: &'a str, name: &str) -> Option<&'a str> {
    response.split_once("\r\n\r\n")?.0.lines().find_map(|line| {
        let (key, value) = line.split_once(": ")?;
        (key == name).then_some(value)
    })
}

fn cookie<'a>(response: &'a str, name: &str) -> Option<&'a str> {
    response
        .split_once("\r\n\r\n")?
        .0
        .lines()
        .filter_map(|line| line.strip_prefix("set-cookie: "))
        .find_map(|line| {
            let pair = line.split_once(';')?.0;
            let (key, value) = pair.split_once('=')?;
            (key == name && !value.is_empty()).then_some(pair)
        })
}

fn result(response: &str) -> Value {
    // Do not include the wire response or its JSON in diagnostics.
    serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1)
        .expect("invalid password response JSON")
}

#[test]
fn dst_totp_http_ad_5_ad_6_rejects_wrong_session_step_and_failed_commit() {
    simulate(async |rt| {
        let db = DatabaseFixture::Claimed.open(rt.clone()).await;
        let server = bind(&rt, db, TotpService::new(&[7; 32]), ScriptedPassword).await;
        let db = server.shared_database();
        let addr = server.local_addr().unwrap();
        let (stop, stopping) = oneshot::channel();
        let serving = rt.spawn(server.serve_until(
            async {
                let _ = stopping.await;
            },
            Duration::from_secs(1),
        ));
        let first = request(&rt, addr, &post(PASSWORD, SAME_ORIGIN, STALE, FORM)).await;
        status(&first, 200);
        let first_cookie = cookie(&first, SESSION).unwrap();
        let first_csrf = header(&first, "x-csrf-token").unwrap();
        let second = request(&rt, addr, &post(PASSWORD, SAME_ORIGIN, STALE, FORM)).await;
        status(&second, 200);
        let second_cookie = cookie(&second, SESSION).unwrap();
        let second_csrf = header(&second, "x-csrf-token").unwrap();
        assert!(first_cookie != second_cookie);
        let begin = enrollment_post(TOTP_START, first_cookie, first_csrf, "");
        let start = async |path, cookie, csrf, expected| {
            let rejected = request(&rt, addr, &enrollment_post(path, cookie, csrf, "")).await;
            status(&rejected, expected);
            assert!(!rejected.contains("manual_key"));
        };
        start(TOTP_START, "", first_csrf, 401).await;
        start(TOTP_START, first_cookie, second_csrf, 403).await;
        start(
            "/api/v1/account/totp/start?code=hidden-query",
            first_cookie,
            first_csrf,
            400,
        )
        .await;
        let cross = request(
            &rt,
            addr,
            &post(
                TOTP_START,
                &format!("Origin: https://other.example\r\nX-CSRF-Token: {first_csrf}\r\n"),
                first_cookie,
                "",
            ),
        )
        .await;
        status(&cross, 403);
        let bearer = request(&rt, addr, &post(
            TOTP_START, &format!("{SAME_ORIGIN}Authorization: Bearer hidden-pat\r\nX-CSRF-Token: {first_csrf}\r\n"),
            first_cookie, "",
        )).await;
        status(&bearer, 401);
        let draft = || async {
            let issued = request(&rt, addr, &begin).await;
            status(&issued, 200);
            let issued = result(&issued);
            let id = issued["draft_id"].as_str().unwrap().to_owned();
            let secret =
                totp_rs::Secret::try_from_base32(issued["manual_key"].as_str().unwrap()).unwrap();
            let app = totp_rs::Builder::new().with_secret(secret).build().unwrap();
            (id, app)
        };
        let seconds = u64::try_from(rt.now().as_unix_micros()).unwrap() / 1_000_000;
        let (old, app) = draft().await;
        let form = |draft, code| json!({"draft_id":draft,"code":code}).to_string();
        let adjacent = app.generate(seconds + 30).to_string();
        let current = app.generate(seconds).to_string();
        assert!(current != adjacent);
        let check = async |body: String, expected| {
            let reply = request(
                &rt,
                addr,
                &enrollment_post(TOTP_CONFIRM, first_cookie, first_csrf, &body),
            )
            .await;
            status(&reply, expected);
            assert!(!reply.contains("recovery_codes"));
            assert!(header(&reply, "set-cookie").is_none());
        };
        check(form(&old, &adjacent), 409).await;
        check(form(&old, &current), 409).await;

        let (obsolete, _) = draft().await;
        let (id, app) = draft().await;
        let code = app.generate(seconds).to_string();
        let body = form(&id, &code);
        check(form(&obsolete, &code), 409).await;
        check(json!({"draft_id":id,"code":[code]}).to_string(), 400).await;
        let swapped = request(
            &rt,
            addr,
            &enrollment_post(TOTP_CONFIRM, second_cookie, first_csrf, &body),
        )
        .await;
        status(&swapped, 403);
        let foreign = request(
            &rt,
            addr,
            &enrollment_post(TOTP_CONFIRM, second_cookie, second_csrf, &body),
        )
        .await;
        status(&foreign, 409);

        let page = || PageRequest {
            after: None,
            limit: PageLimit::new(50).unwrap(),
        };
        let audit_before = db.list_audit(page()).await.unwrap().items;
        db.fail_next_transaction().unwrap();
        check(body.clone(), 503).await;
        check(body, 409).await;
        assert_eq!(db.list_audit(page()).await.unwrap().items, audit_before);
        let login = braid_db::LoginKey::new("admin").unwrap();
        let account = db.lookup_login(&login).await.unwrap().unwrap();
        assert!(account.totp.is_none());
        assert!(
            db.list_recovery_codes(
                account.user.id,
                PageRequest {
                    after: None,
                    limit: PageLimit::new(50).unwrap(),
                }
            )
            .await
            .unwrap()
            .items
            .is_empty()
        );
        let still_password_only =
            request(&rt, addr, &post(PASSWORD, SAME_ORIGIN, STALE, FORM)).await;
        assert!(result(&still_password_only) == json!({"status":"signed_in"}));

        let (id, app) = draft().await;
        let correlation = header(&first, "x-request-id").unwrap().parse().unwrap();
        db.disable_user(
            Mutation {
                actor: Actor::User {
                    user: account.user.id,
                },
                request: braid_db::Request { id: correlation },
            },
            account.user.id,
        )
        .await
        .unwrap();
        check(form(&id, &app.generate(seconds).to_string()), 401).await;
        start(TOTP_START, first_cookie, first_csrf, 401).await;
        let after = db.lookup_login(&login).await.unwrap().unwrap();
        assert_eq!(after.user.status, braid_db::AccountStatus::Disabled);
        assert!(after.totp.is_none());
        stop.send(()).unwrap();
        assert_eq!(
            serving.join().await.unwrap().1.unwrap(),
            DrainOutcome::Complete
        );
    });
}

#[test]
fn dst_password_http_ad_5_ad_6_factor_races_and_session_commit() {
    simulate(async |rt| {
        let db = DatabaseFixture::Claimed.open(rt.clone()).await;
        let enrollment_key = [7; 32];
        let server = bind(&rt, db, TotpService::new(&enrollment_key), ScriptedPassword).await;
        let db = server.shared_database();
        let addr = server.local_addr().unwrap();
        let (stop, stopping) = oneshot::channel();
        let serving = rt.spawn(server.serve_until(
            async {
                let _ = stopping.await;
            },
            Duration::from_secs(1),
        ));

        for origin in [
            "",
            "Origin: null\r\n",
            "Origin: https://sub.forge.example\r\n",
            "Origin: http://forge.example\r\n",
            "Origin: https://forge.example:444\r\n",
            "Origin: https://forge.example\r\nOrigin: https://forge.example\r\n",
        ] {
            let denied = request(&rt, addr, &post(PASSWORD, origin, STALE, FORM)).await;
            status(&denied, 403);
            assert!(header(&denied, "set-cookie").is_none());
        }
        let signed_in = request(&rt, addr, &post(PASSWORD, SAME_ORIGIN, STALE, FORM)).await;
        status(&signed_in, 200);
        assert!(result(&signed_in) == json!({"status":"signed_in"}));
        assert!(header(&signed_in, "x-csrf-token").is_some());
        let correlation = header(&signed_in, "x-request-id")
            .unwrap()
            .parse::<RequestId>()
            .unwrap();
        let current = cookie(&signed_in, SESSION).expect("no committed session cookie");
        let listed = request(
            &rt,
            addr,
            &format!("GET {LIST} HTTP/1.1\r\nHost: forge.example\r\nCookie: {current}\r\n\r\n"),
        )
        .await;
        status(&listed, 200);
        let sessions = result(&listed);
        assert!(
            sessions["items"].as_array().unwrap().iter().any(|row| {
                row["current"] == true && row["client"]["ip_address"] == "127.0.0.1"
            }),
            "session address did not come from the accepted peer"
        );
        let audit = db
            .list_audit(PageRequest {
                after: None,
                limit: PageLimit::new(30).unwrap(),
            })
            .await
            .unwrap();
        assert!(audit.items.iter().any(|row| row.request.id == correlation));

        let (app, codes) =
            enroll_fixture(db.as_ref(), &TotpService::new(&enrollment_key), &rt).await;
        rt.sleep(Duration::from_secs(30)).await;
        let begin = || async {
            let reply = request(&rt, addr, &post(PASSWORD, SAME_ORIGIN, STALE, FORM)).await;
            status(&reply, 200);
            assert!(result(&reply) == json!({"status":"second_factor_required"}));
            assert!(cookie(&reply, SESSION).is_none() && header(&reply, "x-csrf-token").is_none());
            assert!(
                reply
                    .lines()
                    .any(|line| line.contains("; HttpOnly; SameSite=Strict; Secure"))
            );
            let pending = cookie(&reply, PENDING).expect("missing continuation");
            assert!(!reply.split_once("\r\n\r\n").unwrap().1.contains(pending));
            pending.to_owned()
        };
        let first = begin().await;
        let second = begin().await;
        let third = begin().await;
        let step = app
            .generate(u64::try_from(rt.now().as_unix_micros() / 1_000_000).unwrap())
            .to_string();
        let code = json!({"method":"totp","code":step}).to_string();
        let cross = request(
            &rt,
            addr,
            &post(
                COMPLETE,
                "Origin: https://elsewhere.example\r\n",
                &first,
                &code,
            ),
        )
        .await;
        status(&cross, 403);
        let (a, b) = join(
            complete(&rt, addr, &first, &code),
            complete(&rt, addr, &second, &code),
        )
        .await;
        let (success, denial, unspent, spent) = if a.starts_with("HTTP/1.1 200 ") {
            (&a, &b, &second, &first)
        } else {
            (&b, &a, &first, &second)
        };
        status(success, 200);
        status(denial, 401);
        assert!(cookie(success, SESSION).is_some());
        assert!(success.contains("__Host-braid_pending_password=; Path=/; Max-Age=0"));
        assert!(header(denial, "set-cookie").is_none());

        let mut codes = codes.iter();
        let recovery = json!({"method":"recovery_code","code":codes.next().unwrap()}).to_string();
        let denied = complete(&rt, addr, spent, &recovery).await;
        status(&denied, 401);
        status(&complete(&rt, addr, unspent, &recovery).await, 200);
        status(&complete(&rt, addr, &third, &recovery).await, 401);

        let owner = db
            .lookup_login(&braid_db::LoginKey::new("admin").unwrap())
            .await
            .unwrap()
            .unwrap()
            .user
            .id;
        db.disable_user(
            Mutation {
                actor: Actor::User { user: owner },
                request: braid_db::Request { id: correlation },
            },
            owner,
        )
        .await
        .unwrap();
        let unused = json!({"method":"recovery_code","code":codes.next().unwrap()}).to_string();
        let rejected = complete(&rt, addr, &third, &unused).await;
        status(&rejected, 401);
        assert!(header(&rejected, "set-cookie").is_none());
        let rejected = request(&rt, addr, &post(PASSWORD, SAME_ORIGIN, STALE, FORM)).await;
        status(&rejected, 200);
        assert!(result(&rejected) == json!({"status":"invalid_credentials","remaining":4}));
        stop.send(()).unwrap();
        assert_eq!(
            serving.join().await.unwrap().1.unwrap(),
            DrainOutcome::Complete
        );
    });
}

#[test]
fn dst_password_http_shutdown_waits_for_cancelled_password_accounting() {
    struct Gate(Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>);
    impl PasswordVerifier for Gate {
        async fn verify(&self, _: PasswordVerification) -> std::io::Result<bool> {
            let (entered, release) = self.0.lock().unwrap().take().unwrap();
            entered.send(()).unwrap();
            release.await.unwrap();
            Ok(false)
        }
    }
    simulate(async |rt| {
        let (entered, waiting) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        let db = DatabaseFixture::Claimed.open(rt.clone()).await;
        let server = bind(
            &rt,
            db,
            TotpService::new(&[7; 32]),
            Gate(Mutex::new(Some((entered, gate)))),
        )
        .await;
        let addr = server.local_addr().unwrap();
        let (stop, stopping) = oneshot::channel();
        let serving = rt.spawn(server.serve_until(
            async {
                let _ = stopping.await;
            },
            Duration::from_secs(1),
        ));
        let mut listener_done = pin!(serving.join());
        let mut socket = rt.connect_tcp(addr).await.unwrap();
        socket
            .write_all(post(PASSWORD, SAME_ORIGIN, STALE, FORM).as_bytes())
            .await
            .unwrap();
        waiting.await.unwrap();
        let limited = request(&rt, addr, &post(PASSWORD, SAME_ORIGIN, STALE, FORM)).await;
        status(&limited, 200);
        assert!(result(&limited) == json!({"status":"prehash_limited"}));
        let denied_id: RequestId = header(&limited, "x-request-id").unwrap().parse().unwrap();
        drop(socket);
        stop.send(()).unwrap();
        assert!(
            rt.timeout(Duration::from_secs(2), listener_done.as_mut())
                .await
                .is_err()
        );
        release.send(()).unwrap();
        let (db, _) = listener_done.await.unwrap();
        let db = Arc::into_inner(db).expect("password accounting still owns the database");
        let audit = db
            .list_audit(PageRequest {
                after: None,
                limit: PageLimit::new(30).unwrap(),
            })
            .await
            .unwrap();
        let denial = audit
            .items
            .iter()
            .find(|entry| entry.request.id == denied_id)
            .expect("prehash response did not commit an audit entry");
        assert_eq!(
            denial.action,
            AuditAction::SignInDenied(SignInMethod::Password)
        );
        assert_eq!(denial.actor, Actor::Anonymous);
        assert_eq!(denial.result, AuditResult::Denied);
        let pair = braid_db::PasswordAttempt::new(
            braid_db::LoginKey::new("admin").unwrap(),
            "127.0.0.1".parse().unwrap(),
        );
        assert_eq!(
            db.password_status(&pair).await.unwrap(),
            braid_db::PasswordStatus::Ready { remaining: 4 }
        );
    });
}
