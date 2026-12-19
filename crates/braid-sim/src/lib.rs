#![doc = include_str!("../README.md")]

pub mod example;
mod observations;
mod seed;
pub mod shell;

pub use observations::MessageFault;
pub use seed::Seed;

use braid_blob::MemoryBlobStore;
use braid_db::{Db, OutboxEvent, OutboxSeq, Page, PageLimit, PageRequest};
use braid_db_mem::MemDb;
use braid_types::UserId;
use observations::{Responses, Transport};
use rt_sim::{SimRuntime, Simulation, Step};
use std::{
    collections::BTreeSet,
    fmt::{self, Debug, Write as _},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

/// An operation, fault injection, or single seeded executor step.
#[derive(Clone, Debug)]
pub enum Action<O> {
    /// Submit an operation to the running shell.
    Operation(O),
    /// Inject a fault at a boundary before the next action.
    Fault(Fault),
    /// Poll one runnable task or advance to the next runtime alarm.
    Poll,
}

/// Faults are injected only by the driver, never by a handler.
#[derive(Clone, Copy, Debug)]
pub enum Fault {
    /// Stop the old process, recover storage and boot with a fresh runtime.
    Restart,
    /// Abort the next otherwise-successful database transaction.
    Transaction,
    /// Fail one blob put after reading a prefix without publishing it.
    TornBlob,
    /// Alter the next message sent through [`Process::send_event`].
    Message(MessageFault),
    /// Step the wall clock by signed microseconds, without moving deadlines.
    WallJump(i64),
}

/// Ports and observation hooks for the current process. Use fresh handles on
/// every boot. The harness retains the durable blobs and external clients.
#[derive(Clone)]
pub struct Process {
    /// The current process's virtual runtime and clock.
    pub runtime: SimRuntime,
    /// The current process's database.
    pub db: MemDb,
    /// The in-memory durable blob store.
    pub blobs: MemoryBlobStore,
    transport: Arc<Mutex<Transport>>,
    responses: Arc<Mutex<Responses>>,
}

impl Process {
    /// Queue a row from an internal outbox consumer for the simulated client.
    /// This is the sending boundary, not proof of receipt or a user-facing
    /// authorization decision.
    pub fn send_event(&self, event: OutboxEvent) {
        // Check at send, not at the end of the poll: an early send and the
        // subsequent commit might otherwise appear to be in the right order.
        let page = outbox_page(&self.db, OutboxSeq::new(event.seq.get() - 1), 1);
        let mut transport = self.transport.lock().unwrap();
        match page {
            Ok(page) if page.items.first() == Some(&event) => transport.send(event),
            result => {
                transport.bad_send.get_or_insert_with(|| {
                    result.err().unwrap_or_else(|| {
                        Violation::new(
                            "outbox-uncommitted",
                            format!("sequence {}", event.seq.get()),
                        )
                    })
                });
            }
        }
    }

    /// Register a nonempty marker for an account's private fixture data before
    /// issuing requests. Register each encoding that the fixture can appear in.
    /// `label` identifies the fixture in diagnostics without printing its bytes.
    pub fn private_canary(&self, owner: UserId, label: &'static str, marker: &[u8]) {
        self.responses
            .lock()
            .unwrap()
            .register(owner, label, marker);
    }

    /// Inspect response bytes at the client boundary against private canaries.
    /// Supply the authenticated observer independently of the response, using
    /// `None` for anonymous clients. Include headers and the complete body,
    /// with any streaming chunks reassembled.
    pub fn observe_response(&self, viewer: Option<UserId>, bytes: &[u8]) {
        self.responses.lock().unwrap().observe(viewer, bytes);
    }
}

/// Connects generated operations to the actual shell under test. The factory
/// passed to [`run`] creates a fresh scenario for every replay. State on the
/// scenario represents the harness, not state that should die with the process.
pub trait Scenario {
    /// Generated input. Debug output is part of the reproducer; use fixtures,
    /// not real credentials.
    type Operation: Clone + Debug;

    /// Mount handlers, start process tasks and replace any old process handles.
    /// Called on initial startup and after every restart.
    fn boot(&mut self, _process: &Process) -> Check {
        Ok(())
    }

    /// Submit an operation without driving the executor. Use the runtime to
    /// spawn work, and observe replies from the simulated client side.
    fn submit(&mut self, process: &Process, operation: &Self::Operation) -> Check;

    /// Observe a full event at the trusted simulated client's receive boundary.
    /// Called before step safety checks in arrival order, including duplicates.
    /// The client is outside the restarted process.
    fn receive_event(&mut self, _event: &OutboxEvent) -> Check {
        Ok(())
    }

    /// Check scenario invariants after boot, every action and each drain step.
    fn safety(&mut self, _process: &Process) -> Check {
        Ok(())
    }

    /// Check scenario liveness after tasks and message delivery have settled.
    fn quiescent(&mut self, _process: &Process) -> Check {
        Ok(())
    }
}

/// A safety or liveness predicate's result.
pub type Check = Result<(), Violation>;

/// Stable identity of a failing predicate. The shrinker requires the same
/// check and detail, so detail should identify the failing subject without
/// including changing trace positions or unrelated state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    check: &'static str,
    detail: String,
}

