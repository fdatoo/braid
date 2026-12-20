//! Exercise the same HTTP listener on live and simulated TCP streams.

use braid_api::http::{
    BucketPolicy, HashedAsset, RateLimits, Server, SessionCookies, Verified, Verifier,
    VerifyRequest, WebApp,
};
use braid_api::setup::{SetupPasswordHashJob, SetupPasswordHasher, rotate_on_startup};
use braid_db::{Db, PasswordHash, Request};
use braid_db_mem::MemDb;
use braid_rt::{Duration, Runtime, oneshot};
use braid_types::{ApiError, ErrorCode, RequestId};
use futures_util::{
    future::{Either, join, select},
    io::{AsyncReadExt, AsyncWriteExt},
};
use rt_sim::{SimRuntime, Simulation, Step};
use rt_tokio::Executor;
use std::{
    collections::BTreeMap,
    fmt,
    future::pending,
    net::SocketAddr,
    num::NonZeroU32,
    pin::pin,
    sync::atomic::{AtomicUsize, Ordering},
    sync::{Arc, Mutex},
};
use tracing::{
    Event, Metadata, Subscriber,
    field::{Field, Visit},
    span::{Attributes, Id, Record},
};

const HEALTH: &str = "GET /healthz HTTP/1.1\r\nHost: braid\r\n";
const PRIVATE_INPUT: &str = "request-header-value-must-not-be-logged";

#[derive(Clone, Default)]
struct RequestLog(Arc<Mutex<Vec<Fields>>>);

#[derive(Debug, Default)]
struct Fields(BTreeMap<&'static str, String>);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0.insert(field.name(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name(), value.to_owned());
    }
}

impl Subscriber for RequestLog {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.target().starts_with("braid_api::http::")
    }

    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields);
    }

    // The fixture records events only, with no span ancestry.
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

impl RequestLog {
    fn assert_rejection(&self, id: RequestId, status: u16, code: ErrorCode) {
        let events = self.0.lock().unwrap();
        let id = id.to_string();
        let correlated: Vec<_> = events
            .iter()
            .filter(|event| event.0.get("request_id") == Some(&id))
            .collect();
        assert_eq!(correlated.len(), 1, "{events:?}");
        let fields = &correlated[0].0;
        assert_eq!(fields["message"], "HTTP request");
        assert_eq!(fields["status"], status.to_string());
        assert_eq!(fields["error"], format!("Some({code:?})"));
    }

    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn assert_pre_request_failure(&self, since: usize, reason: &str) {
        let events = self.0.lock().unwrap();
        assert_eq!(events.len(), since + 1, "{events:?}");
        let fields = &events[since].0;
        assert_eq!(fields["message"], "HTTP transport failure before request");
        assert_eq!(fields["reason"], reason);
        assert!(!fields.contains_key("request_id"), "{fields:?}");
    }

    fn assert_no_raw_diagnostics(&self) {
        let events = self.0.lock().unwrap();
        assert!(
            events
                .iter()
                .all(|event| event.0.values().all(|value| !value.contains(PRIVATE_INPUT)))
        );
    }
}

struct TestVerifier(Arc<Mutex<Vec<RequestId>>>);

impl Verifier for TestVerifier {
    async fn verify(&self, _: &impl Db, request: VerifyRequest<'_>) -> Result<Verified, ErrorCode> {
        assert_eq!(request.peer.ip().to_string(), "127.0.0.1");
        assert_eq!(request.route.path, "/healthz");
        self.0.lock().unwrap().push(request.id);
        match request.headers.get("authorization").map(|v| v.as_bytes()) {
            Some(b"test-stall") => pending().await,
            Some(_) => Err(ErrorCode::Unauthenticated),
            None => Ok(Verified::anonymous()),
        }
    }
}

