---
name: braid-architecture
description: Design, implement, or review Braid Rust boundaries, deterministic cores, runtime ports, storage transactions, authorization, ref updates, and API events. Use when deciding where behavior belongs or what must commit together.
---

# Braid architecture

Start with the assigned operation. Identify the actor and principal, resource parent, decision, atomic write set, observable effects and recovery behavior. For a review, trace the actual call path and point to the location enforcing each invariant.

All source paths below are relative to the repository root, three levels above this file. Find the design under `docs/design/` or in the repository's Braid design document. Read **Fixed decisions and invariants**, **System architecture**, the relevant subsystem section and the assigned row of **Sequencing**. Resolve references by heading or decision ID. Treat the workspace layout as a target and check which crates actually exist. Report conflicting requirements with their sources.

## Place the change

Braid ships one Rust binary with server, runner and CLI roles. A small installation needs one data directory and no external services. Hosted workloads run on Linux. Keep deployment decisions in wiring.

| Boundary | Responsibility | Review question |
| --- | --- | --- |
| Edge | Decode typed HTTP, SSH, Git or runner requests and declare authorization | Can any entry point reach the handler without a checked resource? |
| Shell | Load state, coordinate ports, invoke cores and commit results | What can race between preparation and commit? |
| Core | Synchronous queries or deterministic state transitions such as `step(&mut State, Event) -> Vec<Effect>` | Can the same state and inputs produce a different outcome? |
| Port and adapter | Express a domain operation and implement outside interaction | Can production and simulation exercise the same contract? |

Use `braid-types` for shared IDs, revision types and errors. Pass time as data to cores. Route scheduling, sleep, channels, sockets and files through `braid-rt`. Keep Tokio in the production runtime and seeded scheduling and virtual time in the simulator. Use injected randomness. Respect the ambient I/O lints and route outbound client connections through `braid-net::Outbound`. The checked address must be the address used for the connection.

## Trace one mutation

1. Authenticate the actor and retain the principal on whose behalf it acts. Declare the action and parent-scoped loader. Use the closed, default-deny `authz::decide(actor, action, resource)` table. Scopes and session grants can only narrow authority. Recheck live permissions when consuming derived credentials.
2. Load repository-owned resources through their parent, for example `get_comment(repo, pull, id)`. Keep missing and invisible resources indistinguishable in status, body and headers. Filter aggregate views per item at read time.
3. Prepare expensive work outside the write transaction. Identify every assumption that could become stale, such as a ref tip, policy version or approval. Check those assumptions again where the operation commits.
4. Express the complete operation as one `Db` method. Run the core and persist all coupled state, applicable audit records and outbox entries atomically. Keep SQL and transaction composition inside the adapter.
5. Deliver effects from committed outbox rows. A crash before commit exposes nothing. A crash after commit leaves durable work for recovery. Keep repository ref sequences, instance outbox sequences and per-stream offsets distinct.

For example, a queue landing moves the ref, records its cause and evidence, closes the affected pulls, updates related issues and enqueues effects together. A sequence of independently committed calls would permit partial landing.

## Apply the relevant storage contract

- **Database.** Use the same domain contract and conformance suite for ordered in-memory state and SQLite. The memory model can discard uncommitted changes. Use UUIDv7 IDs as 16-byte blobs, OIDs as bytes and clock-supplied integer microseconds. Allocate issue and pull numbers inside the insert transaction. Represent system actors explicitly.
- **SQLite.** Keep coupled forge state, audit and outbox in `meta.db`, high-volume stream data in `stream.db`, rebuildable indexes in `search.db`. Each file uses WAL, one writer and read-only pools. Use FULL synchronous mode for metadata. The writer groups operations under `BEGIN IMMEDIATE`, one savepoint per operation, ending at an empty queue, 64 operations or 2 ms, whichever comes first. Publish success only after the outer commit. Preserve independent ref preparation despite serialized physical writes.
- **Blobs.** Use the shared content-addressed store. Hash while writing to a temporary name, then rename. Authorize through the owning row and enforce quotas on write. Object existence alone confers no access.
- **Upgrades.** Snapshot before migration, check preconditions and verify the result. Preserve a recovery path to a usable previous version. Consult **Self-hosting and operations** before changing persisted formats.

## Preserve forge ownership of refs

Use this section for Git, review, queue, stack and session changes.

- Use the `Repo` port for domain operations on revisions, trees, diffs, merges and ancestry. Keep Git-specific types in `braid-git` and `braid-proto`. Exercise the same contract with `braid-repo-mem`. Keep stable change identity separate from immutable revision identity.
- Promote checked, durable objects before publishing refs. Route every ref mutation through `RefStore::commit`. Compare each expected old OID, enforce case-fold and prefix constraints, and apply the requested atomic group all-or-none. Record actor, principal, cause, old and new OIDs and the dense repository sequence. Reftable is an export.
- For queue landings, re-evaluate live mergeability for every member inside the transaction. Bind required checks to the candidate and evidence to the exact change, base and policy. Verify the current base and tested tree. Consult **The merge step** for path-lane exceptions and **Controls** for emergency merges. A failed merge assertion aborts the update, alerts maintainers and pauses the lane.
- Keep landing evidence separate from execution trust. Agent-authored changes run without secrets in the untrusted tier until protected. Changes under `.braid/` require maintainer evidence. Preserve the distinction between agent identity, the principal and review independence.

## Keep the public contract coherent

Declare each route once with method, path, action, loader, body type, rate class and deadline. Use bounded cursor pagination, typed errors with a request ID, idempotency keys for writes and version preconditions for conflicting edits. Generate OpenAPI and TypeScript from Rust types. Send allowed actions and disabled reasons to clients.

For live events, authorize at delivery, support replay by instance sequence and signal refetch when history expires. Preserve resource-specific offsets for logs and session events.

Before handing off, identify the enforcing code, atomic boundary, failure behavior, affected callers and evidence for each changed invariant. Flag any assumption that still depends on another milestone.
