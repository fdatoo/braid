//! Browser event protocol over production and simulated HTTP/1.

use braid_api::{
    CsrfProof,
    http::{Server, Verified, Verifier, VerifyRequest},
};
use braid_authz::Principal;
use braid_db::{
    Db, LoginKey, Mutation, NewUser, NewWebSession, PageLimit, PasswordHash, Request,
    SetupTokenHash, SubscriberId, WebSessionHash,
};
use braid_db_mem::MemDb;
use braid_rt::{Duration, Runtime};
use braid_types::{Actor, ApiError, ErrorCode, RequestId, UserId};
use futures_util::{
    future::{Either, select},
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
};
use rt_sim::{Simulation, Step};
use rt_tokio::Executor;
use serde_json::{Value, json};
use std::{net::SocketAddr, num::NonZeroU64, pin::pin};

const EVENTS: &str = "/api/v1/events";
const OWNER: &str = "0194504a-0000-7000-8000-000000000001";
const OTHER: &str = "0194504a-0000-7000-8000-000000000002";
const SESSION: &str = "0194504a-0000-7000-8000-000000000003";
const OTHER_SESSION: &str = "0194504a-0000-7000-8000-000000000004";

struct FixtureVerifier;

impl Verifier for FixtureVerifier {
    async fn verify(
        &self,
        db: &impl Db,
        request: VerifyRequest<'_>,
    ) -> Result<Verified, ErrorCode> {
        let (principal, web_session) = match request
            .headers
            .get("cookie")
            .map(|header| header.as_bytes())
        {
            Some(b"fixture=owner") => {
                let id = SESSION.parse().unwrap();
                let actor = db
                    .lookup_web_session(id, &hash())
                    .await
                    .unwrap()
                    .ok_or(ErrorCode::Unauthenticated)?;
                (
                    Some(Principal {
                        user: actor.id,
                        instance_admin: true,
                    }),
                    Some(id),
                )
            }
            Some(b"fixture=other") => (
                Some(Principal {
                    user: OTHER.parse().unwrap(),
                    instance_admin: true,
                }),
                Some(OTHER_SESSION.parse().unwrap()),
            ),
            Some(b"fixture=actor-only") => (
                Some(Principal {
                    user: OWNER.parse().unwrap(),
                    instance_admin: true,
                }),
                None,
            ),
            None => (None, None),
            _ => return Err(ErrorCode::Unauthenticated),
        };
        Ok(Verified {
            web_session,
            web_session_account: None,
            session_headers: None,
            actor: principal.map_or(Actor::Anonymous, |p| Actor::User { user: p.user }),
            principal,
            csrf: if request
                .headers
                .get("x-test-csrf")
                .is_some_and(|v| v == "valid")
            {
                CsrfProof::Verified
            } else {
                CsrfProof::MissingOrInvalid
            },
        })
    }
}

fn hash() -> WebSessionHash {
    WebSessionHash::from_bytes([1; 32])
}

#[test]
fn wa_5_live_events_over_production_http() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        rt.timeout(Duration::from_secs(5), exercise(rt.clone(), false))
            .await
            .unwrap();
    });
}

#[test]
fn dst_live_events_over_simulated_http() {
    let seed = std::env::var("BRAID_SEED").map_or(42, |seed| seed.parse().unwrap());
    let mut sim = Simulation::new(seed);
    sim.runtime().spawn_detached(exercise(sim.runtime(), true));
    for _ in 0..2000 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => panic!("HTTP SSE stalled for seed {seed}:\n{}", sim.trace()),
            _ => {}
        }
    }
    panic!(
        "HTTP SSE exceeded the step limit for seed {seed}:\n{}",
        sim.trace()
    );
}

