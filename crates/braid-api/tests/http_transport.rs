//! Exercise the same HTTP listener on live and simulated TCP streams.

use braid_api::{
    CsrfProof,
    http::{Server, Verified, Verifier, VerifyRequest},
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
    future::pending,
    net::SocketAddr,
    pin::pin,
    sync::{Arc, Mutex},
};

const HEALTH: &str = "GET /healthz HTTP/1.1\r\nHost: braid\r\n";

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

fn assert_error(wire: &str, status: u16, code: ErrorCode) {
    assert!(wire.starts_with(&format!("HTTP/1.1 {status} ")), "{wire:?}");
    let body = wire.split_once("\r\n\r\n").unwrap().1;
    let error: ApiError = serde_json::from_str(body).unwrap();
    assert_eq!(error.code, code);
    assert_eq!(error.request_id, response_id(wire));
    assert!(!error.message.is_empty());
}

async fn exercise(rt: impl Runtime, test_timeouts: bool) {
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
        let too_many_headers = exchange(
            &rt,
            addr,
            &format!("{HEALTH}{}\r\n", "X-Filler: ignored\r\n".repeat(64)),
        )
        .await;
        assert!(
            too_many_headers.starts_with("HTTP/1.1 431 "),
            "{too_many_headers:?}"
        );

        if test_timeouts {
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
            let incomplete = exchange(&rt, addr, HEALTH).await;
            assert!(incomplete.is_empty(), "{incomplete:?}");
            assert_eq!(rt.monotonic_micros() - before, 5_000_000);

            // A connection that timed out must not terminate the accept loop.
            let recovered = exchange(&rt, addr, &format!("{HEALTH}\r\n")).await;
            assert!(recovered.starts_with("HTTP/1.1 200 OK\r\n"));
        }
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
    executor.block_on(async {
        rt.timeout(Duration::from_secs(10), exercise(rt.clone(), false))
            .await
            .unwrap();
    });
}

#[test]
fn ad_4_simulated_http_caps_and_deadlines() {
    let seed = std::env::var("BRAID_SEED").map_or(29, |seed| seed.parse().unwrap());
    let mut sim = Simulation::new(seed);
    let rt = sim.runtime();
    rt.spawn_detached(exercise(rt.clone(), true));
    for _ in 0..500 {
        match sim.step() {
            Step::Complete => return,
            Step::Stalled => panic!("{}", sim.trace()),
            _ => {}
        }
    }
    panic!("HTTP workload did not complete:\n{}", sim.trace());
}
