use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

const LIST: &str = "/api/v1/account/sessions";
const OTHERS: &str = "/api/v1/account/sessions/revoke-others";
const SIGN_OUT: &str = "/api/v1/auth/sign-out";
const CSRF: &str = "/api/v1/auth/csrf";

#[derive(Clone)]
struct TestWall(Arc<AtomicI64>);

impl Clock for TestWall {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_micros(self.0.load(Ordering::Relaxed))
    }

    fn monotonic_micros(&self) -> u64 {
        0
    }
}

impl TestWall {
    fn set(&self, time: Timestamp) {
        self.0.store(time.as_unix_micros(), Ordering::Relaxed);
    }
}

struct Browser {
    id: WebSessionId,
    issued: HeaderMap,
}

async fn browser(
    db: &MemDb,
    rt: &impl Runtime,
    clock: &TestWall,
    user: UserId,
    login: LoginKey,
    tag: u8,
    device: &str,
) -> Browser {
    let prepared = prepare(SessionCookies::default(), user, rt, device);
    let proof = pending_login_for(db, rt, user, login, tag).await;
    let SignInOutcome::Granted(grant) = grant_again(db, proof, &prepared).await else {
        panic!("browser grant was denied");
    };
    Browser {
        id: grant.id,
        issued: issue(prepared, &grant, clock.now()),
    }
}

struct Reply {
    status: u16,
    headers: HeaderMap,
    json: serde_json::Value,
}

impl Reply {
    fn error(&self, status: u16, code: ErrorCode) {
        assert_eq!(self.status, status, "{:?}", self.json);
        let error: ApiError = serde_json::from_value(self.json.clone()).unwrap();
        assert_eq!(error.code, code);
        assert_eq!(self.headers["x-request-id"], error.request_id.to_string());
        for name in ["location", "set-cookie", "x-csrf-token"] {
            assert!(!self.headers.contains_key(name), "unexpected {name}");
        }
    }

    fn success(&self) -> &serde_json::Value {
        assert_eq!(self.status, 200, "{:?}", self.json);
        &self.json
    }
}

async fn send(
    rt: &impl Runtime,
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    token: Option<&str>,
) -> Reply {
    let cookie = cookie.map_or(String::new(), |value| format!("Cookie: {value}\r\n"));
    let token = token.map_or(String::new(), |value| format!("X-CSRF-Token: {value}\r\n"));
    let response = exchange(
        rt,
        addr,
        &format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n{cookie}{token}\r\n"),
    )
    .await;
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut headers = HeaderMap::new();
    for line in lines {
        let (name, value) = line.split_once(": ").unwrap();
        headers.append(
            name.parse::<header::HeaderName>().unwrap(),
            value.parse().unwrap(),
        );
    }
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    Reply {
        status,
        headers,
        json: serde_json::from_str(body).unwrap(),
    }
}

fn page<T>() -> PageRequest<T> {
    PageRequest {
        after: None,
        limit: PageLimit::new(50).unwrap(),
    }
}