async fn exercise(rt: impl Runtime, idle: bool) {
    let db = MemDb::new(rt.clone());
    let owner: UserId = OWNER.parse().unwrap();
    let request = Request {
        id: OWNER.parse::<RequestId>().unwrap(),
    };
    let mutation = Mutation {
        request,
        actor: Actor::User { user: owner },
    };
    let token = || SetupTokenHash::from_bytes([2; 32]);
    db.rotate_setup_token(
        request,
        braid_db::IssuedCredential {
            hash: token(),
            display_hint: [2; 4],
        },
    )
    .await
    .unwrap();
    let committed = db
        .create_first_admin(
            request,
            token(),
            NewUser {
                id: owner,
                username: LoginKey::new("owner").unwrap(),
                email: None,
                password: PasswordHash::from_phc("test".into()),
            },
            NewWebSession {
                client: braid_db::WebSessionClient::new("Browser", "127.0.0.1".parse().unwrap()),
                id: SESSION.parse().unwrap(),
                hash: hash(),
                display_hint: [1; 4],
            },
        )
        .await
        .unwrap();
    let baseline = committed.seq.get();
    let server = Server::bind(
        rt.clone(),
        "127.0.0.1:0".parse().unwrap(),
        db.clone(),
        FixtureVerifier,
    )
    .await
    .unwrap();
    let addr = server.local_addr().unwrap();
    let client = async {
        for cookie in ["", "Cookie: fixture=actor-only\r\n"] {
            assert_error(
                &exchange(&rt, addr, &get(cookie, "")).await,
                401,
                ErrorCode::Unauthenticated,
            );
        }
        for raw in [
            "+1",
            "-1",
            "02",
            "9223372036854775808",
            "40",
            "1\r\nLast-Event-ID: 2",
        ] {
            let response = exchange(
                &rt,
                addr,
                &get(
                    "Cookie: fixture=owner\r\n",
                    &format!("Last-Event-ID: {raw}\r\n"),
                ),
            )
            .await;
            assert_error(&response, 400, ErrorCode::InvalidRequest);
        }
        let mut sse = open(&rt, addr, "").await;
        let (id, first) = stream_id(&mut sse).await;
        assert_eq!(first, baseline.to_string());
        let body = r#"{"topics":["account"]}"#;
        assert_error(
            &exchange(&rt, addr, &post(&id, "owner", false, body)).await,
            403,
            ErrorCode::Forbidden,
        );
        let foreign = exchange(&rt, addr, &post(&id, "other", true, body)).await;
        assert_error(&foreign, 404, ErrorCode::NotFound);
        let missing = exchange(&rt, addr, &post(SESSION, "other", true, body)).await;
        assert_error(&missing, 404, ErrorCode::NotFound);
        for malformed in [
            r#"{"topics":["repo"]}"#,
            r#"{"topics":["account","account"]}"#,
            r#"{"topics":["account"],"user":"someone"}"#,
            r#"{"topics":"account"}"#,
        ] {
            assert_error(
                &exchange(&rt, addr, &post(&id, "owner", true, malformed)).await,
                400,
                ErrorCode::InvalidRequest,
            );
        }
        if idle {
            let subscribed = exchange(&rt, addr, &post(&id, "owner", true, body)).await;
            assert!(subscribed.starts_with("HTTP/1.1 200 "));
            let empty = r#"{"topics":[]}"#;
            let paused = exchange(&rt, addr, &post(&id, "owner", true, empty)).await;
            assert!(paused.starts_with("HTTP/1.1 200 "));
            assert!(paused.ends_with(empty));
        }
        let change_seq = db
            .set_password(
                mutation.clone(),
                owner,
                1,
                PasswordHash::from_phc("updated".into()),
            )
            .await
            .unwrap()
            .seq;
        let changed = change_seq.get();
        if idle {
            let started = rt.monotonic_micros();
            assert_eq!(chunk(&mut sse).await.as_deref(), Some(": heartbeat\n\n"));
            assert_eq!(rt.monotonic_micros() - started, 15_000_000);
        }
        let replaced = exchange(&rt, addr, &post(&id, "owner", true, body)).await;
        assert!(replaced.starts_with("HTTP/1.1 200 "), "{replaced:?}");
        assert!(replaced.ends_with(body));
        let event = chunk(&mut sse).await.unwrap();
        assert!(
            event.starts_with(&format!("id: {changed}\nevent: change\n")),
            "{event:?}"
        );
        let data: Value = serde_json::from_str(
            event
                .lines()
                .find_map(|line| line.strip_prefix("data: "))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            data,
            json!({"resource_key": format!("account:{owner}"), "kind": "account_changed", "sequence": changed.to_string()})
        );

        drop(sse);
        let mut resumed = open(&rt, addr, &format!("Last-Event-ID: {baseline}\r\n")).await;
        let (new_id, _) = stream_id(&mut resumed).await;
        assert_ne!(new_id, id);
        let replaced = exchange(&rt, addr, &post(&new_id, "owner", true, body)).await;
        assert!(replaced.starts_with("HTTP/1.1 200 "));
        assert_eq!(chunk(&mut resumed).await.unwrap(), event);

        let internal = SubscriberId::new("fixture").unwrap();
        db.advance_subscriber_cursor(&internal, None, change_seq)
            .await
            .unwrap();
        db.prune_outbox(&[internal], NonZeroU64::MIN, PageLimit::new(10).unwrap())
            .await
            .unwrap();
        let mut expired = open(&rt, addr, "Last-Event-ID: 0\r\n").await;
        let (expired_id, _) = stream_id(&mut expired).await;
        let subscribed = exchange(&rt, addr, &post(&expired_id, "owner", true, body)).await;
        assert!(subscribed.starts_with("HTTP/1.1 200 "));
        assert_eq!(
            chunk(&mut expired).await.unwrap(),
            format!("id: {changed}\nevent: refetch\ndata: {{\"reason\":\"cursor_expired\"}}\n\n"),
        );
        drop(expired);
        if idle {
            // Allow the disconnect to reach the server before looking up its
            // registration again.
            rt.sleep(Duration::from_secs(61)).await;
            assert_error(
                &exchange(&rt, addr, &post(&expired_id, "owner", true, body)).await,
                404,
                ErrorCode::NotFound,
            );
            // Resumed stayed subscribed, so it emitted scheduled heartbeats.
            for _ in 0..4 {
                assert_eq!(
                    chunk(&mut resumed).await.as_deref(),
                    Some(": heartbeat\n\n")
                );
            }
        }
        let current = SESSION.parse().unwrap();
        db.revoke_web_session(mutation, current, current)
            .await
            .unwrap();
        assert!(
            chunk(&mut resumed).await.is_none(),
            "a revoked stream must close, not send the revocation row"
        );
    };
    match select(pin!(server.serve()), pin!(client)).await {
        Either::Left((result, _)) => panic!("listener exited: {result:?}"),
        Either::Right(((), _)) => {}
    }
}

