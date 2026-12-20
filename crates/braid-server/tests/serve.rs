//! Exercises startup, storage checks, logging and shutdown over real sockets.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use base64ct::{Base64, Base64Unpadded, Base64Url, Base64UrlUnpadded, Encoding};
use braid_api::credentials::{CredentialKind, CredentialSubject, MintedCredential, mint};
use braid_db::{
    Db, IssuedCredential, LoginKey, NewUser, NewWebSession, PasswordHash, Request, SetupTokenHash,
    WebSession, WebSessionHash,
};
use braid_db_sqlite::SqliteDb;
use braid_rt::{Duration, Rng, Runtime, TcpListener};
use braid_server::{FileKeyring, Keyring};
use braid_types::UserId;
use futures_util::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use rt_tokio::{Executor, PrivateDir};
use rusqlite::Connection;
use serde_json::Value;
use std::{
    io::{ErrorKind, Read},
    net::SocketAddr,
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
};
use zeroize::Zeroizing;

const HEALTH: &str = "GET /healthz HTTP/1.1\r\nHost: braid\r\n\r\n";
const READY: &str = "GET /readyz HTTP/1.1\r\nHost: braid\r\n\r\n";
const EVENTS: &str = "/api/v1/events";
const FIXTURE_SESSION: &str = "0194504a-0000-7000-8000-000000000003";
// HMAC-SHA256 for the fixture selector and brd_web_ bearer with 32 bytes of 0x42.
const FIXTURE_CSRF: &str = "8ee3ec773565e70a554ebf681fe6c3b8660825f27c04c52ae35c1e7ff4235d01";
// The binary requires a configured, nonzero port. Prevent the fixture's
// port reservation from racing another test's reserve-then-spawn gap.
static LISTENER_FIXTURE: Mutex<()> = Mutex::new(());

fn isolate_listener_fixture() -> MutexGuard<'static, ()> {
    LISTENER_FIXTURE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn up_3_serve_migrates_before_listening_and_excludes_upgrade() {
    let _serial = isolate_listener_fixture();
    let temp = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let addr = configure(temp.path(), &rt).await;
        let mut server = ServerProcess::spawn(temp.path());
        wait_listening(&rt, addr, &mut server.0).await;
        assert_status(&request(&rt, addr, READY).await, 200);
        let db = Connection::open(temp.path().join("var/db/meta.db")).unwrap();
        assert_eq!(
            db.query_row("SELECT max(version) FROM schema_migrations", [], |row| row
                .get::<_, u32>(
                0
            ))
            .unwrap(),
            4
        );
        drop(db);

        let plan = braid(temp.path())
            .args(["upgrade", "--plan", "--data", "./var"])
            .output()
            .unwrap();
        assert!(!plan.status.success());
        assert!(plan.stdout.is_empty());
        assert!(String::from_utf8_lossy(&plan.stderr).contains("already in use"));
        let other = braid(temp.path())
            .args(["serve", "--data", "./var"])
            .output()
            .unwrap();
        assert!(!other.status.success());
        assert!(String::from_utf8_lossy(&other.stderr).contains("already in use"));

        server.stop(&rt).await;
        let plan = braid(temp.path())
            .args(["upgrade", "--plan", "--data", "./var"])
            .output()
            .unwrap();
        assert!(plan.status.success(), "{plan:?}");
        assert_eq!(plan.stdout, b"No pending migrations.\n");
    });
}

#[test]
fn up_3_migration_refusal_does_not_bind_a_listener() {
    let _serial = isolate_listener_fixture();
    let temp = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let addr = configure(temp.path(), &rt).await;
        let mut server = ServerProcess::spawn(temp.path());
        wait_listening(&rt, addr, &mut server.0).await;
        server.stop(&rt).await;

        let db = Connection::open(temp.path().join("var/db/meta.db")).unwrap();
        db.execute("INSERT INTO schema_migrations VALUES (2147483647, 0)", [])
            .unwrap();
        drop(db);
        let mut server = ServerProcess::spawn(temp.path());
        let (exit, logs) = server.wait(&rt).await;
        assert!(!exit.success());
        assert!(
            logs.contains("open and migrate databases"),
            "missing migration error"
        );
        assert!(
            !logs.contains("HTTP listener started"),
            "listener started after migration refusal"
        );
        assert!(rt.connect_tcp(addr).await.is_err());
    });
}

