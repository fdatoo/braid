//! Implements the production runtime with Tokio.

// D2: the production runtime implements the I/O ports with Tokio.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

mod file;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod private_dir;
#[cfg(test)]
mod tests;

pub use file::TokioFile;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use private_dir::{DirectoryLock, PrivateDir, read_regular_file};

use braid_rt::{Clock, Duration, Rng, Runtime, TcpListener};
use braid_types::Timestamp;
use std::{
    future::poll_fn,
    io,
    net::SocketAddr,
    path::Path,
    pin::pin,
    task::Poll,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{fs, net, runtime};
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt};

/// Owns the production worker threads, I/O driver and timer driver.
pub struct Executor {
    inner: runtime::Runtime,
    handle: TokioRuntime,
}

impl Executor {
    /// Starts a multi-threaded executor with I/O and timers enabled.
    pub fn new() -> io::Result<Self> {
        let inner = runtime::Builder::new_multi_thread().enable_all().build()?;
        let handle = TokioRuntime {
            inner: inner.handle().clone(),
            origin: Instant::now(),
        };
        Ok(Self { inner, handle })
    }

    /// Returns a runtime port handle that does not keep the executor alive.
    pub fn handle(&self) -> TokioRuntime {
        self.handle.clone()
    }

    /// Runs the root future. Call from synchronous code, outside any async
    /// executor context.
    pub fn block_on<F: Future>(&self, root: F) -> F::Output {
        self.inner.block_on(root)
    }
}

/// Cloneable production runtime port. Poll timer and I/O futures on the
/// owning [`Executor`], either in its root future or on its workers.
#[derive(Clone)]
pub struct TokioRuntime {
    inner: runtime::Handle,
    origin: Instant,
}

impl Clock for TokioRuntime {
    fn now(&self) -> Timestamp {
        unix_timestamp(SystemTime::now())
    }

    fn monotonic_micros(&self) -> u64 {
        self.origin
            .elapsed()
            .as_micros()
            .try_into()
            .unwrap_or(u64::MAX)
    }
}

fn unix_timestamp(time: SystemTime) -> Timestamp {
    // Duration tops out at u64 seconds, so either sign fits in i128 nanos.
    let nanos = match time.duration_since(UNIX_EPOCH) {
        Ok(since) => since.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    };
    let micros = nanos.div_euclid(1_000);
    Timestamp::from_unix_micros(micros.clamp(i64::MIN.into(), i64::MAX.into()) as i64)
}

impl Rng for TokioRuntime {
    fn fill_bytes(&self, bytes: &mut [u8]) -> io::Result<()> {
        getrandom::fill(bytes).map_err(io::Error::other)
    }
}

/// A registered Unix termination signal. Register from inside the executor
/// before startup work so a signal received during startup remains pending.
#[cfg(unix)]
pub struct Termination(tokio::signal::unix::Signal);

#[cfg(unix)]
impl Termination {
    /// Registers for SIGTERM, overriding the process's default disposition.
    pub fn register() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        signal(SignalKind::terminate()).map(Self)
    }

    /// Resolves on the first observed termination request.
    pub async fn wait(&mut self) {
        self.0.recv().await;
    }
}

impl Runtime for TokioRuntime {
    type File = TokioFile;
    type TcpStream = Compat<net::TcpStream>;
    type TcpListener = TokioListener;

    fn spawn_detached(&self, task: impl Future<Output = ()> + Send + 'static) {
        drop(self.inner.spawn(task));
    }

    async fn sleep(&self, duration: Duration) {
        // Bound individual timers so even durations beyond the platform's
        // Instant range do not overflow or shorten the requested sleep.
        const MAX_TIMER: Duration = Duration::from_secs(86_400);
        let start = Instant::now();
        loop {
            let remaining = duration.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return;
            }
            let mut timer = pin!(tokio::time::sleep(remaining.min(MAX_TIMER)));
            poll_fn(|cx| {
                // Tokio wakes at timer-wheel resolution. Check the original
                // deadline when work wakes the task before the timer does.
                if start.elapsed() >= duration {
                    Poll::Ready(())
                } else {
                    timer.as_mut().poll(cx)
                }
            })
            .await;
        }
    }

    async fn open_file(&self, path: &Path) -> io::Result<Self::File> {
        TokioFile::open(path).await
    }

    async fn create_file(&self, path: &Path) -> io::Result<Self::File> {
        TokioFile::create_new(path).await
    }

    async fn file_len(&self, path: &Path) -> io::Result<u64> {
        Ok(fs::metadata(path).await?.len())
    }

    async fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        fs::create_dir_all(path).await
    }

    async fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path).await
    }

    async fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to).await
    }

    async fn sync_dir(&self, path: &Path) -> io::Result<()> {
        #[cfg(unix)]
        {
            // Require a directory at open time, not a separate path check.
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY)
                .open(path)
                .await?
                .sync_all()
                .await
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "directory sync is unavailable",
            ))
        }
    }

    async fn listen_tcp(&self, address: SocketAddr) -> io::Result<Self::TcpListener> {
        Ok(TokioListener(net::TcpListener::bind(address).await?))
    }

    async fn connect_tcp(&self, address: SocketAddr) -> io::Result<Self::TcpStream> {
        Ok(net::TcpStream::connect(address).await?.compat())
    }
}

/// TCP listener bound by the production runtime.
pub struct TokioListener(net::TcpListener);

impl TcpListener for TokioListener {
    type Stream = Compat<net::TcpStream>;

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }

    async fn accept(&mut self) -> io::Result<(Self::Stream, SocketAddr)> {
        let (stream, peer) = self.0.accept().await?;
        Ok((stream.compat(), peer))
    }
}
