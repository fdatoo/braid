use crate::{BootstrapError, Config, PasswordService, ServeOptions, startup};
use braid_api::{
    ReadinessProbe,
    http::{DrainOutcome, PasswordOrigin, Server, SessionCookies},
    identity::totp::TotpService,
    setup::{SetupPasswordHashJob, SetupPasswordHasher, rotate_on_startup},
};
use braid_blob::FileBlobStore;
use braid_db::{PasswordHash, Request};
use braid_db_sqlite::SqliteDb;
use braid_rt::{Clock, Duration, Rng, Runtime, mpsc, oneshot};
use braid_types::RequestId;
use rt_tokio::{Executor, PrivateDir, Termination, TokioRuntime, read_regular_file};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    num::NonZeroUsize,
    path::Path,
    pin::Pin,
    sync::Arc,
    thread,
};
use zeroize::Zeroizing;

const DRAIN_GRACE: Duration = Duration::from_secs(3);
const PROBE_BUDGET: Duration = Duration::from_millis(750);

/// Opens the instance exclusively, applies pending migrations and serves
/// its registered HTTP routes until SIGTERM or a listener failure. A fresh
/// setup token goes only to the caller's deliberate operator output.
pub fn serve(options: &ServeOptions, operator: &mut impl io::Write) -> Result<(), BootstrapError> {
    let executor = Executor::new().map_err(|error| BootstrapError::new("runtime", error))?;
    let rt = executor.handle();
    let mut stop = executor
        .block_on(async { Termination::register() })
        .map_err(|error| BootstrapError::new("SIGTERM", error))?;
    let (prepared, owner) =
        startup::prepare(options, &rt, PrivateDir::try_lock_exclusive, |config| {
            validate(options, config)
        })?;
    let result = executor.block_on(async {
        let config = prepared.config;
        let ip = if !config.https_ingress || config.http_loopback_only || cfg!(debug_assertions) {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        let address = SocketAddr::from((ip, config.http_port));
        let cookies = if config.https_ingress {
            SessionCookies::default()
        } else {
            SessionCookies::localhost_http(address)
                .map_err(|error| BootstrapError::new("HTTP session policy", error))?
        };
        let origin = config.setup_origin.unwrap_or_else(|| {
            format!("http://{address}")
                .parse()
                .expect("a loopback socket address forms a valid origin")
        });
        let password_origin = if config.https_ingress {
            PasswordOrigin::from_uri(&origin)
        } else {
            PasswordOrigin::localhost_http(address)
        }
        .ok_or_else(|| {
            BootstrapError::new(
                "password origin",
                io::Error::other("invalid browser origin"),
            )
        })?;
        let blobs = FileBlobStore::open(rt.clone(), options.data())
            .await
            .map_err(|error| BootstrapError::new("blobs", error))?;
        let db = SqliteDb::open(&rt, options.data())
            .await
            .map_err(|error| BootstrapError::new("open and migrate databases", error))?;
        // Do not cancel binding after transferring the database to it. A
        // queued SIGTERM is checked before serving any accepted connection.
        let started = Server::bind_with_rate_limits(
            rt.clone(),
            address,
            db,
            cookies,
            config.http_rate_limits,
        )
        .await;
        let (db, result) = match started {
            Ok(server) => {
                let services = async {
                    let password = PasswordService::new(server.shared_database(), rt.clone())
                        .map_err(|error| BootstrapError::new("password worker", error))?;
                    let setup = start_setup(server.database(), &rt, origin, operator).await?;
                    Ok((password, setup))
                }
                .await;
                match services {
                    Ok((password, setup)) => {
                        let server = if config.https_ingress {
                            server.behind_https_ingress()
                        } else {
                            server
                        };
                        let totp = TotpService::new(prepared.keys.expose_encryption_key());
                        let server = server.with_password_sign_in(password_origin, password, totp);
                        let (server, setup_done) = match setup {
                            Some((hasher, done)) => {
                                (server.with_first_run_setup(hasher), Some(done))
                            }
                            None => (server, None),
                        };
                        tracing::info!(%address, "HTTP listener started");
                        let (db, outcome) = server
                            .with_readiness(Probe { rt, blobs })
                            .with_web(crate::web_app())
                            .serve_until(stop.wait(), DRAIN_GRACE)
                            .await;
                        // Dropping the setup service closes the worker inbox.
                        // Wait for an accepted hash even if its HTTP reply was dropped.
                        if let Some(done) = setup_done {
                            let _ = done.await;
                        }
                        (
                            db,
                            outcome.map_err(|error| BootstrapError::new("HTTP listener", error)),
                        )
                    }
                    Err(error) => (server.shared_database(), Err(error)),
                }
            }
            Err(failure) => {
                let (db, error) = failure.into_parts();
                (
                    Arc::new(db),
                    Err(BootstrapError::new("HTTP listener", error)),
                )
            }
        };
        if let Ok(DrainOutcome::TimedOut) = result {
            tracing::warn!("HTTP drain deadline expired");
        }
        let db = Arc::into_inner(db).ok_or_else(|| {
            BootstrapError::new(
                "close databases",
                io::Error::other("database still in use after drain"),
            )
        })?;
        let closed = db.close().await;
        if let Err(error) = closed {
            return Err(BootstrapError::new("close databases", error));
        }
        result?;
        tracing::info!("Databases closed after HTTP shutdown");
        Ok(())
    });
    // Cancellation can leave submitted filesystem calls running on runtime
    // workers. Keep the root locked until those workers have stopped too.
    drop(executor);
    drop(owner);
    result
}

async fn start_setup(
    db: &SqliteDb,
    rt: &TokioRuntime,
    origin: http::Uri,
    operator: &mut impl io::Write,
) -> Result<Option<(SetupWorker, oneshot::Receiver<()>)>, BootstrapError> {
    let mut entropy = [0; 10];
    rt.fill_bytes(&mut entropy)
        .map_err(|error| BootstrapError::new("setup request entropy", error))?;
    let id = RequestId::from_timestamp(rt.now(), entropy)
        .map_err(|error| BootstrapError::new("setup request ID", error))?;
    let Some(instructions) = rotate_on_startup(db, Request { id }, origin, rt)
        .await
        .map_err(|error| BootstrapError::new("setup token rotation", error))?
    else {
        return Ok(None);
    };
    let worker = SetupWorker::start()
        .map_err(|error| BootstrapError::new("setup password worker", error))?;
    writeln!(operator, "First-run setup: {}", instructions.url())
        .and_then(|()| writeln!(operator, "Setup token: {}", instructions.token()))
        .and_then(|()| operator.flush())
        .map_err(|error| BootstrapError::new("setup instructions output", error))?;
    Ok(Some(worker))
}

struct SetupWork {
    hash: SetupPasswordHashJob,
    reply: oneshot::Sender<io::Result<PasswordHash>>,
}

struct SetupWorker(mpsc::Sender<SetupWork>);

impl SetupWorker {
    fn start() -> io::Result<(Self, oneshot::Receiver<()>)> {
        let (send, mut receive) = mpsc::channel::<SetupWork>(NonZeroUsize::MIN);
        let (finished, done) = oneshot::channel();
        thread::Builder::new()
            .name("braid-setup-password".into())
            .spawn(move || {
                while let Some(SetupWork { hash, reply }) = receive.recv_blocking() {
                    let _ = reply.send(hash.run());
                }
                let _ = finished.send(());
            })?;
        Ok((Self(send), done))
    }
}

impl SetupPasswordHasher for SetupWorker {
    async fn hash(&self, hash: SetupPasswordHashJob) -> io::Result<PasswordHash> {
        let (reply, result) = oneshot::channel();
        // The job owns the admission lease even if the HTTP request times out.
        self.0
            .try_send(SetupWork { hash, reply })
            .map_err(|_| io::Error::other("setup password worker cannot accept a job"))?;
        result.await.map_err(io::Error::other)?
    }
}

struct Probe {
    rt: TokioRuntime,
    blobs: FileBlobStore<TokioRuntime>,
}

impl ReadinessProbe<SqliteDb> for Probe {
    fn ready<'a>(&'a self, db: &'a SqliteDb) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            self.rt
                .timeout(PROBE_BUDGET, async {
                    db.check_ready().await.is_ok() && self.blobs.check_writable().await.is_ok()
                })
                .await
                .unwrap_or(false)
        })
    }
}