async fn exchange(rt: &impl Runtime, addr: SocketAddr, wire: &str) -> String {
    let mut stream = rt.connect_tcp(addr).await.unwrap();
    stream.write_all(wire.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

fn response_id(wire: &str) -> RequestId {
    wire.split_once("\r\n\r\n")
        .unwrap()
        .0
        .lines()
        .find_map(|line| line.strip_prefix("x-request-id: "))
        .unwrap()
        .parse()
        .unwrap()
}

fn assert_error(wire: &str, status: u16, code: ErrorCode) -> RequestId {
    assert!(wire.starts_with(&format!("HTTP/1.1 {status} ")), "{wire:?}");
    let body = wire.split_once("\r\n\r\n").unwrap().1;
    let error: ApiError = serde_json::from_str(body).unwrap();
    assert_eq!(error.code, code);
    assert_eq!(error.request_id, response_id(wire));
    assert!(!error.message.is_empty());
    error.request_id
}

fn assert_protocol_error(response: &str, status: u16) {
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        head.starts_with(&format!("HTTP/1.1 {status} ")),
        "{response:?}"
    );
    assert!(!head.contains("x-request-id:"), "{response:?}");
    assert!(body.is_empty(), "{response:?}");
}

#[test]
fn wa_11_embedded_http_reserves_api_and_secures_all_admitted_responses() {
    const INDEX: &str = "<!doctype html><title>Braid</title>";
    const HTML: &str = "text/html; charset=utf-8";
    const JS: &str = "text/javascript; charset=utf-8";
    const JSON: &str = "application/json";
    const FRESH: &str = "no-store";
    const IMMUTABLE: &str = "public, max-age=31536000, immutable";
    const ASSETS: &[HashedAsset] = &[HashedAsset::new("/assets/app-ABC123xy.js", b"export {};")];
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let listener = Server::bind(
            rt.clone(),
            "127.0.0.1:0".parse().unwrap(),
            MemDb::new(rt.clone()),
            braid_api::http::AnonymousOnly,
        )
        .await
        .unwrap()
        .with_web(WebApp::embedded(INDEX.as_bytes(), ASSETS))
        .behind_https_ingress();
        let addr = listener.local_addr().unwrap();
        let client = async {
            for (method, path, status, mime, cache, body) in [
                ("GET", "/", 200, HTML, FRESH, INDEX),
                ("GET", "/index.html?v=1", 200, HTML, FRESH, INDEX),
                ("GET", "/inbox?tab=new", 200, HTML, FRESH, INDEX),
                (
                    "GET",
                    "/assets/app-ABC123xy.js?v=1",
                    200,
                    JS,
                    IMMUTABLE,
                    "export {};",
                ),
                ("HEAD", "/assets/app-ABC123xy.js", 200, JS, IMMUTABLE, ""),
                ("GET", "/healthz", 200, JSON, FRESH, "{\"ok\":true}"),
                ("GET", "/readyz", 503, JSON, FRESH, ""),
                ("HEAD", "/readyz", 404, JSON, FRESH, ""),
                ("GET", "/%72eadyz", 404, JSON, FRESH, ""),
                ("POST", "/inbox", 404, JSON, FRESH, ""),
                ("GET", "/api", 404, JSON, FRESH, ""),
                ("GET", "/api/v1/missing", 404, JSON, FRESH, ""),
                ("GET", "/%61pi/v2/missing", 404, JSON, FRESH, ""),
                ("GET", "/assets/missing.js", 404, JSON, FRESH, ""),
                ("GET", "/-/content/missing", 404, JSON, FRESH, ""),
                ("GET", "/assets/%2e%2e/api", 400, JSON, FRESH, ""),
            ] {
                let wire = exchange(
                    &rt,
                    addr,
                    &format!("{method} {path} HTTP/1.1\r\nHost: braid\r\n\r\n"),
                )
                .await;
                let (head, payload) = wire.split_once("\r\n\r\n").unwrap();
                assert!(
                    head.starts_with(&format!("HTTP/1.1 {status} ")),
                    "{path}: {wire}"
                );
                assert!(
                    head.contains(&format!("\r\ncontent-type: {mime}")),
                    "{head}"
                );
                assert!(
                    head.contains(&format!("\r\ncache-control: {cache}")),
                    "{head}"
                );
                assert_browser_headers(head);
                assert!(
                    head.contains("\r\nstrict-transport-security: max-age=31536000"),
                    "{head}"
                );
                if status == 200 {
                    assert_eq!(payload, body, "{path}");
                } else if method != "HEAD" {
                    assert_error(
                        &wire,
                        status,
                        match status {
                            404 => ErrorCode::NotFound,
                            503 => ErrorCode::Unavailable,
                            _ => ErrorCode::InvalidRequest,
                        },
                    );
                }
                if method == "HEAD" && status == 200 {
                    assert!(head.contains("\r\ncontent-length: 10"), "{head}");
                }
            }
        };
        assert!(matches!(
            select(pin!(client), pin!(listener.serve())).await,
            Either::Left(_)
        ));
    });
}

