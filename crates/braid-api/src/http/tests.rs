use super::{
    input,
    limits::{Limiter, RateLimits},
    routes,
    server::{App, match_request},
};
use crate::{
    CsrfProof, ROUTES, Services,
    http::{Verified, Verifier, VerifyRequest},
    registry::tests::instance_edit_key,
};
use braid_authz::Principal;
use braid_db::{Db, PageLimit, PageRequest as DbPageRequest};
use braid_db_mem::MemDb;
use braid_outbox::{
    Wake,
    live::{Cursor, Live},
};
use braid_rt::{Clock, Rng, Runtime};
use braid_types::{Actor, ApiError, ErrorCode, RequestId, UserId};
use bytes::Bytes;
use futures_util::{
    future::{Either, join, select},
    io::{AsyncReadExt, AsyncWriteExt},
};
use http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use rt_sim::{SimRuntime, Simulation, Step};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    future::Future,
    hint::black_box,
    net::SocketAddr,
    num::NonZeroU32,
    pin::pin,
    sync::{Arc, Mutex},
};

const EDIT_TEMPLATE: &str = "/api/v1/repos/{repo}/comments/{comment}";
const EDIT_PATH: &str = "/api/v1/repos/one/comments/7";
const OWNER: &str = "0194504a-0000-7000-8000-000000000001";
const FIXTURE_ID: &str = "0194504a-0000-7000-8000-000000000010";

struct TestAuth(Option<UserId>);

impl Verifier for TestAuth {
    async fn verify(&self, _: &impl Db, _: VerifyRequest<'_>) -> Result<Verified, ErrorCode> {
        Ok(Verified {
            actor: self.0.map_or(Actor::Anonymous, |user| Actor::User { user }),
            principal: self.0.map(|user| Principal {
                user,
                instance_admin: user == OWNER.parse().unwrap(),
            }),
            web_session: None,
            web_session_account: None,
            csrf: CsrfProof::Verified,
            session_headers: None,
        })
    }
}

fn simulate<F: Future<Output = ()> + Send + 'static>(work: impl FnOnce(SimRuntime) -> F) {
    let seed = std::env::var("BRAID_SEED").map_or(29, |v| v.parse().unwrap());
    let mut sim = Simulation::new(seed);
    let rt = sim.runtime();
    rt.spawn_detached(work(rt.clone()));
    for _ in 0..500 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => panic!("{}", sim.trace()),
            _ => {}
        }
    }
    panic!("HTTP fixture did not complete:\n{}", sim.trace());
}

async fn edit(
    rt: &SimRuntime,
    auth: &TestAuth,
    path: &str,
    body: impl Into<Bytes>,
) -> (StatusCode, HeaderMap, Bytes) {
    let db = MemDb::new(rt.clone());
    let request = Request::patch(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, "\"7\"")
        .body(Full::new(body.into()))
        .unwrap();
    respond(rt, &db, auth, request).await
}

async fn respond(
    rt: &SimRuntime,
    db: &MemDb,
    auth: &TestAuth,
    request: Request<Full<Bytes>>,
) -> (StatusCode, HeaderMap, Bytes) {
    respond_with_live(rt, db, auth, request, &Live::new(Wake::default())).await
}

async fn respond_with_live(
    rt: &SimRuntime,
    db: &MemDb,
    auth: &impl Verifier,
    request: Request<Full<Bytes>>,
    live: &Live,
) -> (StatusCode, HeaderMap, Bytes) {
    let app = App {
        rt,
        services: Services::new(db),
        verifier: auth,
        limiter: Limiter::new(RateLimits::default()),
        live,
        web: None,
        https_ingress: false,
        password: None,
    };
    respond_to(&app, request).await
}

async fn respond_to(
    app: &App<'_, SimRuntime, MemDb, impl Verifier>,
    request: Request<Full<Bytes>>,
) -> (StatusCode, HeaderMap, Bytes) {
    let id: RequestId = FIXTURE_ID.parse().unwrap();
    let peer: SocketAddr = "127.0.0.1:26000".parse().unwrap();
    let matched = match_request(&request);
    let (parts, payload) = app
        .respond(id, peer, matched, request, None)
        .await
        .into_parts();
    (
        parts.status,
        parts.headers,
        payload.collect().await.unwrap().to_bytes(),
    )
}