async fn browser_routes(rt: &impl Runtime) {
    let wall = TestWall(Arc::new(AtomicI64::new(rt.now().as_unix_micros())));
    let db = MemDb::new(wall.clone());
    let cookies = SessionCookies::default();
    let (admin, current, prepared) = claim(&db, rt, cookies).await;
    let expires_at = current.expires_at;
    let current = Browser {
        id: current.id,
        issued: issue(prepared, &current, wall.now()),
    };
    let second = browser(&db, rt, &wall, admin, login(), 10, "Revoked individually").await;
    let third = browser(&db, rt, &wall, admin, login(), 11, "Revoked in bulk").await;
    let other = UserId::from_timestamp(rt.now(), [12; 10]).unwrap();
    let expiry_owner = UserId::from_timestamp(rt.now(), [13; 10]).unwrap();
    for (id, name) in [(other, "other"), (expiry_owner, "expiry")] {
        db.create_user(
            mutation(admin),
            NewUser {
                id,
                username: LoginKey::new(name).unwrap(),
                email: None,
                password: PasswordHash::from_phc("fixture".into()),
            },
        )
        .await
        .unwrap();
    }
    let outsider = browser(
        &db,
        rt,
        &wall,
        other,
        LoginKey::new("other").unwrap(),
        12,
        "Other owner",
    )
    .await;
    let expiry = browser(
        &db,
        rt,
        &wall,
        expiry_owner,
        LoginKey::new("expiry").unwrap(),
        13,
        "Expiry",
    )
    .await;
    let server = Server::bind(rt.clone(), WEB_ADDR.parse().unwrap(), db.clone(), cookies)
        .await
        .unwrap();
    let addr = server.local_addr().unwrap();
    let verify = async {
        let get = async |path: &str, browser: &Browser| {
            send(rt, addr, "GET", path, Some(pair(&browser.issued)), None).await
        };
        let write = async |method: &str, path: &str, browser: &Browser| {
            send(
                rt,
                addr,
                method,
                path,
                Some(pair(&browser.issued)),
                Some(csrf(&browser.issued)),
            )
            .await
        };

        send(rt, addr, "GET", LIST, None, None)
            .await
            .error(401, REJECTED);
        send(
            rt,
            addr,
            "GET",
            CSRF,
            Some("__Host-braid_session=bad"),
            None,
        )
        .await
        .error(401, REJECTED);
        let recovered = get(CSRF, &current).await;
        assert_eq!(
            recovered.success(),
            &serde_json::json!({ "session_id": current.id, "user_id": admin })
        );
        assert_eq!(recovered.headers[CSRF_HEADER], csrf(&current.issued));
        assert!(!recovered.headers.contains_key(header::SET_COOKIE));
        assert_ne!(recovered.headers[CSRF_HEADER], csrf(&second.issued));
        let outsider_csrf = get(CSRF, &outsider).await;
        assert_eq!(
            outsider_csrf.success(),
            &serde_json::json!({ "session_id": outsider.id, "user_id": other })
        );

        let anonymous_cursor = get(&format!("{LIST}?cursor=not-a-selector"), &current).await;
        anonymous_cursor.error(400, ErrorCode::InvalidRequest);
        let mut path = format!("{LIST}?limit=1&user={other}");
        let mut all = Vec::new();
        for i in 0..3 {
            let reply = get(&path, &current).await;
            let body = reply.success();
            let items = body["items"].as_array().unwrap();
            assert_eq!(items.len(), 1);
            let bearer = pair(&current.issued).split_once('.').unwrap().1;
            for secret in [bearer, csrf(&current.issued), csrf(&second.issued)] {
                assert!(!body.to_string().contains(secret));
            }
            assert!(!reply.headers.contains_key(CSRF_HEADER));
            assert!(!reply.headers.contains_key(header::SET_COOKIE));
            all.push(items[0].clone());
            if i < 2 {
                let cursor = body["next_cursor"].as_str().unwrap();
                assert_eq!(items[0]["id"], cursor);
                path = format!("{LIST}?limit=1&cursor={cursor}");
            } else {
                assert!(body["next_cursor"].is_null());
            }
        }
        let mut expected = [current.id, second.id, third.id];
        expected.sort();
        for (row, id) in all.iter().zip(expected) {
            assert_eq!(row["id"], id.to_string());
            assert_eq!(row["current"], id == current.id);
            assert_eq!(row["expires_at"], expires_at.as_unix_micros());
            assert_eq!(row["last_used_at"], row["created_at"]);
            assert_eq!(row["client"]["ip_address"], "127.0.0.1");
            assert_eq!(row.as_object().unwrap().len(), 6);
        }
        assert_eq!(
            all.iter().find(|row| row["current"] == true).unwrap()["client"]["device_description"],
            "Initial browser"
        );

        let missing: WebSessionId = "0194504a-0000-7000-8000-0000000000ff".parse().unwrap();
        for id in [outsider.id, missing] {
            let target = format!("{LIST}/{id}");
            write("DELETE", &target, &current)
                .await
                .error(404, ErrorCode::NotFound);
        }
        let before = (
            db.list_web_sessions(admin, page()).await.unwrap(),
            db.list_audit(page()).await.unwrap(),
            db.read_outbox(page()).await.unwrap(),
        );
        wall.set(Timestamp::from_unix_micros(
            wall.now().as_unix_micros() + 301_000_000,
        ));
        // The verified credential is due for an activity write. Rejected
        // CSRF must leave the session rows as well as audit and outbox intact.
        for (method, path) in [
            ("DELETE", format!("{LIST}/{}", second.id)),
            ("POST", OTHERS.into()),
            ("POST", SIGN_OUT.into()),
        ] {
            for proof in [None, Some(csrf(&outsider.issued))] {
                send(rt, addr, method, &path, Some(pair(&current.issued)), proof)
                    .await
                    .error(403, ErrorCode::Forbidden);
            }
        }
        assert_eq!(db.list_web_sessions(admin, page()).await.unwrap(), before.0);
        assert_eq!(db.list_audit(page()).await.unwrap(), before.1);
        assert_eq!(db.read_outbox(page()).await.unwrap(), before.2);

        let removed = write("DELETE", &format!("{LIST}/{}", second.id), &current).await;
        assert_eq!(removed.success()["revoked"], 1);
        get(LIST, &second).await.error(401, REJECTED);
        write("POST", SIGN_OUT, &second).await.error(401, REJECTED);
        assert_eq!(
            write("POST", OTHERS, &current).await.success()["revoked"],
            1
        );
        get(CSRF, &third).await.error(401, REJECTED);
        assert_eq!(
            get(LIST, &current).await.success()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            get(LIST, &outsider).await.success()["items"][0]["id"],
            outsider.id.to_string()
        );
        db.disable_user(mutation(admin), other).await.unwrap();
        get(LIST, &outsider).await.error(401, REJECTED);
        get(CSRF, &outsider).await.error(401, REJECTED);
        write("POST", SIGN_OUT, &outsider)
            .await
            .error(401, REJECTED);

        db.fail_next_transaction().unwrap();
        write("POST", SIGN_OUT, &current)
            .await
            .error(503, ErrorCode::Unavailable);
        get(LIST, &current).await.success();
        let ended = write("POST", SIGN_OUT, &current).await;
        assert_eq!(ended.success()["revoked"], 1);
        assert_eq!(
            ended.headers[header::SET_COOKIE],
            "__Host-braid_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure"
        );
        assert!(!ended.headers.contains_key(CSRF_HEADER));
        get(LIST, &current).await.error(401, REJECTED);
        get(CSRF, &current).await.error(401, REJECTED);
        get(CSRF, &expiry).await.success();
        wall.set(expires_at);
        get(LIST, &expiry).await.error(401, REJECTED);
        get(CSRF, &expiry).await.error(401, REJECTED);
    };
    assert!(matches!(
        select(pin!(server.serve()), pin!(verify)).await,
        Either::Right(_)
    ));
}