fn assert_browser_headers(head: &str) {
    let csp = head
        .lines()
        .find_map(|line| line.strip_prefix("content-security-policy: "))
        .expect("response must have CSP");
    let directives: Vec<_> = csp.split(';').map(str::trim).collect();
    assert!(directives.contains(&"script-src 'self'"), "{csp}");
    assert!(directives.contains(&"frame-ancestors 'none'"), "{csp}");
    assert!(!csp.contains("unsafe-eval"), "{csp}");
    assert!(
        head.contains("\r\nx-content-type-options: nosniff"),
        "{head}"
    );
    assert!(head.contains("\r\nreferrer-policy: no-referrer"), "{head}");
}

async fn exercise(rt: impl Runtime, test_timeouts: bool, log: RequestLog) {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let server = Server::bind(
        rt.clone(),
        "127.0.0.1:0".parse().unwrap(),
        MemDb::new(rt.clone()),
        TestVerifier(observed.clone()),
    )
    .await
    .unwrap();
    let addr = server.local_addr().unwrap();
    let client = async {
        let first = exchange(
            &rt,
            addr,
            &format!("{HEALTH}X-Request-ID: ignored\r\nX-Forwarded-For: 198.51.100.2\r\nX-Forwarded-Proto: https\r\nForwarded: proto=https\r\n\r\n"),
        )
        .await;
        assert!(first.starts_with("HTTP/1.1 200 OK\r\n"), "{first:?}");
        assert!(first.ends_with("\r\n\r\n{\"ok\":true}"));
        assert_browser_headers(first.split_once("\r\n\r\n").unwrap().0);
        assert!(!first.contains("\r\nstrict-transport-security:"));
        let second = exchange(&rt, addr, &format!("{HEALTH}\r\n")).await;
        assert_ne!(response_id(&first), response_id(&second));
        assert_eq!(
            *observed.lock().unwrap(),
            [response_id(&first), response_id(&second)]
        );

        let rejected = exchange(
            &rt,
            addr,
            &format!("{HEALTH}Authorization: invalid\r\n\r\n"),
        )
        .await;
        assert_error(&rejected, 401, ErrorCode::Unauthenticated);
        assert!(rejected.contains("\r\nwww-authenticate: Bearer\r\n"));
        for path in ["/api/v1/missing", "/healthz/", "/unversioned"] {
            let missing = exchange(
                &rt,
                addr,
                &format!("GET {path} HTTP/1.1\r\nHost: braid\r\n\r\n"),
            )
            .await;
            assert_error(&missing, 404, ErrorCode::NotFound);
            assert!(!missing.contains("www-authenticate"));
        }

        // An oversized declared length is rejected without waiting for bytes.
        let oversized = exchange(&rt, addr, &format!("{HEALTH}Content-Length: 1\r\n\r\n")).await;
        assert_error(&oversized, 413, ErrorCode::PayloadTooLarge);
        let chunked = exchange(
            &rt,
            addr,
            &format!("{HEALTH}Transfer-Encoding: chunked\r\n\r\n1\r\nx\r\n0\r\n\r\n"),
        )
        .await;
        assert_error(&chunked, 413, ErrorCode::PayloadTooLarge);
        let long_target = exchange(
            &rt,
            addr,
            &format!(
                "GET /api/v1/{} HTTP/1.1\r\nHost: braid\r\n\r\n",
                "x".repeat(4096)
            ),
        )
        .await;
        assert_error(&long_target, 400, ErrorCode::InvalidRequest);
        // Repeated fields count individually. The accepted head has 64
        // fields, including Host; the typed failure has exactly 65.
        let max_count = exchange(
            &rt,
            addr,
            &format!("{HEALTH}{}\r\n", "X-Filler: ok\r\n".repeat(63)),
        )
        .await;
        assert!(max_count.starts_with("HTTP/1.1 200 "), "{max_count:?}");
        // The decoded byte budget includes names and values. Host + braid
        // occupy 9 bytes and X-Wide adds 6, excluding its value.
        let fill = "x".repeat(12 * 1024 - 15);
        let max_size = exchange(&rt, addr, &format!("{HEALTH}X-Wide: {fill}\r\n\r\n")).await;
        assert!(max_size.starts_with("HTTP/1.1 200 "), "{max_size:?}");

        let verified = observed.lock().unwrap().len();
        let too_many_headers = exchange(
            &rt,
            addr,
            &format!(
                "{HEALTH}{}Authorization: {PRIVATE_INPUT}\r\n\r\n",
                "X-Filler: ok\r\n".repeat(63)
            ),
        )
        .await;
        log.assert_rejection(
            assert_error(&too_many_headers, 431, ErrorCode::HeadersTooLarge),
            431,
            ErrorCode::HeadersTooLarge,
        );
        let oversized_headers =
            exchange(&rt, addr, &format!("{HEALTH}X-Wide: {fill}x\r\n\r\n")).await;
        log.assert_rejection(
            assert_error(&oversized_headers, 431, ErrorCode::HeadersTooLarge),
            431,
            ErrorCode::HeadersTooLarge,
        );
        assert_eq!(
            observed.lock().unwrap().len(),
            verified,
            "rejected heads must not reach credentials"
        );

        let since = log.len();
        let hard_count = exchange(
            &rt,
            addr,
            &format!("{HEALTH}{}\r\n", "X-Filler: ok\r\n".repeat(100)),
        )
        .await;
        assert_protocol_error(&hard_count, 431);
        log.assert_pre_request_failure(since, "parser_limit");
        let since = log.len();
        let malformed = exchange(
            &rt,
            addr,
            &format!("{HEALTH}Bad-Field {PRIVATE_INPUT}\r\n\r\n"),
        )
        .await;
        assert_protocol_error(&malformed, 400);
        log.assert_pre_request_failure(since, "invalid_framing");
        if test_timeouts {
            let since = log.len();
            // The decoded value would fit the API budget, but the raw
            // whitespace exceeds Hyper's protected read buffer.
            let hard_size = exchange(
                &rt,
                addr,
                &format!(
                    "{HEALTH}X-Padded:{}{PRIVATE_INPUT}\r\n\r\n",
                    " ".repeat(16 * 1024)
                ),
            )
            .await;
            assert_protocol_error(&hard_size, 431);
            log.assert_pre_request_failure(since, "parser_limit");

            let since = log.len();
            let mut aborted = rt.connect_tcp(addr).await.unwrap();
            aborted.write_all(HEALTH.as_bytes()).await.unwrap();
            aborted.close().await.unwrap();
            let mut wire = String::new();
            aborted.read_to_string(&mut wire).await.unwrap();
            assert!(wire.is_empty(), "{wire:?}");
            log.assert_pre_request_failure(since, "connection_closed");

            let before = rt.monotonic_micros();
            let stalled = format!("{HEALTH}Authorization: test-stall\r\n\r\n");
            let (deadline, ()) = join(exchange(&rt, addr, &stalled), async {
                let fast = exchange(&rt, addr, &format!("{HEALTH}\r\n")).await;
                assert!(fast.starts_with("HTTP/1.1 200 OK\r\n"));
                assert_eq!(rt.monotonic_micros(), before);
            })
            .await;
            assert_error(&deadline, 408, ErrorCode::DeadlineExceeded);
            assert_eq!(rt.monotonic_micros() - before, 1_000_000);

            let before = rt.monotonic_micros();
            let incomplete_body = exchange(
                &rt,
                addr,
                &format!("{HEALTH}Transfer-Encoding: chunked\r\n\r\n"),
            )
            .await;
            assert_error(&incomplete_body, 408, ErrorCode::DeadlineExceeded);
            assert_eq!(rt.monotonic_micros() - before, 1_000_000);

            let before = rt.monotonic_micros();
            let since = log.len();
            let incomplete = exchange(&rt, addr, HEALTH).await;
            assert!(incomplete.is_empty(), "{incomplete:?}");
            assert_eq!(rt.monotonic_micros() - before, 5_000_000);
            log.assert_pre_request_failure(since, "head_deadline");

            // A connection that timed out must not terminate the accept loop.
            let recovered = exchange(&rt, addr, &format!("{HEALTH}\r\n")).await;
            assert!(recovered.starts_with("HTTP/1.1 200 OK\r\n"));
        }
        log.assert_no_raw_diagnostics();
    };
    match select(pin!(server.serve()), pin!(client)).await {
        Either::Left((err, _)) => panic!("HTTP listener exited: {err:?}"),
        Either::Right(((), _)) => {}
    };
}

