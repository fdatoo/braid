# Deterministic simulation

Run `cargo xtask sim --seed 42` from the workspace root. The same revision
and seed regenerate the same actions and executor schedule. The command
prints the trace fingerprint and delivery counts or exits nonzero with
the seed, failed check and minimized actions.

The command runs two workloads independently on `rt-sim` with `MemDb` and
`MemoryBlobStore`.

- The adapter smoke workload updates instance settings, inspects audit rows,
  writes a blob and dispatches committed events through `braid-outbox`.
  It restarts once after checkpointing and again between a commit and its
  delivery, checking both resumption and delivery without a wake.
- The shell workload provisions an admin and a member with real session
  rows and credentials minted using the simulated runtime. Before and
  after restart it schedules the same mix of six client requests in seeded
  orders: both own cookies, both crossed selector/bearer pairs, an anonymous
  request and a request over the health route's body cap. It calls
  `authenticate_web_session` on the current database for each supplied
  cookie. Accepted snapshots supply the actor and principal to the
  production `GET /healthz` entry in `ROUTES`, using injected `Services`.
  Rejected cookies stop before dispatch, even though health is public.
  Each phase also dispatches `GET /api/v1/account/sessions` for both
  accounts with their own verified cookies, a `web_session` selector and a
  page request. The checker decodes each response and requires exactly the
  requester's own session, marked current, with no foreign session ID or
  cookie secret in the body.

The shell workload derives private account canaries from the verifier's
actual `User` snapshots after checking their fixture owners, and registers
each session ID as a canary for its owner. Each request checks any later
snapshot and the actual response JSON against the client fixture's
independently known viewer. Health is public and does not return account
data, while the session list is a private account route. This checks the
available credential and dispatch boundaries, not an HTTP transport
adapter. The account and session grants are fixtures at the DB boundary,
and the subscriber's handler forwards their committed events to the
simulator sink. Password and two-factor sign-in with crashes (BRA-58)
still needs a separate workload.

## Write a workload

`Seed::new(seed)` gives a generator with `next_u64()` for making choices in
`Vec<Action<Operation>>`. Keep generation independent of handler results,
the scheduler and the shell's own injected entropy. For example:

```rust
use braid_sim::{Action, Fault, example::{Operation, Smoke}, run};

let seed = 42;
let actions = [
    // Deliver the fixture's token rotation and admin claim.
    Action::Operation(Operation::Dispatch),
    Action::Poll,
    Action::Operation(Operation::Dispatch),
    Action::Poll,
    Action::Fault(Fault::WallJump(1_000_000)),
    Action::Operation(Operation::Settings { sample: 1, expect_failure: false }),
    Action::Poll,
    Action::Fault(Fault::Restart),
    Action::Operation(Operation::Dispatch),
];
let report = run(seed, &actions, Smoke::default).unwrap();
assert_eq!(report.delivered().len(), 3);
assert_eq!(report.delivered()[2].get(), 3);
```

`Scenario::boot` is where a new workload mounts the real shell with the
provided runtime, database and blob ports. Keep process-local state in the
runtime tasks or replace it on boot. Keep fixture identities and client
observations in the harness. `Scenario::submit` starts one operation; the
driver controls polling. Use a `Poll` action between submissions to put a
fault at a specific boundary, or submit multiple operations before polling
to let the seeded scheduler choose between them. Use the provided runtime,
not external threads, real clocks, sockets, or files.

Connect the real outbox consumer to `Process::send_event` for the trusted
internal stream. The transport can drop, delay, duplicate or reorder that
message. Delays are measured in driver steps rather than wall time. The
transport sits outside the process, so in-flight messages survive restart.
The driver verifies the exact row existed at send time. At receipt it hands
the full event to the external client's `Scenario::receive_event` hook and
only then records it in `Report::received_events`. It also monitors the
committed log independently after every step and, at quiescence, requires
at least one receipt or explicit drop for every committed row.
It does not prune history. Supply a finite workload that lets its tasks
complete. During the final drain, transport arrivals can wake otherwise
stalled tasks. If no other messages remain, a held reorder tail is released
even when a task is waiting for it. Tasks still blocked with no wakeups
after the transport drains fail the run.

For user-facing isolation, register distinct canaries under fixture owners
before issuing requests. Call `Process::observe_response` with each client's
actual response bytes, including headers, and the independently known
viewer. The checker rejects another owner's canary, including in anonymous
responses. It detects registered byte values, not every possible leak:
register encodings the response uses and add scenario-specific checks for
missing versus invisible resource equivalence and other indirect disclosure.
The adapter smoke workload has no route responses; the checker itself has
positive and negative regression tests.

Use `Scenario::safety` for additional step checks and `Scenario::quiescent`
for scenario-specific completion checks. A `Violation` names a check and its
affected subject. Keep those stable when unrelated actions disappear:
shrinking deletes action ranges, replays each candidate from fresh storage
and keeps a deletion only if both fields still match. `Failure::minimal()`
is the reduced stream; pass it to `run` with the original seed and the
same scenario factory.