async fn csrf_owner_routes(rt: &impl Runtime) {
    let wall = TestWall(Arc::new(AtomicI64::new(rt.now().as_unix_micros())));
    let db = MemDb::new(wall.clone());
    let cookies = SessionCookies::default();
    let (admin, current, prepared) = claim(&db, rt, cookies).await;
    let current = Browser {
        id: current.id,
        issued: issue(prepared, &current, wall.now()),
    };
    let other = UserId::from_timestamp(rt.now(), [12; 10]).unwrap();
    db.create_user(
        mutation(admin),
        NewUser {
            id: other,
            username: LoginKey::new("other").unwrap(),
            email: None,
            password: PasswordHash::from_phc("fixture".into()),
        },
    )
    .await
    .unwrap();
    let outsider = browser(
        &db,
        rt,
        &wall,
        other,
        LoginKey::new("other").unwrap(),
        12,
        "Other owner",
    )
    .await;
    let server = Server::bind(rt.clone(), WEB_ADDR.parse().unwrap(), db.clone(), cookies)
        .await
        .unwrap();
    let addr = server.local_addr().unwrap();
    let verify = async {
        // Anonymous and forged-cookie requests are typed 401s; send()
        // asserts every reply, success or error, is no-store.
        send(rt, addr, "GET", CSRF, None, None)
            .await
            .error(401, REJECTED);
        send(
            rt,
            addr,
            "GET",
            CSRF,
            Some("__Host-braid_session=bad"),
            None,
        )
        .await
        .error(401, REJECTED);
        let first = send(rt, addr, "GET", CSRF, Some(pair(&current.issued)), None).await;
        assert_eq!(
            first.success(),
            &serde_json::json!({ "session_id": current.id, "user_id": admin })
        );
        let second = send(rt, addr, "GET", CSRF, Some(pair(&outsider.issued)), None).await;
        assert_eq!(
            second.success(),
            &serde_json::json!({ "session_id": outsider.id, "user_id": other })
        );
        assert_ne!(admin, other);
    };
    assert!(matches!(
        select(pin!(server.serve()), pin!(verify)).await,
        Either::Right(_)
    ));
}