#[test]
fn live_tcp_api_contract() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let log = RequestLog::default();
    tracing::subscriber::with_default(log.clone(), || {
        executor.block_on(async {
            rt.timeout(Duration::from_secs(10), exercise(rt.clone(), false, log))
                .await
                .unwrap();
        });
    });
}

#[test]
fn ad_4_simulated_http_caps_and_deadlines() {
    let seed = std::env::var("BRAID_SEED").map_or(29, |seed| seed.parse().unwrap());
    let mut sim = Simulation::new(seed);
    let rt = sim.runtime();
    let log = RequestLog::default();
    rt.spawn_detached(exercise(rt.clone(), true, log.clone()));
    tracing::subscriber::with_default(log, || {
        for _ in 0..500 {
            match sim.step() {
                Step::Complete => return,
                Step::Stalled => panic!("{}", sim.trace()),
                _ => {}
            }
        }
        panic!("HTTP workload did not complete:\n{}", sim.trace());
    });
}

struct ScriptedSetupHash {
    rt: SimRuntime,
    submissions: Arc<AtomicUsize>,
}

impl SetupPasswordHasher for ScriptedSetupHash {
    async fn hash(&self, job: SetupPasswordHashJob) -> std::io::Result<PasswordHash> {
        self.submissions.fetch_add(1, Ordering::Relaxed);
        self.rt.sleep(Duration::from_millis(50)).await;
        drop(job);
        Ok(PasswordHash::from_phc("fixture".into()))
    }
}