impl Violation {
    /// Identifies a failing predicate and its affected subject.
    pub fn new(check: &'static str, detail: impl Into<String>) -> Self {
        Self {
            check,
            detail: detail.into(),
        }
    }

    /// Name of the failing predicate.
    pub fn check(&self) -> &'static str {
        self.check
    }

    /// Detail that distinguishes failures of the same predicate.
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// Evidence from a quiescent run.
#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    trace_hash: u64,
    delivered: Vec<OutboxSeq>,
    received: Vec<OutboxEvent>,
    dropped: Vec<OutboxSeq>,
}

impl Report {
    /// Stable noncryptographic fingerprint of the action and runtime traces.
    pub fn trace_hash(&self) -> u64 {
        self.trace_hash
    }

    /// Observed deliveries in client order, including duplicates.
    pub fn delivered(&self) -> &[OutboxSeq] {
        &self.delivered
    }

    /// Full event payloads accepted by the simulated client, in arrival order.
    pub fn received_events(&self) -> &[OutboxEvent] {
        &self.received
    }

    /// Explicit transport drops in observation order.
    pub fn dropped(&self) -> &[OutboxSeq] {
        &self.dropped
    }
}

/// A failed run and a deterministic deletion-shrunk reproducer.
#[derive(Debug)]
pub struct Failure<O> {
    seed: u64,
    violation: Violation,
    executed: usize,
    minimal: Vec<Action<O>>,
}

impl<O> Failure<O> {
    /// Failure on the original stream, also present on the minimized stream.
    pub fn violation(&self) -> &Violation {
        &self.violation
    }

    /// Number of actions entered before the original run failed.
    pub fn executed(&self) -> usize {
        self.executed
    }

    /// Smaller action stream to replay with the same seed and scenario.
    pub fn minimal(&self) -> &[Action<O>] {
        &self.minimal
    }
}

impl<O: Debug> fmt::Display for Failure<O> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "seed {}: {} after {} actions: {}",
            self.seed, self.violation.check, self.executed, self.violation.detail
        )?;
        write!(
            f,
            "Minimized actions ({}): {:#?}",
            self.minimal.len(),
            self.minimal
        )
    }
}

/// Run an explicit stream with seeded task scheduling. On failure, retry
/// deletions against fresh scenario state and storage using the same seed.
pub fn run<S: Scenario>(
    seed: u64,
    actions: &[Action<S::Operation>],
    make: impl Fn() -> S,
) -> Result<Report, Failure<S::Operation>> {
    let (result, executed) = attempt(seed, actions, &make);
    let violation = match result {
        Ok(report) => return Ok(report),
        Err(violation) => violation,
    };
    let minimal = shrink(actions[..executed].to_vec(), |candidate| {
        attempt(seed, candidate, &make).0.as_ref().err() == Some(&violation)
    });
    Err(Failure {
        seed,
        violation,
        executed,
        minimal,
    })
}