#[test]
fn ad_6_expiry_between_cookie_verification_and_revoke_returns_401() {
    struct ExpireAfterVerification(TestWall, Timestamp);

    impl Verifier for ExpireAfterVerification {
        async fn verify(
            &self,
            db: &impl Db,
            request: VerifyRequest<'_>,
        ) -> Result<Verified, ErrorCode> {
            let verified = SessionCookies::default().verify(db, request).await?;
            self.0.set(self.1);
            Ok(verified)
        }
    }

    for seed in crate::simulation_seeds() {
        simulate(seed, |rt| async move {
            let wall = TestWall(Arc::new(AtomicI64::new(rt.now().as_unix_micros())));
            let db = MemDb::new(wall.clone());
            let (admin, current, prepared) = claim(&db, &rt, SessionCookies::default()).await;
            let issued = issue(prepared, &current, wall.now());
            let target = browser(&db, &rt, &wall, admin, login(), 10, "Other browser").await;
            let before = (
                db.list_audit(page()).await.unwrap(),
                db.read_outbox(page()).await.unwrap(),
            );
            let server = Server::bind(
                rt.clone(),
                WEB_ADDR.parse().unwrap(),
                db.clone(),
                ExpireAfterVerification(wall, current.expires_at),
            )
            .await
            .unwrap();
            let addr = server.local_addr().unwrap();
            let path = format!("{LIST}/{}", target.id);
            let revoke = send(
                &rt,
                addr,
                "DELETE",
                &path,
                Some(pair(&issued)),
                Some(csrf(&issued)),
            );
            let Either::Right((reply, _)) = select(pin!(server.serve()), pin!(revoke)).await else {
                panic!("server stopped before revocation");
            };
            reply.error(401, ErrorCode::Unauthenticated);
            assert_eq!(db.list_audit(page()).await.unwrap(), before.0);
            assert_eq!(db.read_outbox(page()).await.unwrap(), before.1);
        });
    }
}

#[test]
fn dst_session_wire_owner_routes_and_ad_6_disabled_cookie() {
    for seed in crate::simulation_seeds() {
        simulate(seed, |rt| async move { browser_routes(&rt).await });
    }
}

#[test]
fn ad_6_live_browser_routes_reject_forged_csrf_and_lost_authority() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor
        .block_on(rt.timeout(Duration::from_secs(10), browser_routes(&rt)))
        .unwrap();
}

#[test]
fn dst_session_csrf_names_the_authorized_owner() {
    for seed in crate::simulation_seeds() {
        simulate(seed, |rt| async move { csrf_owner_routes(&rt).await });
    }
}

#[test]
fn live_session_csrf_names_the_authorized_owner() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor
        .block_on(rt.timeout(Duration::from_secs(10), csrf_owner_routes(&rt)))
        .unwrap();
}
