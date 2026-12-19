use crate::{
    SimRuntime,
    disk::Disk,
    net::{Network, SocketFault},
    time::{Alarm, Alarms},
};
use braid_rt::{Duration, Runtime};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    marker::PhantomData,
    pin::Pin,
    rc::Rc,
    sync::{Arc, Mutex},
    task::{Context, Wake, Waker},
};

/// The single-threaded driver for a simulated process.
pub struct Simulation {
    host: Arc<Mutex<State>>,
    schedule: Seed,
    trace: String,
    // Shell handles are Send + Sync, but the driver stays on its owner thread.
    _local: PhantomData<Rc<()>>,
}

/// The outcome of one simulator step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    /// One task was polled, until it yielded or completed.
    Polled,
    /// No tasks were runnable. The clock advanced and all events due then fired.
    AdvancedTime,
    /// No tasks or alarms remain.
    Complete,
    /// There are pending tasks, but no ready tasks or future alarms.
    Stalled,
}

impl Simulation {
    /// Starts at the Unix epoch with empty storage and no tasks.
    pub fn new(seed: u64) -> Self {
        Self {
            host: Arc::new(Mutex::new(State {
                generation: 0,
                now: Duration::ZERO,
                wall_offset: 0,
                entropy: Seed(seed ^ 0xd1b5_4a32_d192_ed03),
                process: Process::default(),
            })),
            schedule: Seed(seed),
            trace: String::new(),
            _local: PhantomData,
        }
    }

    /// Returns a runtime for the current process.
    pub fn runtime(&self) -> SimRuntime {
        SimRuntime {
            host: Arc::downgrade(&self.host),
            generation: self.host.lock().unwrap().generation,
        }
    }

    /// Takes one step. Runnable tasks always take precedence over advancing
    /// time. A self-waking task re-enters the pool for the next seeded choice.
    pub fn step(&mut self) -> Step {
        let (id, mut task) = {
            let mut state = self.host.lock().unwrap();
            let process = &mut state.process;
            if process.ready.is_empty() {
                return advance(&mut self.trace, state);
            }
            let index = (self.schedule.next() % process.ready.len() as u64) as usize;
            // Ready IDs refer to live tasks. Only the driver takes their slots.
            let id = *process.ready.iter().nth(index).unwrap();
            process.ready.remove(&id);
            (id, process.tasks.get_mut(&id).unwrap().take().unwrap())
        };
        let pending = task
            .future
            .as_mut()
            .poll(&mut Context::from_waker(&task.waker))
            .is_pending();
        let mut state = self.host.lock().unwrap();
        writeln!(
            self.trace,
            "{} poll {id} {}",
            state.now.as_nanos(),
            u8::from(pending)
        )
        .unwrap();
        let process = &mut state.process;
        if pending {
            process.tasks.insert(id, Some(task));
        } else {
            process.tasks.remove(&id);
            process.ready.remove(&id);
        }
        // A completed future may still drop a timer, socket, or channel.
        drop(state);
        Step::Polled
    }

    /// Adds signed microseconds to wall time without changing any deadlines.
    pub fn jump_wall(&mut self, micros: i64) {
        let mut state = self.host.lock().unwrap();
        state.wall_offset = state.wall_offset.saturating_add(i128::from(micros));
        writeln!(self.trace, "{} wall {micros}", state.now.as_nanos()).unwrap();
    }

    /// The next nonempty write on a writable file changes at most the given
    /// prefix in the volatile file and returns an I/O error.
    pub fn tear_next_write(&mut self, bytes: usize) {
        let mut state = self.host.lock().unwrap();
        state.process.disk.tear = Some(bytes);
        writeln!(self.trace, "{} tear {bytes}", state.now.as_nanos()).unwrap();
    }

    /// Makes the next file or directory sync fail without changing durability.
    pub fn fail_next_sync(&mut self) {
        let mut state = self.host.lock().unwrap();
        state.process.disk.fail_sync = true;
        writeln!(self.trace, "{} fail_sync", state.now.as_nanos()).unwrap();
    }