fn validate(options: &ServeOptions, config: &Config) -> Result<(), BootstrapError> {
    for (key, enabled) in [
        ("trust_proxy_headers", config.trust_proxy_headers),
        ("signup_open", config.signup_open),
        ("anonymous_access", config.anonymous_access),
    ] {
        if enabled {
            return Err(BootstrapError::new(
                key,
                io::Error::other("not supported by this server"),
            ));
        }
    }
    if let Some(tls) = &config.tls {
        let parent = options.config_override().map_or(options.data(), |path| {
            path.parent().unwrap_or(Path::new("."))
        });
        load_tls_file("tls_cert", &parent.join(&tls.cert))?;
        load_tls_file("tls_key", &parent.join(&tls.key))?;
        // Do not silently fall back to HTTP when the operator requested TLS.
        return Err(BootstrapError::new(
            "TLS",
            io::Error::other("TLS termination is not supported by this listener"),
        ));
    }
    Ok(())
}

fn load_tls_file(key: &'static str, path: &Path) -> Result<(), BootstrapError> {
    let bytes = read_regular_file(path, 1024 * 1024)
        .map(Zeroizing::new)
        .map_err(|error| BootstrapError::new(key, error))?;
    if bytes.is_empty() {
        return Err(BootstrapError::new(
            key,
            io::Error::new(io::ErrorKind::InvalidData, "file is empty"),
        ));
    }
    Ok(())
}
