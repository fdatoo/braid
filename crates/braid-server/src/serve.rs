use crate::{BootstrapError, Config, ServeOptions, startup};
use braid_api::{
    ReadinessProbe,
    http::{DrainOutcome, Server, SessionCookies},
};
use braid_blob::FileBlobStore;
use braid_db_sqlite::SqliteDb;
use braid_rt::{Duration, Runtime};
use rt_tokio::{Executor, PrivateDir, Termination, TokioRuntime, read_regular_file};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    pin::Pin,
};
use zeroize::Zeroizing;

const DRAIN_GRACE: Duration = Duration::from_secs(3);
const PROBE_BUDGET: Duration = Duration::from_millis(750);

/// Opens the instance exclusively, applies pending migrations and serves
/// its registered HTTP routes until SIGTERM or a listener failure.
pub fn serve(options: &ServeOptions) -> Result<(), BootstrapError> {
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
        let blobs = FileBlobStore::open(rt.clone(), options.data())
            .await
            .map_err(|error| BootstrapError::new("blobs", error))?;
        let db = SqliteDb::open(&rt, options.data())
            .await
            .map_err(|error| BootstrapError::new("open and migrate databases", error))?;
        let ip = if cfg!(debug_assertions) {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        let address = SocketAddr::from((ip, prepared.config.http_port));
        // Do not cancel binding after transferring the database to it. A
        // queued SIGTERM is checked before serving any accepted connection.
        let started = Server::bind_with_rate_limits(
            rt.clone(),
            address,
            db,
            SessionCookies::default(),
            prepared.config.http_rate_limits,
        )
        .await;
        let (db, result) = match started {
            Ok(server) => {
                let server = if prepared.config.https_ingress {
                    server.behind_https_ingress()
                } else {
                    server
                };
                tracing::info!(%address, "HTTP listener started");
                server
                    .with_readiness(Probe { rt, blobs })
                    .with_web(crate::web_app())
                    .serve_until(stop.wait(), DRAIN_GRACE)
                    .await
            }
            Err(failure) => {
                let (db, error) = failure.into_parts();
                (db, Err(error))
            }
        };
        if let Ok(DrainOutcome::TimedOut) = result {
            tracing::warn!("HTTP drain deadline expired");
        }
        let closed = db.close().await;
        if let Err(error) = closed {
            return Err(BootstrapError::new("close databases", error));
        }
        result.map_err(|error| BootstrapError::new("HTTP listener", error))?;
        tracing::info!("Databases closed after HTTP shutdown");
        Ok(())
    });
    // Cancellation can leave submitted filesystem calls running on runtime
    // workers. Keep the root locked until those workers have stopped too.
    drop(executor);
    drop(owner);
    result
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