fn shrink<O: Clone>(
    mut actions: Vec<Action<O>>,
    fails: impl Fn(&[Action<O>]) -> bool,
) -> Vec<Action<O>> {
    // Delete large contiguous chunks first. Restart the search after each
    // success; at size one this makes the result single-deletion minimal.
    let mut size = actions.len();
    while size > 0 {
        let mut removed = false;
        for start in (0..actions.len()).step_by(size) {
            let end = (start + size).min(actions.len());
            let candidate = [&actions[..start], &actions[end..]].concat();
            if fails(&candidate) {
                actions = candidate;
                size = size.min(actions.len());
                removed = true;
                break;
            }
        }
        if !removed {
            size /= 2;
        }
    }
    actions
}

fn attempt<S: Scenario>(
    seed: u64,
    actions: &[Action<S::Operation>],
    make: &impl Fn() -> S,
) -> (Result<Report, Violation>, usize) {
    let mut executed = 0;
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut scenario = make();
        let mut driver = Driver::new(seed);
        scenario.boot(&driver.process)?;
        driver.observe_step(&mut scenario)?;
        for action in actions {
            executed += 1;
            driver.apply(&mut scenario, action)?;
            driver.observe_step(&mut scenario)?;
        }
        driver.finish(&mut scenario)
    }))
    .unwrap_or_else(|panic| {
        let detail = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("non-string panic");
        Err(Violation::new("panic", detail))
    });
    (result, executed)
}

struct Driver {
    simulation: Simulation,
    process: Process,
    committed: Vec<OutboxEvent>,
    received: Vec<OutboxEvent>,
    actions: String,
}

impl Driver {
    fn new(seed: u64) -> Self {
        let simulation = Simulation::new(seed);
        let runtime = simulation.runtime();
        let process = Process {
            db: MemDb::new(runtime.clone()),
            runtime,
            blobs: MemoryBlobStore::default(),
            transport: Arc::default(),
            responses: Arc::default(),
        };
        Self {
            simulation,
            process,
            committed: Vec::new(),
            received: Vec::new(),
            actions: String::new(),
        }
    }

    fn apply<S: Scenario>(&mut self, scenario: &mut S, action: &Action<S::Operation>) -> Check {
        writeln!(self.actions, "{action:?}").unwrap();
        self.process.transport.lock().unwrap().step();
        let process = &mut self.process;
        match action {
            Action::Operation(op) => scenario.submit(process, op)?,
            Action::Poll => {
                self.simulation.step();
            }
            Action::Fault(Fault::Restart) => {
                self.simulation
                    .crash_and_restart(|_| std::future::ready(()));
                let runtime = self.simulation.runtime();
                process.db = process
                    .db
                    .crash_and_restart(runtime.clone())
                    .map_err(|err| Violation::new("database-restart", err.to_string()))?;
                process.runtime = runtime;
                scenario.boot(process)?;
            }
            Action::Fault(Fault::Transaction) => process
                .db
                .fail_next_transaction()
                .map_err(|err| Violation::new("database-fault", err.to_string()))?,
            Action::Fault(Fault::TornBlob) => process.blobs.tear_next_write(),
            Action::Fault(Fault::Message(fault)) => {
                process.transport.lock().unwrap().arm(*fault);
            }
            Action::Fault(Fault::WallJump(micros)) => self.simulation.jump_wall(*micros),
        }
        Ok(())
    }

