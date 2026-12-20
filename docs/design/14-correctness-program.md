# Correctness program

Six kinds of test carry the design, each matched to the failure it is best at finding. They are built before or with the feature they cover, never after, and the ledger is their backlog.

| Kind | Tag | What it does in Braid | Runs |
| --- | --- | --- | --- |
| Deterministic simulation | DST | Runs the whole server, several runners and synthetic clients in one thread from a seed, with virtual time and injected faults | Every change (fixed seeds plus fresh ones), and continuously on a soak machine |
| Property tests | PBT | Generated inputs against a reference model: the in-memory backend, the authz table, the landing rule and evidence model | Every change |
| Model checking | TLA+ | `spec/Queue.tla` and broken variants, checked with TLC | Every change to the spec or to `braid-queue` |
| Differential tests | DIFF | The same operations through Braid and stock git, results compared | Every change, against several git versions |
| Adversarial fixtures | ADV | Hostile inputs: bad objects, traversal archives, XSS corpus, forged IDs, every token on every route | Every change |
| Load tests | LOAD | Benchmarks with fixed budgets | Every change on the constrained profile, nightly on the reference profile |

## The simulator

`braid-sim` composes the real cores and the real shell with `rt-sim`, the in-memory database, an in-memory blob store, a fake sandbox that runs scripted jobs, a scripted `ObjectCheck`, a fake resolver and a fake agent. Nothing in the simulated system reads a real clock, socket or disk.

- **Workloads** are generated from the seed: people and agents pushing, opening and stacking pull requests, reviewing, enabling auto-merge, jumping and pausing the queue, editing policy, starting and stopping sessions, revoking access, running GC and maintenance.
- **Faults** are injected between any two operations: process crash and restart, torn blob writes, database transaction failure, dropped, delayed, duplicated and reordered messages between server and runners, runner death, clock jumps, resolver answers that change between check and connect, a paused background worker, a feature flag flipped mid-run (OP-6).
- **Checkers** run after every step. Safety: the ledger’s invariants as executable predicates, for example every protected-branch ref log entry has cause `queue_merge` or `emergency_merge` and satisfies the merge assertions; every ref’s objects are reachable; no response contains another repository’s data; no stored secret appears in any outgoing byte. Liveness, checked at quiescence: every job ended exactly once, every queue entry merged or was ejected with a reason, every outbox row was delivered or recorded as dropped.
- **Reproduction.** A failure prints its seed. The same seed replays the same schedule, and a shrinker reduces the workload.

The SQLite backend cannot run inside `rt-sim` byte for byte, so it gets its own crash testing: the conformance suite runs against real SQLite through a fault-injecting VFS that fails or tears writes and fsyncs at chosen points, then reopens the database and compares it with the reference model.

## Database conformance suite

One suite, written against the `Db` trait, run against every backend. It has two parts. Property tests generate operation sequences and compare every result with the in-memory reference. Concurrency tests run generated interleavings and check linearizability per ref and atomicity per operation. A backend is supported when it passes, and Postgres later joins by passing it.

## Differential tests against git

- **Refs.** Random ref transactions through Braid and through `git update-ref --stdin` on a reftable repository. `for-each-ref` output must match.
- **Push.** Real `git push` from several git versions against Braid and against stock `git receive-pack`, with the same resulting refs, objects and status lines. This includes atomic pushes, deletes, thin packs, shallow sources and push options.
- **Fetch.** Real `git clone` and `git fetch` (full, shallow, partial, incremental) from Braid. The resulting object set and refs must equal a clone from stock git.
- **Object checks.** git’s known-bad object corpus through `git fsck` and gix-fsck. Both verdicts are recorded, which is the evidence needed to drop the subprocess later.
- **Merge, diff, blame.** Braid’s results against `git merge-tree`, `git diff` and `git blame` on generated histories.
- **Repack and GC.** Object sets before and after.
- **Search.** Random queries against `git grep` on the same commit.

## Adversarial suites

Each is a corpus plus a harness, grown from the ledger: hostile job specs for the sandbox, the escape canaries, ref and branch names with leading dashes and control characters, push options containing every delimiter, symlink fixtures against every API that writes repository content, traversal and bomb archives for import and cache restore, the markdown and filename XSS corpus, parser fuzzing under a time and memory budget, and the full route replay with every credential type presented every way.

Two suites run against the release artifacts instead of the source tree: the auth suite against the published container image with default settings (WH-10), and an SSH audit of the built-in server’s offered algorithms (RS-7).

## Build-time checks

Some ledger rows are closed by making the mistake impossible to compile or merge:

- Routes without a declared action and loader do not compile.
- By-ID loaders for repository-owned objects do not exist in the trait.
- Feature flag decisions take a declared `Flag` and an immutable `FlagSnapshot`. Load one snapshot at the start of each flag-dependent request or core step. The registry records each flag's name, default, owner and removal milestone. String-keyed storage fixtures are available only to conformance builds.
- The runtime lints ban ambient time, randomness, sockets, files and HTTP clients outside their crates.
- A lint bans options that disable TLS verification and non-constant-time comparison of secrets.
- The front-end lint bans raw-HTML sinks.
- Dependency advisories fail the build, including the sandbox engine and the SSH library.
- `ledger/` maps every row to test IDs, and CI fails on a row with no test and no waiver.

## Security process

A `SECURITY.md`, private advisory reporting and a stated response time exist from the first public commit (AD-13). Every security fix lands with a test for the whole class and a new ledger row (AD-8). A monthly pass adds new advisories from Gitea, Forgejo, Gogs and GitLab to the ledger.