    /// Queues a fault for the next nonempty socket write that has an open peer.
    /// Multiple requests before a write replace the previously queued fault.
    pub fn fault_next_write(&mut self, fault: SocketFault) {
        let mut state = self.host.lock().unwrap();
        state.process.network.fault = Some(fault);
        match fault {
            SocketFault::Drop => writeln!(self.trace, "{} socket drop", state.now.as_nanos()),
            SocketFault::Duplicate => {
                writeln!(self.trace, "{} socket duplicate", state.now.as_nanos())
            }
            SocketFault::Delay(delay) => {
                writeln!(
                    self.trace,
                    "{} socket delay {}",
                    state.now.as_nanos(),
                    delay.as_nanos()
                )
            }
        }
        .unwrap();
    }

    /// Drops the old process before invoking a new entry. Only synced storage
    /// survives. The harness retains its clocks, seed streams and trace.
    /// Any memory passed to the new entry belongs to the harness, not the process.
    pub fn crash_and_restart<F>(&mut self, entry: impl FnOnce(SimRuntime) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let old = {
            let mut state = self.host.lock().unwrap();
            state.generation += 1;
            let mut old = std::mem::take(&mut state.process);
            state.process.disk = std::mem::take(&mut old.disk).recover();
            writeln!(
                self.trace,
                "{} crash {}",
                state.now.as_nanos(),
                state.generation
            )
            .unwrap();
            old
        };
        drop(old);
        let rt = self.runtime();
        rt.spawn_detached(entry(rt.clone()));
    }

    /// The poll, time and fault trace. Times are virtual nanoseconds.
    pub fn trace(&self) -> &str {
        &self.trace
    }

    /// A stable, noncryptographic FNV-1a fingerprint of the trace bytes.
    pub fn trace_hash(&self) -> u64 {
        self.trace
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            })
    }
}

fn advance(trace: &mut String, mut state: std::sync::MutexGuard<'_, State>) -> Step {
    let Some(now) = state.process.alarms.next() else {
        return if state.process.tasks.is_empty() {
            Step::Complete
        } else {
            Step::Stalled
        };
    };
    state.now = now;
    writeln!(trace, "{} advance", now.as_nanos()).unwrap();
    let process = &mut state.process;
    let mut wake = Vec::new();
    while let Some((key, alarm)) = process.alarms.pop_due(now) {
        match alarm {
            Alarm::Sleep(waker) => wake.push(waker),
            Alarm::Packet { pipe, bytes } => wake.extend(process.network.deliver(pipe, key, bytes)),
        }
    }
    drop(state);
    for waker in wake {
        waker.wake();
    }
    Step::AdvancedTime
}

pub(crate) struct State {
    pub generation: u64,
    pub now: Duration,
    pub entropy: Seed,
    pub process: Process,
    wall_offset: i128,
}

impl State {
    pub fn wall_micros(&self) -> i64 {
        let micros = self
            .wall_offset
            .saturating_add(self.now.as_micros() as i128);
        micros.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }
}

#[derive(Default)]
pub(crate) struct Process {
    tasks: BTreeMap<u64, Option<Task>>,
    ready: BTreeSet<u64>,
    next_task: u64,
    pub alarms: Alarms,
    pub disk: Disk,
    pub network: Network,
}

impl Process {
    pub fn spawn(&mut self, rt: SimRuntime, future: impl Future<Output = ()> + Send + 'static) {
        let id = self.next_task;
        self.next_task += 1;
        let waker = Waker::from(Arc::new(Signal { rt, id }));
        self.tasks.insert(
            id,
            Some(Task {
                future: Box::pin(future),
                waker,
            }),
        );
        self.ready.insert(id);
    }
}

struct Task {
    future: Pin<Box<dyn Future<Output = ()> + Send>>,
    waker: Waker,
}

struct Signal {
    rt: SimRuntime,
    id: u64,
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.rt.access(|state| {
            if state.process.tasks.contains_key(&self.id) {
                state.process.ready.insert(self.id);
            }
        });
    }
}

pub(crate) struct Seed(u64);

impl Seed {
    // SplitMix64, with separate streams for scheduling and shell entropy.
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }
}