#[test]
fn op_1_admission_precedes_body_loads_and_password_work() {
    use super::BucketPolicy;
    use crate::registry::tests::{PASSWORD_WORK, RESOURCE_LOADS, SETUP_PATH, SIGN_IN_PATH};
    use braid_rt::Duration;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct CountVerifier(AtomicUsize);

    impl Verifier for CountVerifier {
        async fn verify(
            &self,
            db: &impl Db,
            request: VerifyRequest<'_>,
        ) -> Result<Verified, ErrorCode> {
            self.0.fetch_add(1, Ordering::Relaxed);
            let user = match request
                .headers
                .get(header::AUTHORIZATION)
                .map(|h| h.as_bytes())
            {
                Some(b"fixture-user") => Some(OWNER.parse().unwrap()),
                Some(b"fixture-other") => Some(FIXTURE_ID.parse().unwrap()),
                Some(_) => return Err(ErrorCode::Unauthenticated),
                None => None,
            };
            TestAuth(user).verify(db, request).await
        }
    }

    simulate(|rt| async move {
        let db = MemDb::new(rt.clone());
        let verifier = CountVerifier::default();
        let low = BucketPolicy::new(NonZeroU32::MIN, NonZeroU32::new(30).unwrap());
        let app = App {
            rt: &rt,
            services: Services::new(&db),
            verifier: &verifier,
            live: &Live::new(Wake::default()),
            limiter: Limiter::new(RateLimits {
                anonymous: low,
                read: low,
                sign_in: low,
                setup: low,
                ..RateLimits::default()
            }),
            web: None,
            https_ingress: false,
            password: None,
        };
        let counts = || {
            (
                verifier.0.load(Ordering::Relaxed),
                RESOURCE_LOADS.get(),
                PASSWORD_WORK.get(),
            )
        };
        let send = |method, path, peer: &str, credential, body: &'static [u8]| {
            let peer: SocketAddr = peer.parse().unwrap();
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .header("x-forwarded-for", "198.51.100.2");
            if let Some(credential) = credential {
                request = request.header(header::AUTHORIZATION, credential);
            }
            let request = request.body(Full::new(Bytes::from_static(body))).unwrap();
            let route = match_request(&request);
            app.respond(FIXTURE_ID.parse().unwrap(), peer, route, request, None)
        };
        let post = |path, peer, body| send(http::Method::POST, path, peer, None::<&str>, body);
        let page = |peer, credential| {
            send(
                http::Method::GET,
                "/api/v1/fixture/pages",
                peer,
                credential,
                b"",
            )
        };
        let one = "192.0.2.1:1234";
        let one_mapped = "[::ffff:192.0.2.1]:5678";
        let two = "192.0.2.2:1234";

        assert_eq!(post(SIGN_IN_PATH, one, b"").await.status(), StatusCode::OK);
        assert_eq!(counts(), (1, 1, 1));
        let rejected = post(SIGN_IN_PATH, one_mapped, b"over the zero byte cap").await;
        assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(rejected.headers()[header::RETRY_AFTER], "2");
        assert_eq!(counts(), (1, 1, 1));
        assert_eq!(post(SETUP_PATH, one, b"").await.status(), StatusCode::OK);
        assert_eq!(post(SIGN_IN_PATH, two, b"").await.status(), StatusCode::OK);
        assert_eq!(counts(), (3, 3, 3));
        let rejected = post(SETUP_PATH, one, b"").await;
        assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(counts(), (3, 3, 3));

        // A rejected credential spends anonymous budget, not a fresh bucket
        // named by an unverified header. The next request cannot load anything.
        assert_eq!(
            page(one, Some("bogus")).await.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            page(one, None).await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(counts(), (5, 3, 3));
        assert_eq!(page(two, None).await.status(), StatusCode::OK);
        assert_eq!(
            page(one, Some("fixture-user")).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            page(two, Some("fixture-user")).await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            page(one, Some("fixture-other")).await.status(),
            StatusCode::OK
        );
        let standard = send(
            http::Method::PATCH,
            EDIT_PATH,
            two,
            Some("fixture-user"),
            b"",
        );
        assert_eq!(standard.await.status(), StatusCode::BAD_REQUEST);
        assert_eq!(counts(), (10, 6, 3));

        rt.sleep(Duration::from_micros(1_500_000)).await;
        let rejected = post(SIGN_IN_PATH, one, b"").await;
        assert_eq!(rejected.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(rejected.headers()[header::RETRY_AFTER], "1");
        rt.sleep(Duration::from_micros(500_000)).await;
        assert_eq!(post(SIGN_IN_PATH, one, b"").await.status(), StatusCode::OK);
        assert_eq!(counts(), (11, 7, 4));
    });
}

#[test]
fn admin_audit_requires_admin_and_pages_matching_rows() {
    const PATH: &str = "/api/v1/admin/audit";
    const SECOND_DENIAL: &str = "0194504a-0000-7000-8000-000000000020";
    simulate(|rt| async move {
        let db = MemDb::new(rt.clone());
        let request = |id: &str| braid_db::Request {
            id: id.parse().unwrap(),
        };
        let at = rt.now().as_unix_micros();
        db.record_password_denial(request(FIXTURE_ID))
            .await
            .unwrap();
        db.rotate_setup_token(
            request(FIXTURE_ID),
            braid_db::IssuedCredential {
                hash: braid_db::SetupTokenHash::from_bytes([71; 32]),
                display_hint: [71; 4],
            },
        )
        .await
        .unwrap();
        db.record_password_denial(request(SECOND_DENIAL))
            .await
            .unwrap();

        let get = async |auth: &TestAuth, query: &str| {
            respond(
                &rt,
                &db,
                auth,
                Request::get(format!("{PATH}{query}"))
                    .body(Full::new(Bytes::new()))
                    .unwrap(),
            )
            .await
        };
        assert_eq!(get(&TestAuth(None), "").await.0, StatusCode::UNAUTHORIZED);
        let member = TestAuth(Some(SECOND_DENIAL.parse().unwrap()));
        assert_eq!(get(&member, "").await.0, StatusCode::FORBIDDEN);

        let admin = TestAuth(Some(OWNER.parse().unwrap()));
        let (status, headers, body) = get(&admin, "?result=denied&limit=1").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let json = |body: Bytes| serde_json::from_slice::<serde_json::Value>(&body).unwrap();
        let first = json(body);
        assert_eq!(
            first["items"],
            serde_json::json!([{
                "sequence": "1",
                "actor": {"kind": "anonymous"},
                "principal": null,
                "action": "sign_in_denied",
                "resource": {"kind": "sign_in", "method": "password"},
                "request_id": FIXTURE_ID,
                "result": "denied",
                "recorded_at": at.to_string(),
            }])
        );
        let cursor = first["next_cursor"].as_str().unwrap();
        let (status, _, body) =
            get(&admin, &format!("?result=denied&limit=1&cursor={cursor}")).await;
        assert_eq!(status, StatusCode::OK);
        let last = json(body);
        assert_eq!(last["items"].as_array().unwrap().len(), 1);
        assert_eq!(last["items"][0]["request_id"], SECOND_DENIAL);
        assert_eq!(last["next_cursor"], serde_json::Value::Null);

        let (_, _, body) = get(
            &admin,
            &format!(
                "?result=applied&request_id={FIXTURE_ID}&from={at}&before={}",
                at + 1
            ),
        )
        .await;
        let setup = json(body);
        assert_eq!(setup["items"].as_array().unwrap().len(), 1);
        assert_eq!(
            setup["items"][0]["actor"],
            serde_json::json!({"kind": "braid", "component": "settings"})
        );
        assert_eq!(
            setup["items"][0]["resource"],
            serde_json::json!({"kind": "instance"})
        );

        let (_, _, body) = get(&admin, &format!("?before={at}")).await;
        assert_eq!(json(body)["items"], serde_json::json!([]));
        for invalid in [
            "?result=ok",
            "?result=applied&%72esult=applied",
            "?request_id=0",
            "?from=10&before=9",
            "?before=%00",
            "?cursor=0",
            "?cursor=%2b1",
            "?unexpected=1",
            "?limit=101",
        ] {
            assert_eq!(
                get(&admin, invalid).await.0,
                StatusCode::BAD_REQUEST,
                "{invalid}"
            );
        }
        let page = DbPageRequest {
            after: None,
            limit: PageLimit::new(10).unwrap(),
        };
        assert_eq!(db.list_audit(page.clone()).await.unwrap().items.len(), 3);
        assert_eq!(db.read_outbox(page).await.unwrap().items.len(), 3);
    });
}

#[test]
fn admin_audit_displays_lockout_without_the_login_or_source() {
    simulate(|rt| async move {
        let db = MemDb::new(rt.clone());
        let request = braid_db::Request {
            id: FIXTURE_ID.parse().unwrap(),
        };
        let pair = braid_db::PasswordAttempt::new(
            braid_db::LoginKey::new("private-login@example.test").unwrap(),
            "192.0.2.123".parse().unwrap(),
        );
        for _ in 0..5 {
            db.record_password_failure(request, pair.clone())
                .await
                .unwrap();
        }
        let admin = TestAuth(Some(OWNER.parse().unwrap()));
        let query = Request::get("/api/v1/admin/audit?result=locked_out")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let (status, _, body) = respond(&rt, &db, &admin, query).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({
                "items": [{
                    "sequence": "5",
                    "actor": {"kind": "anonymous"},
                    "principal": null,
                    "action": "password_lockout",
                    "resource": {
                        "kind": "password_throttle",
                        "id": "1",
                        "until": (rt.now().as_unix_micros() + 900_000_000).to_string()
                    },
                    "request_id": FIXTURE_ID,
                    "result": "locked_out",
                    "recorded_at": rt.now().as_unix_micros().to_string()
                }],
                "next_cursor": null
            }),
        );
    });
}

