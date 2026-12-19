//! Runtime ports used by the async shell. Adapters own scheduling, clocks,
//! entropy, files and sockets. In-process channels use ordinary Rust wakers
//! and do not require a particular executor.

// D2: the runtime boundary owns ambient I/O.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

mod handles;
mod task;
mod time;

pub mod broadcast;
#[cfg(feature = "conformance")]
pub mod conformance;
pub mod mpsc;

pub use crate::handles::{File, TcpListener};
pub use crate::task::{JoinError, JoinHandle};
pub use crate::time::{Clock, Elapsed};
pub use core::time::Duration;
pub use futures_channel::oneshot;
pub use futures_io::{AsyncRead, AsyncSeek, AsyncWrite};

use std::{io, net::SocketAddr, path::Path};

/// Injected source of random bytes.
pub trait Rng: Send + Sync {
    /// Fills the entire buffer on success. The caller must discard the buffer
    /// on error. Production must use an OS-backed CSPRNG; simulation may use
    /// seeded bytes. Neither path may silently substitute weaker entropy.
    fn fill_bytes(&self, bytes: &mut [u8]) -> io::Result<()>;
}

/// Runtime used by shell code, implemented by the live and simulated executors.
///
/// Handles and pending operations can move between worker threads. A simulator
/// may still poll every task on one thread. This trait is intended for static
/// dispatch so adapters can return their own futures without mandatory boxing.
///
/// A shell operation can spawn owned I/O work on either implementation.
/// This example assumes the staging file and its final name share a directory.
///
/// ```
/// use braid_rt::{File, JoinHandle, Runtime};
/// use std::{io, path::PathBuf};
///
/// fn promote<R: Runtime>(
///     rt: R,
///     staged: R::File,
///     directory: PathBuf,
/// ) -> JoinHandle<io::Result<()>> {
///     let worker = rt.clone();
///     rt.spawn(async move {
///         let mut staged = staged;
///         staged.sync_all().await?;
///         drop(staged);
///         worker.rename(&directory.join("pending"), &directory.join("ready")).await?;
///         worker.sync_dir(&directory).await
///     })
/// }
/// ```
pub trait Runtime: Clock + Rng + Clone + Send + Sync + 'static {
    /// An open file in this runtime.
    type File: File;

    /// A connected TCP byte stream.
    type TcpStream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    /// A TCP listener that accepts this runtime's streams.
    type TcpListener: TcpListener<Stream = Self::TcpStream>;

    /// Schedules a task independently of the caller. The executor owns the
    /// task until completion or shutdown.
    fn spawn_detached(&self, task: impl Future<Output = ()> + Send + 'static);

    /// Schedules a task and returns its typed completion handle. Dropping the
    /// handle detaches the task rather than cancelling it.
    fn spawn<T: Send + 'static>(
        &self,
        task: impl Future<Output = T> + Send + 'static,
    ) -> JoinHandle<T> {
        let (task, handle) = task::with_join(task);
        self.spawn_detached(task);
        handle
    }

    /// Waits for at least `duration` on the monotonic clock, measured from the
    /// first poll. Zero is immediately ready. Dropping the future cancels the
    /// wait and must not leave a live timer that wakes the caller later.
    fn sleep(&self, duration: Duration) -> impl Future<Output = ()> + Send;

    /// Races work against a monotonic deadline starting at the first poll.
    /// The deadline wins when both are ready, including a zero timeout.
    /// Timing out drops the work future; it cannot undo work an adapter has
    /// already submitted or preempt a poll that is running.
    fn timeout<T>(
        &self,
        duration: Duration,
        work: impl Future<Output = T> + Send,
    ) -> impl Future<Output = Result<T, Elapsed>> + Send {
        time::race(self.sleep(duration), work)
    }

    /// Opens an existing file for reading without changing it.
    fn open_file(&self, path: &Path) -> impl Future<Output = io::Result<Self::File>> + Send;

    /// Opens a new file for writing. The creation is exclusive: if the path
    /// already exists (including as a symlink), fail without modifying it.
    fn create_file(&self, path: &Path) -> impl Future<Output = io::Result<Self::File>> + Send;

    /// Reads the length of a file without reading its contents.
    fn file_len(&self, path: &Path) -> impl Future<Output = io::Result<u64>> + Send;

    /// Creates a directory and any missing parents. Existing directories are
    /// accepted. This operation is not atomic across a path's components.
    fn create_dir_all(&self, path: &Path) -> impl Future<Output = io::Result<()>> + Send;

    /// Removes a file path. This does not make the directory entry durable.
    fn remove_file(&self, path: &Path) -> impl Future<Output = io::Result<()>> + Send;

    /// Moves a file atomically on the same filesystem, replacing an existing
    /// destination file. Never fall back to copy-and-delete. A successful move
    /// does not sync file data or directory entries.
    fn rename(&self, from: &Path, to: &Path) -> impl Future<Output = io::Result<()>> + Send;

    /// Syncs directory entries to durable storage, or returns an error if that
    /// cannot be done. For a durable rename, sync the file before the move and
    /// sync both affected parent directories after it (once if they coincide).
    fn sync_dir(&self, path: &Path) -> impl Future<Output = io::Result<()>> + Send;

    /// Binds a TCP listener, allowing port zero for an OS- or simulator-selected port.
    fn listen_tcp(
        &self,
        address: SocketAddr,
    ) -> impl Future<Output = io::Result<Self::TcpListener>> + Send;

    /// Dials exactly the supplied address, with no DNS lookup or fallback.
    /// Outbound policy lives in `braid-net::Outbound`; only its adapter may use
    /// this port for client connections, after checking the pinned address.
    fn connect_tcp(
        &self,
        address: SocketAddr,
    ) -> impl Future<Output = io::Result<Self::TcpStream>> + Send;
}
