//! Runs tasks deterministically with virtual time and fault injection for simulated I/O.
//!
//! Keep [`Simulation`] in the test harness and give [`SimRuntime`] to the shell.
//! Drive one scheduler step at a time to check invariants or inject faults at
//! exact boundaries. For example, start an async entry with `rt.spawn(entry)`
//! and step until `Step::Complete`, checking for a stall or a step limit.
//! Replay requires the same seed, entry and harness decisions, with no real
//! I/O or wakeups from outside the simulated thread.
//!
//! File namespace mutations and syncs yield before taking effect, so a
//! caller's consecutive write, sync, rename and directory sync can be
//! interrupted at each durability boundary. In-memory handle operations can
//! complete in one poll, as can socket sends with a writable peer.

// D2: the simulator implements the runtime ports.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

mod disk;
mod net;
mod scheduler;
mod time;

pub use disk::SimFile;
pub use net::{SimListener, SimStream, SocketFault};
pub use scheduler::{Simulation, Step};

use braid_rt::{Clock, Duration, Rng, Runtime};
use braid_types::Timestamp;
use scheduler::State;
use std::{
    future::poll_fn,
    io,
    net::SocketAddr,
    path::Path,
    sync::{Mutex, Weak},
    task::Poll,
};

/// A shell's handle to the current simulated process. It does not own the
/// executor. After shutdown or restart, its I/O operations fail and spawned
/// tasks are discarded. Its clock reads the origin. Pending operations from
/// that process cannot resume on the executor.
#[derive(Clone)]
pub struct SimRuntime {
    host: Weak<Mutex<State>>,
    generation: u64,
}

impl SimRuntime {
    fn access<T>(&self, f: impl FnOnce(&mut State) -> T) -> Option<T> {
        let host = self.host.upgrade()?;
        let mut state = host.lock().unwrap();
        (state.generation == self.generation).then(|| f(&mut state))
    }

    fn io<T>(&self, f: impl FnOnce(&mut State) -> io::Result<T>) -> io::Result<T> {
        self.access(f)
            .unwrap_or_else(|| Err(io::Error::other("simulated process stopped")))
    }
}

impl Clock for SimRuntime {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_micros(self.access(|state| state.wall_micros()).unwrap_or_default())
    }

    fn monotonic_micros(&self) -> u64 {
        self.access(|state| u64::try_from(state.now.as_micros()).unwrap_or(u64::MAX))
            .unwrap_or_default()
    }
}

impl Rng for SimRuntime {
    fn fill_bytes(&self, bytes: &mut [u8]) -> io::Result<()> {
        self.io(|state| {
            for chunk in bytes.chunks_mut(8) {
                chunk.copy_from_slice(&state.entropy.next().to_le_bytes()[..chunk.len()]);
            }
            Ok(())
        })
    }
}

impl Runtime for SimRuntime {
    type File = SimFile;
    type TcpStream = SimStream;
    type TcpListener = SimListener;

    fn spawn_detached(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut task = Some(task);
        self.access(|state| state.process.spawn(self.clone(), task.take().unwrap()));
        // A rejected future drops outside the state lock.
    }

    async fn sleep(&self, duration: Duration) {
        time::Sleep::new(self.clone(), duration).await;
    }

    async fn open_file(&self, path: &Path) -> io::Result<SimFile> {
        self.io(|state| state.process.disk.open(self.clone(), path))
    }

    async fn create_file(&self, path: &Path) -> io::Result<SimFile> {
        yield_once().await;
        self.io(|state| state.process.disk.create(self.clone(), path))
    }

    async fn file_len(&self, path: &Path) -> io::Result<u64> {
        self.io(|state| state.process.disk.len(path))
    }

    async fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        yield_once().await;
        self.io(|state| state.process.disk.mkdir(path))
    }

    async fn remove_file(&self, path: &Path) -> io::Result<()> {
        yield_once().await;
        self.io(|state| state.process.disk.remove(path))
    }

    async fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        yield_once().await;
        self.io(|state| state.process.disk.rename(from, to))
    }

    async fn sync_dir(&self, path: &Path) -> io::Result<()> {
        yield_once().await;
        self.io(|state| state.process.disk.sync_dir(path))
    }

    async fn listen_tcp(&self, address: SocketAddr) -> io::Result<SimListener> {
        self.io(|state| state.process.network.listen(self.clone(), address))
    }

    async fn connect_tcp(&self, address: SocketAddr) -> io::Result<SimStream> {
        net::connect(self, address)
    }
}

async fn yield_once() {
    let mut yielded = false;
    poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            Poll::Ready(())
        } else {
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}