#[test]
fn ad_10_simulated_http_setup_rate_claim_and_lockout() {
    let seed = std::env::var("BRAID_SEED").map_or(29, |seed| seed.parse().unwrap());
    let mut sim = Simulation::new(seed);
    let rt = sim.runtime();
    rt.clone().spawn_detached(async move {
        let db = MemDb::new(rt.clone());
        let instructions = rotate_on_startup(
            &db,
            Request {
                id: "0194504a-0000-7000-8000-000000000001".parse().unwrap(),
            },
            "http://localhost".parse().unwrap(),
            &rt,
        )
        .await
        .unwrap()
        .unwrap();
        let bind = "127.0.0.1:0".parse().unwrap();
        let cookies = SessionCookies::localhost_http(bind).unwrap();
        let submissions = Arc::new(AtomicUsize::new(0));
        let server = Server::bind(rt.clone(), bind, db, cookies)
            .await
            .unwrap()
            .with_first_run_setup(ScriptedSetupHash {
                rt: rt.clone(),
                submissions: Arc::clone(&submissions),
            });
        let addr = server.local_addr().unwrap();
        let (stop, shutdown) = oneshot::channel();
        let client = async {
            let send = |route, body: &str, forwarded| format!(
                "POST /api/v1/setup/{route} HTTP/1.1\r\nHost: localhost\r\nX-Forwarded-For: 192.0.2.{forwarded}\r\nCookie: braid_session_dev=stale\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let token = instructions.token();
            let wrong = format!(r#"{{"token":"brd_setup_{}"}}"#, "0".repeat(64));
            let validate = serde_json::json!({ "token": token }).to_string();
            let invalid = serde_json::json!({
                "token": token, "username": ["admin"], "password": "fixture password",
            }).to_string();
            for (route, body, status, code) in [
                ("validate", wrong.as_str(), 403, ErrorCode::Forbidden),
                ("claim", invalid.as_str(), 400, ErrorCode::InvalidRequest),
                ("validate", "{}", 400, ErrorCode::InvalidRequest),
            ] {
                let response = exchange(&rt, addr, &send(route, body, 1)).await;
                assert_error(&response, status, code);
            }
            let checked = exchange(&rt, addr, &send("validate", &validate, 2)).await;
            assert!(checked.starts_with("HTTP/1.1 200 ") && !checked.contains("set-cookie:"));
            let limited = exchange(&rt, addr, &send("validate", &validate, 3)).await;
            assert_error(&limited, 429, ErrorCode::RateLimited);
            assert!(limited.contains("\r\nretry-after: 8\r\n"));
            assert_eq!(submissions.load(Ordering::Relaxed), 0);

            rt.sleep(Duration::from_secs(15)).await;
            let body = serde_json::json!({
                "token": token, "username": "admin", "password": "fixture password",
            }).to_string();
            let one = send("claim", &body, 4);
            let two = send("claim", &body, 5);
            let (one, two) = join(exchange(&rt, addr, &one), exchange(&rt, addr, &two)).await;
            let successful = |wire: &str| wire.starts_with("HTTP/1.1 200 ");
            assert!(successful(&one) ^ successful(&two));
            let (welcome, rejected) = if successful(&one) { (one, two) } else { (two, one) };
            assert!(welcome.contains("\r\nset-cookie: braid_session_dev="));
            assert!(welcome.contains("\r\nx-csrf-token: "));
            assert_eq!(rejected.lines().next(), Some("HTTP/1.1 503 Service Unavailable"));
            assert_error(&rejected, 503, ErrorCode::Unavailable);
            assert!(!rejected.contains("set-cookie:") && !rejected.contains("x-csrf-token:"));
            assert_eq!(submissions.load(Ordering::Relaxed), 1);

            // The peer has no setup budget left. The gate also precedes
            // content type, cookie handling and the transport's body receive.
            let hidden = |route| format!("POST /api/v1/setup/{route} HTTP/1.1\r\nHost: not-local\r\nContent-Length: 99999\r\nExpect: 100-continue\r\n\r\n");
            let unregistered = exchange(&rt, addr, &hidden("missing")).await;
            let scrub_id = |wire: &str| wire.replace(&response_id(wire).to_string(), "request-id");
            for route in ["claim", "validate"] {
                let closed = exchange(&rt, addr, &hidden(route)).await;
                assert_eq!(scrub_id(&unregistered), scrub_id(&closed));
                assert_error(&closed, 404, ErrorCode::NotFound);
            }
            stop.send(()).unwrap();
        };
        let ((db, drain), ()) = join(
            server.serve_until(async { shutdown.await.unwrap() }, Duration::from_secs(1)),
            client,
        )
        .await;
        drain.unwrap();
        assert!(db.is_claimed().await.unwrap());
    });
    for _ in 0..1000 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => panic!("setup HTTP workload stalled:\n{}", sim.trace()),
            _ => {}
        }
    }
    panic!("setup HTTP workload did not complete:\n{}", sim.trace());
}