#[test]
fn hsts_depends_on_the_configured_ingress_not_request_headers() {
    let _serial = isolate_listener_fixture();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        for (config, expected) in [("", false), ("https_ingress = true\n", true)] {
            let temp = tempfile::tempdir().unwrap();
            let addr = configure_with(temp.path(), &rt, config).await;
            let mut server = ServerProcess::spawn(temp.path());
            wait_listening(&rt, addr, &mut server.0).await;
            for proto in ["http", "https"] {
                let wire = format!(
                    "GET /healthz HTTP/1.1\r\nHost: braid\r\nX-Forwarded-Proto: {proto}\r\n\r\n"
                );
                let response = request(&rt, addr, &wire).await;
                assert_status(&response, 200);
                assert_eq!(
                    response.contains("strict-transport-security: max-age=31536000"),
                    expected
                );
            }
            server.stop(&rt).await;
        }
    });
}

#[test]
fn bind_failure_closes_storage_and_leaves_the_instance_restartable() {
    let _serial = isolate_listener_fixture();
    let temp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let root = temp.path();
        let addr = configure(other.path(), &rt).await;
        let data = PrivateDir::open_or_create(&root.join("var")).unwrap();
        data.publish(
            "braid.toml",
            format!("http_port = {}\n", addr.port()).as_bytes(),
        )
        .unwrap();
        // Use the same executable to occupy exactly the same bind address
        // in either profile. A loopback socket alone need not exclude a
        // wildcard listener on macOS.
        let mut occupying = ServerProcess::spawn(other.path());
        wait_listening(&rt, addr, &mut occupying.0).await;
        let mut server = ServerProcess::spawn(root);
        let (exit, logs) = server.wait(&rt).await;
        assert!(!exit.success());
        assert!(logs.contains("HTTP listener"), "missing listener error");
        assert!(
            !logs.contains("HTTP listener started"),
            "listener reported a successful bind"
        );

        let plan = braid(root)
            .args(["upgrade", "--plan", "--data", "./var"])
            .output()
            .unwrap();
        assert!(plan.status.success(), "{plan:?}");
        assert_eq!(plan.stdout, b"No pending migrations.\n");

        occupying.stop(&rt).await;
        let mut server = ServerProcess::spawn(root);
        wait_listening(&rt, addr, &mut server.0).await;
        assert_status(&request(&rt, addr, READY).await, 200);
        let logs = server.stop(&rt).await;
        assert!(
            logs.contains("Databases closed after HTTP shutdown"),
            "missing database shutdown log"
        );
    });
}

#[test]
fn live_session_and_configured_health_rate_limits_use_distinct_buckets() {
    let _serial = isolate_listener_fixture();
    let temp = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let root = temp.path();
        let addr = configure_with(root, &rt, "http_rate_limits.health = { burst = 1, per_minute = 1 }\n").await;
        let (_, _, secret) = seed_session(root, &rt).await;

        let mut server = ServerProcess::spawn(root);
        wait_listening(&rt, addr, &mut server.0).await;
        let malformed = request(&rt, addr,
            "GET /healthz HTTP/1.1\r\nHost: braid\r\nCookie: __Host-braid_session=hidden-cookie\r\n\r\n").await;
        assert_status(&malformed, 401);
        let limited = request(&rt, addr, HEALTH).await;
        assert_status(&limited, 429);
        assert!(limited.lines().any(|line| line.starts_with("retry-after: ")));
        let wire = format!(
            "GET /healthz HTTP/1.1\r\nHost: braid\r\nCookie: __Host-braid_session={FIXTURE_SESSION}.{}\r\n\r\n",
            secret.bearer(),
        );
        let authenticated = request(&rt, addr, &wire).await;
        assert_status(&authenticated, 200);
        assert_status(&request(&rt, addr, &wire).await, 429);
        let logs = server.stop(&rt).await;
        assert!(!logs.contains("hidden-cookie"));
        assert!(!logs.contains(secret.bearer()));
        assert!(!logs.contains(FIXTURE_SESSION));
        let handled = logs.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|entry| entry["fields"]["request_id"] == request_id(&authenticated)).unwrap();
        assert_eq!(handled["fields"]["actor"], "user");
    });
}

