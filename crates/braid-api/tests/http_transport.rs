//! Exercise the same HTTP listener on live and simulated TCP streams.

use braid_api::{
    CsrfProof,
    http::{BucketPolicy, RateLimits, Server, Verified, Verifier, VerifyRequest},
};
use braid_db_mem::MemDb;
use braid_rt::{Duration, Runtime};
use braid_types::{Actor, ApiError, ErrorCode, RequestId};
use futures_util::{
    future::{Either, join, select},
    io::{AsyncReadExt, AsyncWriteExt},
};
use rt_sim::{Simulation, Step};
use rt_tokio::Executor;
use std::{
    collections::BTreeMap,
    fmt,
    future::pending,
    net::SocketAddr,
    num::NonZeroU32,
    pin::pin,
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
    async fn verify(&self, request: VerifyRequest<'_>) -> Result<Verified, ErrorCode> {
        assert_eq!(request.peer.ip().to_string(), "127.0.0.1");
        assert_eq!(request.route.path, "/healthz");
        self.0.lock().unwrap().push(request.id);
        match request.headers.get("authorization").map(|v| v.as_bytes()) {
            Some(b"test-stall") => pending().await,
            Some(_) => Err(ErrorCode::Unauthenticated),
            None => Ok(Verified {
                actor: Actor::Anonymous,
                principal: None,
                csrf: CsrfProof::MissingOrInvalid,
            }),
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
            &format!("{HEALTH}X-Request-ID: ignored\r\nX-Forwarded-For: 198.51.100.2\r\n\r\n"),
        )
        .await;
        assert!(first.starts_with("HTTP/1.1 200 OK\r\n"), "{first:?}");
        assert!(first.ends_with("\r\n\r\n{\"ok\":true}"));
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