fn get(cookie: &str, cursor: &str) -> String {
    format!("GET {EVENTS} HTTP/1.1\r\nHost: braid\r\n{cookie}{cursor}\r\n")
}

fn post(id: &str, user: &str, csrf: bool, body: &str) -> String {
    let csrf = if csrf { "X-Test-CSRF: valid\r\n" } else { "" };
    format!(
        "POST {EVENTS}/{id}/topics HTTP/1.1\r\nHost: braid\r\nCookie: fixture={user}\r\n{csrf}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

async fn exchange(rt: &impl Runtime, addr: SocketAddr, wire: &str) -> String {
    let mut socket = rt.connect_tcp(addr).await.unwrap();
    socket.write_all(wire.as_bytes()).await.unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).await.unwrap();
    response
}

async fn open<R: Runtime>(rt: &R, addr: SocketAddr, cursor: &str) -> BufReader<R::TcpStream> {
    let mut socket = rt.connect_tcp(addr).await.unwrap();
    socket
        .write_all(get("Cookie: fixture=owner\r\n", cursor).as_bytes())
        .await
        .unwrap();
    let mut sse = BufReader::new(socket);
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        let start = headers.len();
        assert_ne!(sse.read_line(&mut headers).await.unwrap(), 0);
        if &headers[start..] == "\r\n" {
            break;
        }
    }
    assert!(headers.starts_with("HTTP/1.1 200 "), "{headers:?}");
    for expected in [
        "content-type: text/event-stream",
        "transfer-encoding: chunked",
        "cache-control: no-store",
        "x-accel-buffering: no",
    ] {
        assert!(headers.lines().any(|line| line == expected), "{headers:?}");
    }
    sse
}

async fn chunk(sse: &mut BufReader<impl AsyncRead + Unpin>) -> Option<String> {
    let mut line = String::new();
    if sse.read_line(&mut line).await.unwrap() == 0 {
        return None;
    }
    let size = usize::from_str_radix(line.trim_end(), 16).unwrap();
    if size == 0 {
        return None;
    }
    let mut bytes = vec![0; size + 2];
    sse.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes[size..], b"\r\n");
    bytes.truncate(size);
    Some(String::from_utf8(bytes).unwrap())
}

async fn stream_id(sse: &mut BufReader<impl AsyncRead + Unpin>) -> (String, String) {
    let frame = chunk(sse).await.unwrap();
    let mut lines = frame.lines();
    let baseline = lines.next().unwrap().strip_prefix("id: ").unwrap();
    assert_eq!(lines.next(), Some("event: stream"));
    let data: Value =
        serde_json::from_str(lines.next().unwrap().strip_prefix("data: ").unwrap()).unwrap();
    (
        data["stream_id"].as_str().unwrap().to_owned(),
        baseline.to_owned(),
    )
}

fn assert_error(response: &str, status: u16, code: ErrorCode) {
    assert!(
        response.starts_with(&format!("HTTP/1.1 {status} ")),
        "{response:?}"
    );
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    assert_eq!(serde_json::from_str::<ApiError>(body).unwrap().code, code);
}