#[test]
fn wa_5_live_cookie_event_replay_csrf_revocation_and_sigterm() {
    let _serial = isolate_listener_fixture();
    let temp = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let root = temp.path();
        let addr = configure(root, &rt).await;
        let (user, seq, secret) = seed_session(root, &rt).await;
        let cookie = format!("__Host-braid_session={FIXTURE_SESSION}.{}", secret.bearer());
        let get = format!("GET {EVENTS} HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\nLast-Event-ID: 0\r\n\r\n");

        let mut server = ServerProcess::spawn(root);
        wait_listening(&rt, addr, &mut server.0).await;
        assert_status(&request(&rt, addr, READY).await, 200);
        assert_status(&request(&rt, addr, &format!("GET {EVENTS} HTTP/1.1\r\nHost: localhost\r\n\r\n")).await, 401);
        let (mut stream, stream_id) = open_events(&rt, addr, &get).await;
        let topics = |id: &str, csrf_header: &str, body: &str| format!(
            "POST {EVENTS}/{id}/topics HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n{csrf_header}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()
        );
        let account = r#"{"topics":["account"]}"#;
        for proof in ["", "X-CSRF-Token: hidden-forged-csrf\r\n"] {
            assert_status(&request(&rt, addr, &topics(&stream_id, proof, account)).await, 403);
        }
        let mut unexpected = String::new();
        assert!(rt.timeout(Duration::from_millis(250), stream.read_line(&mut unexpected)).await.is_err());
        let proof = format!("X-CSRF-Token: {FIXTURE_CSRF}\r\n");
        let subscribed = request(&rt, addr, &topics(&stream_id, &proof, account)).await;
        assert_status(&subscribed, 200);
        assert!(subscribed.ends_with(account));
        let frame = rt.timeout(Duration::from_secs(2), event_chunk(&mut stream)).await.unwrap();
        assert_eq!(frame, format!("id: {seq}\nevent: change\ndata: {{\"resource_key\":\"account:{user}\",\"kind\":\"account_changed\",\"sequence\":\"{seq}\"}}\n\n"));
        let empty = r#"{"topics":[]}"#;
        let paused = request(&rt, addr, &topics(&stream_id, &proof, empty)).await;
        assert_status(&paused, 200);
        assert!(paused.ends_with(empty));

        let logs = server.stop(&rt).await;
        assert!(!logs.contains("drain deadline expired"), "event stream did not drain");
        assert!(logs.contains("Databases closed after HTTP shutdown"), "missing database shutdown log");
        let mut tail = String::new();
        rt.timeout(Duration::from_secs(2), stream.read_to_string(&mut tail)).await.unwrap().unwrap();
        assert_eq!(tail, "0\r\n\r\n", "shutdown should finish the SSE response");

        let mut server = ServerProcess::spawn(root);
        wait_listening(&rt, addr, &mut server.0).await;
        let (mut stream, restarted_id) = open_events(&rt, addr, &get).await;
        assert_ne!(restarted_id, stream_id);
        assert_status(&request(&rt, addr, &topics(&restarted_id, &proof, account)).await, 200);
        assert_eq!(rt.timeout(Duration::from_secs(2), event_chunk(&mut stream)).await.unwrap(), frame);

        let signed_out = request(&rt, addr, &format!(
            "POST /api/v1/auth/sign-out HTTP/1.1\r\nHost: localhost\r\nCookie: {cookie}\r\n{proof}Content-Length: 0\r\n\r\n"
        )).await;
        assert_status(&signed_out, 200);
        assert!(signed_out.lines().any(|line| {
            line == "set-cookie: __Host-braid_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure"
        }), "sign-out did not clear the session cookie");
        assert!(signed_out.ends_with(r#"{"revoked":1}"#));
        // Reuse the original cookie deliberately: clearing it in the response
        // is not enough to revoke a copy of the credential.
        let denied = request(&rt, addr, &get).await;
        assert_status(&denied, 401);
        assert!(denied.contains(r#""code":"unauthenticated""#));
        let mut tail = String::new();
        // Allow for the idle stream's 15-second heartbeat recheck.
        rt.timeout(Duration::from_secs(18), stream.read_to_string(&mut tail)).await.unwrap().unwrap();
        assert_eq!(tail, "0\r\n\r\n", "revocation should end delivery");
        let restarted_logs = server.stop(&rt).await;
        for log in [logs, restarted_logs] {
            for credential in [secret.bearer(), FIXTURE_SESSION, FIXTURE_CSRF, "hidden-forged-csrf"] {
                assert!(!log.contains(credential), "logs contained session material");
            }
        }
    });
}

async fn open_events<R: Runtime>(
    rt: &R,
    addr: SocketAddr,
    get: &str,
) -> (BufReader<R::TcpStream>, String) {
    rt.timeout(Duration::from_secs(3), async {
        let mut socket = rt.connect_tcp(addr).await.unwrap();
        socket.write_all(get.as_bytes()).await.unwrap();
        let mut stream = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(stream.read_line(&mut headers).await.unwrap(), 0);
        }
        assert_status(&headers, 200);
        for header in [
            "content-type: text/event-stream",
            "transfer-encoding: chunked",
            "cache-control: no-store",
            "x-accel-buffering: no",
        ] {
            assert!(headers.lines().any(|line| line == header), "{headers}");
        }
        assert!(
            headers.lines().any(|line| {
                line.strip_prefix("content-security-policy: ")
                    .is_some_and(|policy| {
                        policy
                            .split(';')
                            .any(|directive| directive.trim() == "script-src 'self'")
                    })
            }),
            "{headers}"
        );
        let hello = event_chunk(&mut stream).await;
        let mut lines = hello.lines();
        assert_eq!(lines.next(), Some("id: 0"));
        assert_eq!(lines.next(), Some("event: stream"));
        let data: Value =
            serde_json::from_str(lines.next().unwrap().strip_prefix("data: ").unwrap()).unwrap();
        let id = data["stream_id"].as_str().unwrap();
        assert_eq!(id, request_id(&headers));
        (stream, id.to_owned())
    })
    .await
    .unwrap()
}

async fn event_chunk(stream: &mut BufReader<impl AsyncRead + Unpin>) -> String {
    let mut head = String::new();
    stream.read_line(&mut head).await.unwrap();
    let len = usize::from_str_radix(head.trim_end(), 16).unwrap();
    assert!((1..1024).contains(&len));
    let mut data = vec![0; len + 2];
    stream.read_exact(&mut data).await.unwrap();
    assert_eq!(&data[len..], b"\r\n");
    data.truncate(len);
    String::from_utf8(data).unwrap()
}

async fn seed_session(root: &Path, rt: &impl Runtime) -> (UserId, i64, MintedCredential) {
    struct FixtureRng;
    impl Rng for FixtureRng {
        fn fill_bytes(&self, bytes: &mut [u8]) -> std::io::Result<()> {
            bytes.fill(0x42);
            Ok(())
        }
    }
    let data = root.join("var");
    let owner = PrivateDir::open(&data)
        .unwrap()
        .try_lock_exclusive()
        .unwrap();
    FileKeyring::at_data_root(&owner)
        .load_or_provision(rt)
        .unwrap();
    owner.root().ensure_dir("db").unwrap();
    let db = SqliteDb::open(rt, &data).await.unwrap();
    let now = rt.now();
    let user = UserId::from_timestamp(now, [1; 10]).unwrap();
    let id = FIXTURE_SESSION.parse().unwrap();
    let expires = WebSession::expiry_for_grant(now).unwrap();
    let secret = mint(
        CredentialKind::WebSession,
        CredentialSubject::Account(user),
        Some(expires),
        &FixtureRng,
    )
    .unwrap();
    let request = Request {
        id: "0194504a-0000-7000-8000-000000000001".parse().unwrap(),
    };
    let token = || SetupTokenHash::from_bytes([3; 32]);
    db.rotate_setup_token(
        request,
        IssuedCredential {
            hash: token(),
            display_hint: [3; 4],
        },
    )
    .await
    .unwrap();
    let claimed = db
        .create_first_admin(
            request,
            token(),
            NewUser {
                id: user,
                username: LoginKey::new("admin").unwrap(),
                email: None,
                password: PasswordHash::from_phc("fixture".into()),
            },
            NewWebSession {
                client: braid_db::WebSessionClient::new("Browser", "127.0.0.1".parse().unwrap()),
                id,
                hash: WebSessionHash::from_bytes(*secret.stored().digest().as_bytes()),
                display_hint: secret.stored().metadata().display_hint,
            },
        )
        .await
        .unwrap();
    db.close().await.unwrap();
    (user, claimed.seq.get(), secret)
}

#[test]
fn bra_47_fresh_instance_probes_logs_and_private_route_defaults() {
    let _serial = isolate_listener_fixture();
    let temp = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let addr = configure(temp.path(), &rt).await;
        let key_path = temp.path().join("var/keys");
        assert!(
            matches!(PrivateDir::open(&key_path), Err(error) if error.kind() == ErrorKind::NotFound),
            "fixture key directory was not absent"
        );
        let mut server = ServerProcess::spawn(temp.path());
        wait_listening(&rt, addr, &mut server.0).await;
        let live = request(&rt, addr,
            "GET /healthz?credential=hidden-query HTTP/1.1\r\nHost: braid\r\nX-Request-ID: hidden-client-id\r\n\r\n").await;
        assert_status(&live, 200);
        let id = request_id(&live).to_owned();
        assert_ne!(id, "hidden-client-id");
        let rejected = request(&rt, addr,
            "GET /healthz HTTP/1.1\r\nHost: braid\r\nAuthorization: Bearer hidden-bearer\r\nCookie: session=hidden-cookie\r\n\r\n").await;
        assert_status(&rejected, 401);
        let private = request(&rt, addr,
            "GET /api/v1/settings/hidden-path HTTP/1.1\r\nHost: braid\r\nX-WEBAUTH-USER: hidden-proxy\r\n\r\n").await;
        assert_status(&private, 404);
        let body = request(&rt, addr,
            "GET /healthz HTTP/1.1\r\nHost: braid\r\nContent-Length: 11\r\n\r\n").await;
        assert_status(&body, 413);
        send_rejected_body(&rt, addr).await;
        assert_status(&request(&rt, addr, READY).await, 200);
        for directory in ["var/blobs", "var/quarantine"] {
            assert!(
                !PrivateDir::open(&temp.path().join(directory))
                    .unwrap()
                    .has_entries()
                    .unwrap()
            );
        }
        let writer = Connection::open(temp.path().join("var/db/meta.db")).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_status(&request(&rt, addr, READY).await, 503);
        assert_status(&request(&rt, addr, HEALTH).await, 200);
        writer.execute_batch("ROLLBACK").unwrap();
        rt.timeout(Duration::from_secs(3), async {
            while !request(&rt, addr, READY).await.starts_with("HTTP/1.1 200 ") {
                rt.sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("readiness did not recover after release of the writer");
        assert!(
            Command::new("mv")
                .args(["var/blobs", "var/moved-blobs"])
                .current_dir(temp.path())
                .status().unwrap().success()
        );
        assert_status(&request(&rt, addr, READY).await, 503);
        assert_status(&request(&rt, addr, HEALTH).await, 200);
        let logs = server.stop(&rt).await;
        let keys = PrivateDir::open(&key_path).expect("server did not create the key directory");
        for (kind, name) in [
            ("signing", "instance-signing.key"),
            ("encryption", "secret-encryption.key"),
        ] {
            let mut key = Zeroizing::new([0; 32]);
            assert!(keys.read_secret(name, key.as_mut()).unwrap(), "missing {kind} key");
            assert_key_not_logged(&logs, kind, &key);
        }
        assert!(!logs.contains("hidden-"), "logs contained request markers");
        let entries: Vec<Value> = logs.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert!(
            entries.iter().any(|entry| entry["fields"]["message"] == "HTTP listener started"),
            "missing structured startup log"
        );
        assert_eq!(entries.iter().filter(|v| v["fields"]["status"] == 413).count(), 2);
        let live = entries.iter().find(|v| v["fields"]["request_id"] == id).unwrap();
        assert_eq!(live["fields"]["route"], "/healthz");
        assert_eq!(live["fields"]["status"], 200);
        assert_eq!(live["fields"]["action"], "HealthRead");
        assert_eq!(live["fields"]["actor"], "anonymous");
    });
}

fn assert_key_not_logged(logs: &str, kind: &str, key: &[u8; 32]) {
    let check = |label, encoded: String| {
        let encoded = Zeroizing::new(encoded);
        assert!(
            !logs.contains(encoded.as_str()),
            "logs contained the {kind} key ({label})"
        );
    };
    if let Ok(text) = std::str::from_utf8(key) {
        check("raw text", text.to_owned());
        check("JSON string", serde_json::to_string(text).unwrap());
    }
    check("lowercase hex", hex::encode(key));
    check("uppercase hex", hex::encode_upper(key));
    check("debug byte array", format!("{key:?}"));
    check("debug hex array", format!("{key:02x?}"));
    check("debug uppercase hex array", format!("{key:02X?}"));
    check("JSON byte array", serde_json::to_string(key).unwrap());
    check("base64", Base64::encode_string(key));
    check("unpadded base64", Base64Unpadded::encode_string(key));
    check("base64url", Base64Url::encode_string(key));
    check("unpadded base64url", Base64UrlUnpadded::encode_string(key));
}

#[test]
fn sigterm_stops_accepting_then_drains_and_bounds_open_connections() {
    let _serial = isolate_listener_fixture();
    let temp = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let addr = configure(temp.path(), &rt).await;
        let mut server = ServerProcess::spawn(temp.path());
        wait_listening(&rt, addr, &mut server.0).await;

        let mut finishing = rt.connect_tcp(addr).await.unwrap();
        finishing
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: braid\r\n")
            .await
            .unwrap();
        let mut stalled = rt.connect_tcp(addr).await.unwrap();
        stalled
            .write_all(b"GET /healthz HTTP/1.1\r\nHost: braid\r\n")
            .await
            .unwrap();
        assert_status(&request(&rt, addr, HEALTH).await, 200);

        server.terminate();
        rt.timeout(Duration::from_secs(2), async {
            while rt.connect_tcp(addr).await.is_ok() {
                rt.sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("listener did not stop accepting during drain");
        let plan = braid(temp.path())
            .args(["upgrade", "--plan", "--data", "./var"])
            .output()
            .unwrap();
        assert!(!plan.status.success());
        assert!(String::from_utf8_lossy(&plan.stderr).contains("already in use"));
        finishing.write_all(b"\r\n").await.unwrap();
        let mut response = String::new();
        rt.timeout(
            Duration::from_secs(2),
            finishing.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert_status(&response, 200);

        let (exit, logs) = server.wait(&rt).await;
        assert!(exit.success(), "server stopped with {exit}");
        assert!(
            logs.contains("HTTP drain deadline expired"),
            "missing drain deadline log"
        );
        assert!(
            logs.contains("Databases closed after HTTP shutdown"),
            "missing database shutdown log"
        );
        drop(stalled);
    });
}

async fn configure(root: &Path, rt: &impl Runtime) -> SocketAddr {
    configure_with(root, rt, "").await
}

async fn configure_with(root: &Path, rt: &impl Runtime, extra_config: &str) -> SocketAddr {
    let listener = rt.listen_tcp("0.0.0.0:0".parse().unwrap()).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let data = PrivateDir::open_or_create(&root.join("var")).unwrap();
    data.publish(
        "braid.toml",
        format!("http_port = {port}\n{extra_config}").as_bytes(),
    )
    .unwrap();
    SocketAddr::from(([127, 0, 0, 1], port))
}

#[test]
fn tls_files_are_loaded_without_logging_values_or_falling_back_to_http() {
    let temp = tempfile::tempdir().unwrap();
    let executor = Executor::new().unwrap();
    let rt = executor.handle();
    executor.block_on(async {
        let path = temp.path().join("var");
        let data = PrivateDir::open_or_create(&path).unwrap();
        data.publish(
            "braid.toml",
            b"tls_cert = 'hidden-cert'\ntls_key = 'hidden-key'\n",
        )
        .unwrap();
        data.publish("hidden-cert", b"hidden-certificate-material")
            .unwrap();
        let mut server = ServerProcess::spawn(temp.path());
        let (exit, logs) = server.wait(&rt).await;
        assert!(!exit.success());
        assert!(
            logs.contains("tls_key"),
            "missing TLS key configuration error"
        );
        assert!(!logs.contains("hidden-"), "logs contained TLS markers");

        data.publish("hidden-key", b"hidden-private-key-material")
            .unwrap();
        let mut server = ServerProcess::spawn(temp.path());
        let (exit, logs) = server.wait(&rt).await;
        assert!(!exit.success());
        assert!(
            logs.contains("TLS termination is not supported"),
            "missing unsupported TLS error"
        );
        assert!(!logs.contains("hidden-"), "logs contained TLS markers");
        assert!(
            !logs.contains("HTTP listener started"),
            "listener fell back to HTTP"
        );
        assert!(data.open_dir("keys").is_err());
    });
}

fn braid(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_braid"));
    command.current_dir(root);
    command
}

struct ServerProcess(Child);

impl ServerProcess {
    fn spawn(root: &Path) -> Self {
        Self(
            braid(root)
                .args(["serve", "--data", "./var"])
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }

    fn terminate(&self) {
        assert!(
            // Use the POSIX shell builtin, also present in minimal images
            // that do not install a standalone kill executable.
            Command::new("sh")
                .args(["-c", "kill -TERM \"$1\"", "braid-test"])
                .arg(self.0.id().to_string())
                .status()
                .unwrap()
                .success()
        );
    }

    async fn stop(&mut self, rt: &impl Runtime) -> String {
        self.terminate();
        let (exit, logs) = self.wait(rt).await;
        assert!(exit.success(), "server stopped with {exit}");
        logs
    }

    async fn wait(&mut self, rt: &impl Runtime) -> (ExitStatus, String) {
        let exit = rt
            .timeout(Duration::from_secs(10), async {
                loop {
                    if let Some(status) = self.0.try_wait().unwrap() {
                        return status;
                    }
                    rt.sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("server did not stop");
        let mut logs = String::new();
        self.0
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut logs)
            .unwrap();
        (exit, logs)
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn wait_listening(rt: &impl Runtime, addr: SocketAddr, child: &mut Child) {
    rt.timeout(Duration::from_secs(10), async {
        loop {
            if let Some(exit) = child.try_wait().unwrap() {
                panic!("server exited before listening: {exit}");
            }
            if rt.connect_tcp(addr).await.is_ok() {
                break;
            }
            rt.sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("server never listened");
}

async fn request(rt: &impl Runtime, addr: SocketAddr, wire: &str) -> String {
    rt.timeout(Duration::from_secs(3), async {
        let mut stream = rt.connect_tcp(addr).await.unwrap();
        stream.write_all(wire.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .await
            .unwrap_or_else(|error| {
                panic!("reading {}: {error}", wire.lines().next().unwrap());
            });
        response
    })
    .await
    .unwrap()
}

async fn send_rejected_body(rt: &impl Runtime, addr: SocketAddr) {
    rt.timeout(Duration::from_secs(3), async {
        let mut stream = rt.connect_tcp(addr).await.unwrap();
        stream
            .write_all(
                b"GET /healthz HTTP/1.1\r\nHost: braid\r\nContent-Length: 11\r\n\r\nhidden-body",
            )
            .await
            .unwrap();
        // The header alone is enough to reject. Closing with unread body
        // bytes can reset the TCP stream, so confirm dispatch in the logs.
        let mut response = String::new();
        match stream.read_to_string(&mut response).await {
            Ok(_) => assert_status(&response, 413),
            Err(error) => assert_eq!(error.kind(), ErrorKind::ConnectionReset, "{error}"),
        }
    })
    .await
    .unwrap();
}

fn assert_status(response: &str, status: u16) {
    assert!(
        response.starts_with(&format!("HTTP/1.1 {status} ")),
        "{response}"
    );
}

fn request_id(response: &str) -> &str {
    response
        .lines()
        .find_map(|line| line.strip_prefix("x-request-id: "))
        .unwrap()
}