async fn exercise_rate_limit(rt: impl Runtime, virtual_time: bool, log: RequestLog) {
    let server = Server::bind_with_rate_limits(
        rt.clone(),
        "127.0.0.1:0".parse().unwrap(),
        MemDb::new(rt.clone()),
        TestVerifier(Arc::default()),
        RateLimits {
            health: BucketPolicy::new(
                NonZeroU32::MIN,
                NonZeroU32::new(if virtual_time { 60 } else { 1 }).unwrap(),
            ),
            ..RateLimits::default()
        },
    )
    .await
    .unwrap();
    let addr = server.local_addr().unwrap();
    let client = async {
        let first = exchange(&rt, addr, &format!("{HEALTH}\r\n")).await;
        assert!(first.starts_with("HTTP/1.1 200 "), "{first:?}");
        let limited = exchange(
            &rt,
            addr,
            &format!(
                "{HEALTH}Forwarded: for=198.51.100.2\r\n\
                      X-Forwarded-For: 198.51.100.3\r\n\r\n"
            ),
        )
        .await;
        let id = assert_error(&limited, 429, ErrorCode::RateLimited);
        assert_ne!(id, response_id(&first));
        log.assert_rejection(id, 429, ErrorCode::RateLimited);
        let retry_after: u64 = limited
            .split_once("\r\n\r\n")
            .unwrap()
            .0
            .lines()
            .find_map(|line| line.strip_prefix("retry-after: "))
            .unwrap()
            .parse()
            .unwrap();
        if virtual_time {
            assert_eq!(retry_after, 1);
            rt.sleep(Duration::from_micros(999_999)).await;
            let early = exchange(&rt, addr, &format!("{HEALTH}\r\n")).await;
            assert_error(&early, 429, ErrorCode::RateLimited);
            rt.sleep(Duration::from_micros(1)).await;
            // Two connections contend for the single refilled token.
            let wire = format!("{HEALTH}\r\n");
            let (one, two) = join(exchange(&rt, addr, &wire), exchange(&rt, addr, &wire)).await;
            let (accepted, denied) = if one.starts_with("HTTP/1.1 200 ") {
                (one, two)
            } else {
                (two, one)
            };
            assert!(accepted.starts_with("HTTP/1.1 200 "), "{accepted:?}");
            assert_error(&denied, 429, ErrorCode::RateLimited);
        } else {
            assert!((1..=60).contains(&retry_after), "{limited:?}");
        }
    };
    match select(pin!(server.serve()), pin!(client)).await {
        Either::Left((result, _)) => panic!("HTTP listener exited: {result:?}"),
        Either::Right(((), _)) => {}
    };
}