    fn observe_step(&mut self, scenario: &mut impl Scenario) -> Check {
        let rows = committed_rows(&self.process.db)?;
        if !rows.starts_with(&self.committed) {
            return Err(Violation::new(
                "outbox-recovery",
                "previous commit missing or changed",
            ));
        }
        let arrivals = {
            let mut transport = self.process.transport.lock().unwrap();
            if let Some(violation) = transport.bad_send.take() {
                return Err(violation);
            }
            transport.take_arrivals()
        };
        for event in arrivals {
            let committed = rows.binary_search_by_key(&event.seq, |row| row.seq).ok();
            if committed.is_none_or(|index| rows[index] != event) {
                return Err(Violation::new(
                    "outbox-receive",
                    format!("sequence {}", event.seq.get()),
                ));
            }
            scenario.receive_event(&event)?;
            self.received.push(event);
        }
        self.committed = rows;
        self.process.responses.lock().unwrap().check()?;
        scenario.safety(&self.process)
    }

    fn finish(mut self, scenario: &mut impl Scenario) -> Result<Report, Violation> {
        for _ in 0..4096 {
            self.process.transport.lock().unwrap().step();
            let step = self.simulation.step();
            // Sample before receiving: even the last arrival may wake a task
            // and invalidate the runtime's Step::Stalled or Step::Complete.
            let idle = matches!(step, Step::Stalled | Step::Complete)
                && self.process.transport.lock().unwrap().settle_at_idle();
            self.observe_step(scenario)?;
            if !idle {
                continue;
            }
            if step == Step::Stalled {
                return Err(Violation::new(
                    "runtime-stalled",
                    "pending tasks have no wakeups",
                ));
            }
            scenario.quiescent(&self.process)?;
            return self.report();
        }
        Err(Violation::new(
            "step-budget",
            "runtime or transport did not settle",
        ))
    }

    fn report(self) -> Result<Report, Violation> {
        let transport = self.process.transport.lock().unwrap();
        let delivered: Vec<_> = self.received.iter().map(|event| event.seq).collect();
        let accounted: BTreeSet<_> = delivered
            .iter()
            .chain(&transport.dropped)
            .copied()
            .collect();
        if let Some(row) = self
            .committed
            .iter()
            .find(|row| !accounted.contains(&row.seq))
        {
            return Err(Violation::new(
                "outbox-unaccounted",
                format!("sequence {}", row.seq.get()),
            ));
        }
        let trace_hash = self
            .actions
            .bytes()
            .chain(self.simulation.trace().bytes())
            .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
        Ok(Report {
            trace_hash,
            delivered,
            received: self.received,
            dropped: transport.dropped.clone(),
        })
    }
}

fn committed_rows(db: &MemDb) -> Result<Vec<OutboxEvent>, Violation> {
    let mut rows = Vec::new();
    let mut after = None;
    loop {
        let page = outbox_page(db, after, PageLimit::MAX)?;
        let mut prior = after;
        for row in &page.items {
            if Some(row.seq) <= prior {
                return Err(Violation::new(
                    "outbox-order",
                    format!("sequence {}", row.seq.get()),
                ));
            }
            prior = Some(row.seq);
        }
        rows.extend(page.items);
        if page.next.is_none() {
            return Ok(rows);
        }
        if page.next != prior || page.next <= after {
            return Err(Violation::new(
                "outbox-observer",
                "invalid next page cursor",
            ));
        }
        after = page.next;
    }
}

fn outbox_page(
    db: &MemDb,
    after: Option<OutboxSeq>,
    limit: u16,
) -> Result<Page<OutboxEvent, OutboxSeq>, Violation> {
    memory_read(db.read_outbox(PageRequest {
        after,
        limit: PageLimit::new(limit).unwrap(),
    }))
}

fn memory_read<T>(
    read: impl Future<Output = Result<T, braid_db::DbError>>,
) -> Result<T, Violation> {
    // MemDb reads complete in one poll. Observe independently without
    // changing which shell task the seeded scheduler will poll next.
    match pin!(read).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => {
            result.map_err(|err| Violation::new("outbox-observer", err.to_string()))
        }
        Poll::Pending => Err(Violation::new(
            "outbox-observer",
            "memory read unexpectedly suspended",
        )),
    }
}