#[test]
fn wa_7_registered_forms_reject_non_exact_shapes() {
    simulate(|rt| async move {
        // Any new form exposed under /api/v1 must bring a positive fixture
        // and negative cases. A registry with no exercised forms is not proof.
        let mut exercised = 0;
        for route in ROUTES
            .iter()
            .map(|r| r.spec())
            .filter(|spec| spec.path.starts_with("/api/v1/") && spec.request_type.is_some())
        {
            if matches!(
                route.authentication,
                crate::Authentication::PasswordSignIn | crate::Authentication::PasswordContinuation
            ) || route.path == "/api/v1/account/totp/confirm"
            {
                check_identity_form(&rt, route).await;
                exercised += 1;
                continue;
            }
            if route.path == "/api/v1/events/{stream_id}/topics" {
                check_topic_form(&rt).await;
                exercised += 1;
                continue;
            }
            if matches!(route.path, "/api/v1/setup/validate" | "/api/v1/setup/claim") {
                check_setup_form(&rt, route.path).await;
                exercised += 1;
                continue;
            }
            if route.path == "/api/v1/admin/settings" {
                check_instance_settings_form(&rt).await;
                exercised += 1;
                continue;
            }
            assert_eq!(
                route.path, EDIT_TEMPLATE,
                "add a form fixture for {}",
                route.path
            );
            let owner = TestAuth(Some(OWNER.parse().unwrap()));
            let valid = edit(&rt, &owner, EDIT_PATH, r#"{"text":"edited"}"#).await;
            assert_eq!(valid.0, StatusCode::OK);
            assert_eq!(&valid.2[..], br#"{"comment":7,"text":"edited"}"#);
            for invalid in [
                r#"["edited"]"#,
                r#"{"text":["x"]}"#,
                r#"{"text":"x","text":"y"}"#,
                r#"{"text":"x","te\u0078t":"y"}"#,
                r#"{"text":"x","extra":1}"#,
                r#"{"text":{"value":"x"}}"#,
                r#"{"text":null}"#,
                r#"{"text":17}"#,
                r#"{"text":true}"#,
                r#"{}"#,
                r#"{"text":"x"} {}"#,
                r#"{"text":"x","state":{"status":"resolved","rationale":["one"]}}"#,
                r#"{"text":"x","state":{"status":"resolved","rationale":"x","extra":false}}"#,
                r#"{"text":"x","state":{"status":"resolved","rationale":"x","rationale":"y"}}"#,
                r#"{"text":"x","state":["resolved","x"]}"#,
            ] {
                let (status, _, body) = edit(&rt, &owner, EDIT_PATH, invalid).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
                let error: ApiError = serde_json::from_slice(&body).unwrap();
                assert_eq!(error.code, ErrorCode::InvalidRequest, "{invalid}");
            }
            exercised += 1;
        }
        assert!(exercised > 0);
    });
}

async fn check_identity_form(rt: &SimRuntime, route: &crate::RouteSpec) {
    use crate::registry::tests::{DatabaseFixture, DenyPassword};
    use crate::{
        Authentication,
        http::{PasswordOrigin, password::PasswordHttp},
        identity::totp::TotpService,
    };
    use braid_db::{LoginKey, User};

    struct FormBrowser(Option<User>);
    impl Verifier for FormBrowser {
        async fn verify(
            &self,
            db: &impl Db,
            request: VerifyRequest<'_>,
        ) -> Result<Verified, ErrorCode> {
            let mut result = TestAuth(self.0.as_ref().map(|user| user.id))
                .verify(db, request)
                .await?;
            if let Some(user) = &self.0 {
                result.web_session = Some(FIXTURE_ID.parse().unwrap());
                result.web_session_account = Some(user.clone());
            }
            Ok(result)
        }
    }
    let db = DatabaseFixture::Claimed.open(rt.clone()).await;
    let browser = FormBrowser(
        db.lookup_login(&LoginKey::new("admin").unwrap())
            .await
            .unwrap()
            .map(|login| login.user),
    );
    let password = PasswordHttp {
        origin: PasswordOrigin::from_uri(&"https://forge.example".parse().unwrap()).unwrap(),
        starter: Box::new(DenyPassword),
        totp: TotpService::new(&[7; 32]),
        cookies: crate::http::SessionCookies::default(),
    };
    let send = |body: &str| {
        let request = Request::post(route.path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, "https://forge.example")
            .body(Full::new(Bytes::copy_from_slice(body.as_bytes())))
            .unwrap();
        let db = &db;
        let password = &password;
        let verifier = &browser;
        async move {
            let app = App {
                rt,
                services: Services::new(db),
                verifier,
                limiter: Limiter::new(RateLimits::default()),
                live: &Live::new(Wake::default()),
                web: None,
                https_ingress: true,
                password: Some(password),
            };
            let matched = match_request(&request);
            let reply = app
                .respond(
                    FIXTURE_ID.parse().unwrap(),
                    "127.0.0.1:26000".parse().unwrap(),
                    matched,
                    request,
                    None,
                )
                .await;
            (
                reply.status(),
                reply.into_body().collect().await.unwrap().to_bytes(),
            )
        }
    };
    let (valid, accepted, invalid) = if route.authentication == Authentication::PasswordSignIn {
        (
            r#"{"login":"admin","password":"fixture"}"#,
            StatusCode::OK,
            [
                r#"["admin","fixture"]"#,
                r#"{"login":"admin","password":["fixture"]}"#,
                r#"{"login":"admin","password":"fixture","source":"127.0.0.1"}"#,
                r#"{"login":"admin","login":"again","password":"fixture"}"#,
            ],
        )
    } else if route.authentication == Authentication::PasswordContinuation {
        (
            r#"{"method":"totp","code":"000000"}"#,
            StatusCode::UNAUTHORIZED,
            [
                r#"["totp","000000"]"#,
                r#"{"method":"totp","code":["000000"]}"#,
                r#"{"method":"totp","code":"000000","selector":"hidden"}"#,
                r#"{"method":"totp","code":"000000","code":"111111"}"#,
            ],
        )
    } else {
        (
            r#"{"draft_id":"11111111111111111111111111111111","code":"012345"}"#,
            StatusCode::CONFLICT,
            [
                r#"["11111111111111111111111111111111","012345"]"#,
                r#"{"draft_id":"11111111111111111111111111111111","code":["012345"]}"#,
                r#"{"draft_id":"11111111111111111111111111111111","code":"012345","user":"other"}"#,
                r#"{"draft_id":"11111111111111111111111111111111","code":"012345","code":"654321"}"#,
            ],
        )
    };
    assert_eq!(send(valid).await.0, accepted);
    for body in invalid {
        let (status, payload) = send(body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            serde_json::from_slice::<ApiError>(&payload).unwrap().code,
            ErrorCode::InvalidRequest
        );
    }
    assert_eq!(
        send(&" ".repeat(route.body_cap + 1)).await.0,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

async fn check_setup_form(rt: &SimRuntime, path: &str) {
    use crate::{
        http::SessionCookies,
        registry::tests::{DatabaseFixture, FixtureSetupHasher, VALID_SETUP_TOKEN},
        setup::routes::SetupService,
    };
    let db = DatabaseFixture::SetupOpen.open(rt.clone()).await;
    let setup = SetupService::new(rt.clone(), FixtureSetupHasher, SessionCookies::default());
    let mut services = Services::new(&db);
    services.setup = Some(&setup);
    let auth = TestAuth(None);
    let live = Live::new(Wake::default());
    let mut limits = RateLimits::default();
    limits.setup.burst = NonZeroU32::new(32).unwrap();
    let app = App {
        rt,
        services,
        verifier: &auth,
        limiter: Limiter::new(limits),
        live: &live,
        web: None,
        https_ingress: true,
        password: None,
    };
    let post = |body: String| {
        respond_to(
            &app,
            Request::post(path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(body)))
                .unwrap(),
        )
    };
    let token = VALID_SETUP_TOKEN;
    let claim = path.ends_with("/claim");
    let fields = if claim {
        r#","username":"admin","password":"fixture password""#
    } else {
        ""
    };
    let mut invalid = vec![
        format!(r#"["{token}"]"#),
        format!(r#"{{"token":["{token}"]{fields}}}"#),
        format!(r#"{{"token":{{"value":"{token}"}}{fields}}}"#),
        format!(r#"{{"token":"{token}","toke\u006e":"{token}"{fields}}}"#),
        format!(r#"{{"token":"{token}"{fields},"extra":true}}"#),
    ];
    if claim {
        invalid.extend([
            format!(r#"{{"token":"{token}","username":["admin"],"password":"fixture password"}}"#),
            format!(r#"{{"token":"{token}","username":"admin","password":{{"value":"fixture"}}}}"#),
            format!(r#"{{"token":"{token}"{fields},"email":["admin@example.org"]}}"#),
        ]);
    }
    for body in invalid {
        let (status, headers, response) = post(body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            serde_json::from_slice::<ApiError>(&response).unwrap().code,
            ErrorCode::InvalidRequest,
        );
        assert!(!headers.contains_key(header::SET_COOKIE));
        assert!(!db.is_claimed().await.unwrap());
    }
    let (status, headers, response) = post(format!(r#"{{"token":"{token}"{fields}}}"#)).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    assert_eq!(response, r#"{"ok":true}"#);
    assert_eq!(headers.contains_key(header::SET_COOKIE), claim);
    assert_eq!(db.is_claimed().await.unwrap(), claim);
}

async fn check_instance_settings_form(rt: &SimRuntime) {
    use crate::registry::tests::{BROWSER_SESSION, DatabaseFixture};

    struct Admin;
    impl Verifier for Admin {
        async fn verify(&self, _: &impl Db, _: VerifyRequest<'_>) -> Result<Verified, ErrorCode> {
            let user = OWNER.parse().unwrap();
            Ok(Verified {
                actor: Actor::User { user },
                principal: Some(Principal {
                    user,
                    instance_admin: true,
                }),
                web_session: Some(BROWSER_SESSION.parse().unwrap()),
                web_session_account: None,
                csrf: CsrfProof::Verified,
                session_headers: None,
            })
        }
    }
    let db = DatabaseFixture::Claimed.open(rt.clone()).await;
    let live = Live::new(Wake::default());
    let put = |body: &'static str| {
        respond_with_live(
            rt,
            &db,
            &Admin,
            Request::put("/api/v1/admin/settings")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::IF_MATCH, "\"0\"")
                .body(Full::new(Bytes::from_static(body.as_bytes())))
                .unwrap(),
            &live,
        )
    };
    let head = db.outbox_head().await.unwrap();
    for invalid in [
        r#"["https://forge.example","forge.example",22]"#,
        r#"{"public_url":["https://forge.example"],"ssh_host":"forge.example","ssh_port":22}"#,
        r#"{"public_url":"https://forge.example","ssh_host":{"host":"forge.example"},"ssh_port":22}"#,
        r#"{"public_url":"https://forge.example","ssh_host":"forge.example","ssh_port":"22"}"#,
        r#"{"public_url":"https://forge.example","ssh_host":"forge.example","ssh_port":0}"#,
        r#"{"public_url":"https://forge.example","ssh_host":"forge.example","ssh_port":65536}"#,
        r#"{"public_url":"https://forge.example","ssh_host":"forge.example","ssh_port":22,"ssh_por\u0074":2222}"#,
        r#"{"public_url":"https://forge.example","ssh_host":"forge.example","ssh_port":22,"runners":"ready"}"#,
        r#"{"public_url":"https://forge.example","ssh_host":"forge.example","ssh_port":22,"content_origin":["https://other.example"]}"#,
    ] {
        let (status, _, body) = put(invalid).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
        assert_eq!(
            serde_json::from_slice::<ApiError>(&body).unwrap().code,
            ErrorCode::InvalidRequest
        );
    }
    assert!(db.instance_settings().await.unwrap().is_none());
    assert_eq!(db.outbox_head().await.unwrap(), head);

    let valid = put(r#"{"public_url":"https://FORGE.example:443/","ssh_host":"Forge.EXAMPLE.","ssh_port":2222,"content_origin":"https://Files.example:8443/"}"#).await;
    assert_eq!(valid.0, StatusCode::OK);
    let value: serde_json::Value = serde_json::from_slice(&valid.2).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "version":"1",
            "addresses":{
                "public_url":"https://forge.example",
                "ssh_host":"forge.example",
                "ssh_port":2222,
                "content_origin":"https://files.example:8443"
            },
            "reachability":"not_checked","runners":"waiting","agents":"waiting"
        })
    );
}

async fn check_topic_form(rt: &SimRuntime) {
    struct Browser(UserId);

    impl Verifier for Browser {
        async fn verify(
            &self,
            db: &impl Db,
            request: VerifyRequest<'_>,
        ) -> Result<Verified, ErrorCode> {
            let mut verified = TestAuth(Some(self.0)).verify(db, request).await?;
            verified.web_session = Some(FIXTURE_ID.parse().unwrap());
            Ok(verified)
        }
    }

    let live = Live::new(Wake::default());
    let db = MemDb::new(rt.clone());
    let owner: UserId = OWNER.parse().unwrap();
    let id: RequestId = FIXTURE_ID.parse().unwrap();
    let _stream = live
        .open(&db, id.into(), owner, Cursor::Fresh)
        .await
        .unwrap();
    let path = format!("/api/v1/events/{id}/topics");
    let auth = Browser(owner);
    let post = |body: &'static str| {
        respond_with_live(
            rt,
            &db,
            &auth,
            Request::post(&path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from_static(body.as_bytes())))
                .unwrap(),
            &live,
        )
    };
    let (status, _, body) = post(r#"{"topics":["account"]}"#).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, r#"{"topics":["account"]}"#);
    for invalid in [
        r#"["account"]"#,
        r#"{"topics":"account"}"#,
        r#"{"topics":["account"],"topics":[]}"#,
        r#"{"topics":[],"topic\u0073":[]}"#,
        r#"{"topics":[],"extra":1}"#,
        r#"{"topics":[["account"]]}"#,
        r#"{"topics":null}"#,
        r#"{"topics":[{"kind":"account"}]}"#,
        r#"{}"#,
    ] {
        let (status, _, body) = post(invalid).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
        assert_eq!(
            serde_json::from_slice::<ApiError>(&body).unwrap().code,
            ErrorCode::InvalidRequest
        );
    }
}

#[test]
fn ad_10_private_and_missing_responses_are_identical() {
    simulate(|rt| async move {
        for _ in 0..256 {
            let mut sample = [0; 8];
            rt.fill_bytes(&mut sample).unwrap();
            let n = u32::from_le_bytes(sample[4..].try_into().unwrap());
            let actor = TestAuth(Some(
                format!("0194504a-0000-7000-8000-0001{n:08x}")
                    .parse()
                    .unwrap(),
            ));
            let hidden = if sample[0] & 2 == 0 {
                EDIT_PATH
            } else {
                "/api/v1/repos/%6fne/comments/%37"
            };
            let missing = if sample[0] & 4 == 0 {
                format!(
                    "/api/v1/repos/missing-{}/comments/7",
                    u64::from_le_bytes(sample)
                )
            } else {
                format!(
                    "/api/v1/repos/one/comments/{}",
                    u64::from_le_bytes(sample) | 8
                )
            };
            let payload = format!(
                r#"{{"text":"{}"}}"#,
                u32::from_le_bytes(sample[4..].try_into().unwrap())
            );
            let hidden = edit(&rt, &actor, hidden, payload.clone()).await;
            let absent = edit(&rt, &actor, &missing, payload).await;
            assert_eq!(hidden.0, StatusCode::NOT_FOUND);
            assert_eq!(hidden, absent);
            let error: ApiError = serde_json::from_slice(&hidden.2).unwrap();
            assert_eq!(error.code, ErrorCode::NotFound);
            assert_eq!(error.request_id.to_string(), FIXTURE_ID);
        }
    });
}

#[test]
fn ad_10_wire_concealment_differs_only_in_generated_correlation() {
    const MISSING: &str = "/api/v1/repos/missing/comments/7";
    let [private, missing] = concealed_wires(EDIT_PATH, MISSING);
    let [missing_fixed, _] = concealed_wires(MISSING, EDIT_PATH);
    for wire in [&private, &missing, &missing_fixed] {
        assert!(wire.starts_with("HTTP/1.1 404 "), "{wire:?}");
    }
    // Replaying the same seed gives both first requests the same runtime ID
    // and time without adding a production request-ID injection mechanism.
    assert_eq!(private, missing_fixed);
    let id = |wire: &str| {
        let (headers, body) = wire.split_once("\r\n\r\n").unwrap();
        let error: ApiError = serde_json::from_str(body).unwrap();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(
            headers
                .lines()
                .any(|line| line == format!("x-request-id: {}", error.request_id))
        );
        error.request_id.to_string()
    };
    let first_id = id(&private);
    let second_id = id(&missing);
    assert_ne!(first_id, second_id);
    assert_eq!(missing.matches(&second_id).count(), 2);
    assert_eq!(private, missing.replace(&second_id, &first_id));
}

fn concealed_wires(first: &'static str, second: &'static str) -> [String; 2] {
    let output = Arc::new(Mutex::new(None));
    let captured = output.clone();
    simulate(move |rt| async move {
        let server = super::Server::bind(
            rt.clone(),
            "127.0.0.1:0".parse().unwrap(),
            MemDb::new(rt.clone()),
            TestAuth(Some(
                "0194504a-0000-7000-8000-000000000009".parse().unwrap(),
            )),
        )
        .await
        .unwrap();
        let addr = server.local_addr().unwrap();
        let client = async {
            let mut wires = [String::new(), String::new()];
            let body = r#"{"text":"edit"}"#;
            for (path, wire) in [first, second].into_iter().zip(&mut wires) {
                let mut stream = rt.connect_tcp(addr).await.unwrap();
                let request = format!(
                    "PATCH {path} HTTP/1.1\r\nHost: braid\r\nContent-Type: application/json\r\n\
                     If-Match: \"7\"\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(request.as_bytes()).await.unwrap();
                stream.read_to_string(wire).await.unwrap();
            }
            wires
        };
        match select(pin!(server.serve()), pin!(client)).await {
            Either::Left((result, _)) => panic!("listener stopped: {result:?}"),
            Either::Right((wires, _)) => *captured.lock().unwrap() = Some(wires),
        };
    });
    Arc::into_inner(output)
        .unwrap()
        .into_inner()
        .unwrap()
        .unwrap()
}

#[test]
fn ad_4_nonempty_form_stops_reading_as_soon_as_stream_exceeds_cap() {
    simulate(|rt| async move {
        let body_cap = ROUTES
            .iter()
            .find(|route| route.spec().path == EDIT_TEMPLATE)
            .unwrap()
            .spec()
            .body_cap;
        let server = super::Server::bind(
            rt.clone(),
            "127.0.0.1:0".parse().unwrap(),
            MemDb::new(rt.clone()),
            TestAuth(Some(OWNER.parse().unwrap())),
        )
        .await
        .unwrap();
        let addr = server.local_addr().unwrap();
        let client = async {
            let head = format!(
                "PATCH {EDIT_PATH} HTTP/1.1\r\nHost: braid\r\nContent-Type: application/json\r\n\
                 Transfer-Encoding: chunked\r\nIf-Match: \"7\"\r\n\r\n"
            );
            let mut stream = rt.connect_tcp(addr).await.unwrap();
            stream.write_all(head.as_bytes()).await.unwrap();
            let form = r#"{"text":"ok"}"#;
            stream
                .write_all(format!("{:x}\r\n{form}\r\n0\r\n\r\n", form.len()).as_bytes())
                .await
                .unwrap();
            let mut wire = String::new();
            stream.read_to_string(&mut wire).await.unwrap();
            assert!(wire.starts_with("HTTP/1.1 200 "), "{wire:?}");
            assert!(wire.ends_with(r#"{"comment":7,"text":"ok"}"#), "{wire:?}");

            let before = rt.monotonic_micros();
            let mut stream = rt.connect_tcp(addr).await.unwrap();
            stream.write_all(head.as_bytes()).await.unwrap();
            stream
                .write_all(
                    format!("{body_cap:x}\r\n{}\r\n1\r\nx\r\n", "x".repeat(body_cap)).as_bytes(),
                )
                .await
                .unwrap();
            // A terminal chunk is deliberately absent. The cap is enforced
            // on the stream, not after the entire body has been collected.
            let mut wire = String::new();
            stream.read_to_string(&mut wire).await.unwrap();
            assert!(wire.starts_with("HTTP/1.1 413 "), "{wire:?}");
            assert_eq!(rt.monotonic_micros(), before);
        };
        match select(pin!(server.serve()), pin!(client)).await {
            Either::Left((result, _)) => panic!("listener stopped: {result:?}"),
            Either::Right(((), _)) => {}
        };
    });
}

#[test]
fn conditional_dispatch_preserves_state_audit_and_outbox_on_failure() {
    use crate::registry::tests::{DB_PATH, DatabaseFixture};
    simulate(|rt| async move {
        let db = DatabaseFixture::Claimed.open(rt.clone()).await;
        let owner = TestAuth(Some(OWNER.parse().unwrap()));
        let request = |version: Option<&str>| {
            let mut request = Request::post(DB_PATH).header("x-forwarded-for", "198.51.100.1");
            if let Some(version) = version {
                request = request.header(header::IF_MATCH, version);
            }
            request.body(Full::new(Bytes::new())).unwrap()
        };
        let page = || DbPageRequest {
            after: None,
            limit: PageLimit::new(100).unwrap(),
        };
        let before = db.read_outbox(page()).await.unwrap().items;
        let before_audit = db.list_audit(page()).await.unwrap().items;
        let mut duplicate_key = request(Some("\"0\""));
        duplicate_key
            .headers_mut()
            .append("idempotency-key", HeaderValue::from_static("one"));
        duplicate_key
            .headers_mut()
            .append("idempotency-key", HeaderValue::from_static("two"));
        let rejected = respond(&rt, &db, &owner, duplicate_key).await;
        assert_eq!(rejected.0, StatusCode::BAD_REQUEST);
        assert_eq!(db.feature_flag(instance_edit_key()).await.unwrap(), None);
        assert_eq!(db.read_outbox(page()).await.unwrap().items, before);
        assert_eq!(db.list_audit(page()).await.unwrap().items, before_audit);
        for version in [None, Some("*"), Some("W/\"0\""), Some("\"1\"")] {
            let (status, _, body) = respond(&rt, &db, &owner, request(version)).await;
            let error: ApiError = serde_json::from_slice(&body).unwrap();
            if version == Some("\"1\"") {
                assert_eq!(
                    (status, error.code),
                    (StatusCode::CONFLICT, ErrorCode::Conflict)
                );
            } else {
                assert_eq!(
                    (status, error.code),
                    (StatusCode::BAD_REQUEST, ErrorCode::InvalidRequest)
                );
            }
            assert_eq!(db.feature_flag(instance_edit_key()).await.unwrap(), None);
            assert_eq!(db.read_outbox(page()).await.unwrap().items, before);
            assert_eq!(db.list_audit(page()).await.unwrap().items, before_audit);
        }
        let ok = respond(&rt, &db, &owner, request(Some("\"0\""))).await;
        assert_eq!(ok.0, StatusCode::OK);
        let committed = db.feature_flag(instance_edit_key()).await.unwrap().unwrap();
        assert_eq!(committed.version, 1);
        assert!(committed.value);
        let events = db.read_outbox(page()).await.unwrap().items;
        let audit = db.list_audit(page()).await.unwrap().items;
        assert_eq!(events.len(), before.len() + 1);
        assert_eq!(audit.len(), before_audit.len() + 1);
        assert_eq!(audit.last().unwrap().request.id.to_string(), FIXTURE_ID);
        let stale = respond(&rt, &db, &owner, request(Some("\"0\""))).await;
        assert_eq!(stale.0, StatusCode::CONFLICT);
        assert_eq!(
            db.feature_flag(instance_edit_key()).await.unwrap(),
            Some(committed)
        );
        assert_eq!(db.read_outbox(page()).await.unwrap().items, events);
        assert_eq!(db.list_audit(page()).await.unwrap().items, audit);

        let (first, second) = join(
            respond(&rt, &db, &owner, request(Some("\"1\""))),
            respond(&rt, &db, &owner, request(Some("\"1\""))),
        )
        .await;
        let mut statuses = [first.0, second.0];
        statuses.sort_unstable();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
        assert_eq!(
            db.feature_flag(instance_edit_key())
                .await
                .unwrap()
                .unwrap()
                .version,
            2
        );
        assert_eq!(
            db.read_outbox(page()).await.unwrap().items.len(),
            events.len() + 1
        );
        assert_eq!(
            db.list_audit(page()).await.unwrap().items.len(),
            audit.len() + 1
        );
    });
}

#[test]
fn page_dispatch_passes_bounded_window_and_rejects_invalid_queries() {
    simulate(|rt| async move {
        let db = MemDb::new(rt.clone());
        let auth = TestAuth(None);
        for (query, comments, cursor) in [
            ("", vec![1, 2, 3], None),
            ("?limit=1", vec![1], Some("1")),
            ("?cursor=%31&limit=1", vec![2], Some("2")),
            ("?cursor=2&limit=100", vec![3], None),
            ("?cursor=3", vec![], None),
        ] {
            let request = Request::get(format!("/api/v1/fixture/pages{query}"))
                .body(Full::new(Bytes::new()))
                .unwrap();
            let (status, _, body) = respond(&rt, &db, &auth, request).await;
            assert_eq!(status, StatusCode::OK);
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                body["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| row["comment"].as_u64().unwrap())
                    .collect::<Vec<_>>(),
                comments,
            );
            assert_eq!(body["next_cursor"].as_str(), cursor);
        }
        for query in [
            "limit=0",
            "limit=101",
            "limit=1&limit=2",
            "cursor=no-such-key",
        ] {
            let request = Request::get(format!("/api/v1/fixture/pages?{query}"))
                .body(Full::new(Bytes::new()))
                .unwrap();
            let (status, _, body) = respond(&rt, &db, &auth, request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(
                serde_json::from_slice::<ApiError>(&body).unwrap().code,
                ErrorCode::InvalidRequest
            );
        }
    });
}

#[test]
fn edit_headers_and_page_bounds() {
    let mut headers = HeaderMap::new();
    assert_eq!(input::if_match(&headers), Err(ErrorCode::InvalidRequest));
    for invalid in [
        "*",
        "W/\"12\"",
        "\"1\", \"2\"",
        "12",
        "\"00\"",
        "\"18446744073709551616\"",
    ] {
        headers.insert(header::IF_MATCH, HeaderValue::from_static(invalid));
        assert_eq!(input::if_match(&headers), Err(ErrorCode::InvalidRequest));
    }
    headers.insert(
        header::IF_MATCH,
        HeaderValue::from_static("\"18446744073709551615\""),
    );
    assert_eq!(input::if_match(&headers).unwrap().get(), u64::MAX);
    headers.append(header::IF_MATCH, HeaderValue::from_static("\"2\""));
    assert_eq!(input::if_match(&headers), Err(ErrorCode::InvalidRequest));

    assert_eq!(input::idempotency_key(&headers).unwrap(), None);
    headers.insert(
        "idempotency-key",
        HeaderValue::from_static("setup-attempt-1"),
    );
    assert_eq!(
        input::idempotency_key(&headers).unwrap().unwrap().as_str(),
        "setup-attempt-1"
    );
    headers.append(
        "idempotency-key",
        HeaderValue::from_static("setup-attempt-2"),
    );
    assert_eq!(
        input::idempotency_key(&headers),
        Err(ErrorCode::InvalidRequest)
    );

    assert_eq!(input::page_request("", &[]).unwrap().limit().get(), 50);
    let request = input::page_request("cursor=before%3A7%2B9&limit=100", &[]).unwrap();
    assert_eq!(request.cursor(), Some("before:7+9"));
    assert_eq!(request.limit().get(), 100);
    assert_eq!(
        request.finish(vec![0; 101], None).err(),
        Some(ErrorCode::Internal)
    );
    assert_eq!(
        serde_json::to_string(&request.finish(vec![1, 2], Some("next".into())).unwrap()).unwrap(),
        r#"{"items":[1,2],"next_cursor":"next"}"#,
    );
    for invalid in [
        "limit=0",
        "limit=101",
        "limit=-1",
        "limit=1&%6cimit=2",
        "cursor=",
        "cursor=%ff",
        "cursor=%",
        "cursor=%00",
        "cursor=a&cursor=b",
    ] {
        assert!(
            matches!(
                input::page_request(invalid, &[]),
                Err(ErrorCode::InvalidRequest)
            ),
            "{invalid}"
        );
    }
}

#[test]
fn ad_4_parser_fuzz_stays_within_per_input_budgets() {
    let executor = rt_tokio::Executor::new().unwrap();
    let wall = executor.handle();
    let body_cap = ROUTES
        .iter()
        .find(|route| route.spec().path == EDIT_TEMPLATE)
        .unwrap()
        .spec()
        .body_cap;
    simulate(move |rt| async move {
        let owner = TestAuth(Some(OWNER.parse().unwrap()));
        // Valid prefixes drive the parser to the last byte rather than
        // making most random inputs reject before doing any work.
        for size in [16, 64, 256, 1024, 4096] {
            for _ in 0..64 {
                let mut sample = [0; 2];
                rt.fill_bytes(&mut sample).unwrap();
                let percent = ["%41", "%20", "%c3%a9", "%2f"][usize::from(sample[0] % 4)];
                let suffix = ["%", "%xz", "%ff", "a", "+", ""][usize::from(sample[1] % 6)];
                let query = format!("cursor={}{suffix}", percent.repeat(size / percent.len()));
                let path = format!(
                    "/api/v1/repos/{}{suffix}/comments/7",
                    percent.repeat(size / percent.len())
                );
                let form = format!(r#"{{"text":"{}{suffix}"}}"#, "a".repeat(size - 16));
                let bytes = query.len() + path.len() + form.len();
                let budget = AllocationBudget::start();
                let before = wall.monotonic_micros();
                let _ = black_box(input::page_request(&query, &[]));
                let _ = black_box(routes::captures(EDIT_TEMPLATE, &path));
                let (status, _, _) = edit(&rt, &owner, EDIT_PATH, form.clone()).await;
                let elapsed = wall.monotonic_micros() - before;
                let allocated = budget.used();
                if form.len() > body_cap {
                    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
                } else {
                    assert_eq!(status, StatusCode::OK);
                }
                assert!(
                    allocated <= 16 * 1024 + 4 * bytes,
                    "{bytes} input bytes allocated {allocated}"
                );
                assert!(elapsed <= 250_000, "{bytes} input bytes took {elapsed} µs");
            }
        }
    });
}

// Track allocation traffic on the simulator's test thread, not the test
// process. Counting every allocation and full realloc is a conservative
// bound on peak live allocation for one case.
thread_local! {
    static ALLOCATED: Cell<Option<usize>> = const { Cell::new(None) };
}

struct CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn count(size: usize) {
    let _ = ALLOCATED.try_with(|bytes| {
        if let Some(previous) = bytes.get() {
            bytes.set(Some(previous.saturating_add(size)));
        }
    });
}

// SAFETY: the system allocator handles all allocations and their original
// layouts. Tracking only reads and updates an allocation-free TLS counter.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

struct AllocationBudget;

impl AllocationBudget {
    fn start() -> Self {
        ALLOCATED.with(|bytes| assert_eq!(bytes.replace(Some(0)), None));
        Self
    }

    fn used(self) -> usize {
        ALLOCATED.with(|bytes| bytes.get().unwrap())
    }
}

impl Drop for AllocationBudget {
    fn drop(&mut self) {
        ALLOCATED.with(|bytes| bytes.set(None));
    }
}