#[test]
fn op_1_live_http_rate_limit() {
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    let log = RequestLog::default();
    tracing::subscriber::with_default(log.clone(), || {
        executor.block_on(async {
            rt.timeout(
                Duration::from_secs(10),
                exercise_rate_limit(rt.clone(), false, log),
            )
            .await
            .unwrap();
        });
    });
}

#[test]
fn op_1_simulated_http_rate_limit() {
    let seed = std::env::var("BRAID_SEED").map_or(29, |seed| seed.parse().unwrap());
    let mut sim = Simulation::new(seed);
    let rt = sim.runtime();
    let log = RequestLog::default();
    rt.spawn_detached(exercise_rate_limit(rt.clone(), true, log.clone()));
    // A workload without a subscriber can register a callsite with no
    // interest while a parallel workload is still recording events.
    tracing::subscriber::with_default(log, || {
        for _ in 0..500 {
            match sim.step() {
                Step::Complete => return,
                Step::Stalled => panic!("{}", sim.trace()),
                _ => {}
            }
        }
        panic!(
            "HTTP rate limit workload did not complete:\n{}",
            sim.trace()
        );
    });
}

#[cfg(debug_assertions)]
#[test]
fn wa_11_vite_proxy_is_bounded_and_does_not_share_headers() {
    use braid_rt::{Clock, TcpListener};
    use futures_util::io::{AsyncBufReadExt, BufReader};

    let mut sim = Simulation::new(37);
    let rt = sim.runtime();
    rt.clone().spawn_detached(async move {
        let wildcard = Server::bind(
            rt.clone(),
            "0.0.0.0:0".parse().unwrap(),
            MemDb::new(rt.clone()),
            braid_api::http::AnonymousOnly,
        )
        .await
        .unwrap()
        .with_web(WebApp::vite());
        assert_eq!(
            wildcard.serve().await.unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        let mut vite = rt.listen_tcp("127.0.0.1:5173".parse().unwrap()).await.unwrap();
        let server = Server::bind(
            rt.clone(),
            "127.0.0.1:0".parse().unwrap(),
            MemDb::new(rt.clone()),
            braid_api::http::AnonymousOnly,
        )
        .await
        .unwrap()
        .with_web(WebApp::vite());
        let addr = server.local_addr().unwrap();
        let upstream = async {
            let (mut stream, _) = vite.accept().await.unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert_eq!(line, "GET /src/app.tsx?v=1 HTTP/1.1\r\n");
            let mut headers = String::new();
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" { break; }
                headers.push_str(&line);
            }
            assert!(headers.contains("host: 127.0.0.1:5173\r\n"), "{headers}");
            assert!(headers.contains("accept: text/javascript\r\n"), "{headers}");
            assert!(!headers.contains("private"), "{headers}");
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/javascript\r\nContent-Length: 10\r\nSet-Cookie: secret=ignored\r\nCache-Control: public\r\nContent-Security-Policy: ignored\r\nConnection: close\r\n\r\nexport {};").await.unwrap();
            stream.close().await.unwrap();
            let (mut stalled, _) = vite.accept().await.unwrap();
            // The upstream publishes no response. It must see EOF when the
            // deadline fires, rather than leaving a detached client running.
            let mut request = String::new();
            stalled.read_to_string(&mut request).await.unwrap();
            assert!(request.starts_with("GET /stalled HTTP/1.1\r\n"));
        };
        let client = async {
            let api = exchange(&rt, addr, "GET /api/v1/missing HTTP/1.1\r\nHost: braid\r\n\r\n").await;
            assert_error(&api, 404, ErrorCode::NotFound);
            let external = exchange(&rt, addr, "GET / HTTP/1.1\r\nHost: example.test\r\n\r\n").await;
            assert_error(&external, 403, ErrorCode::Forbidden);
            let module = exchange(&rt, addr, "GET /src/app.tsx?v=1 HTTP/1.1\r\nHost: localhost\r\nAccept: text/javascript\r\nCookie: private\r\nAuthorization: Bearer private\r\n\r\n").await;
            assert!(module.starts_with("HTTP/1.1 200 OK\r\n"), "{module}");
            assert!(module.ends_with("\r\n\r\nexport {};"), "{module}");
            assert!(module.contains("\r\ncache-control: no-store"), "{module}");
            assert!(!module.contains("ignored"), "{module}");
            assert_browser_headers(module.split_once("\r\n\r\n").unwrap().0);
            let before = rt.monotonic_micros();
            let stalled = exchange(&rt, addr, "GET /stalled HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await;
            assert_error(&stalled, 503, ErrorCode::Unavailable);
            assert_browser_headers(stalled.split_once("\r\n\r\n").unwrap().0);
            assert_eq!(rt.monotonic_micros() - before, 3_000_000);
        };
        assert!(matches!(
            select(pin!(join(client, upstream)), pin!(server.serve())).await,
            Either::Left(_)
        ));
    });
    for _ in 0..500 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => break,
            _ => {}
        }
    }
    panic!("Vite proxy workload did not complete:\n{}", sim.trace());
}
